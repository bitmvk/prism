--!strict
type Params = { mode: "as_shot" | "custom", temperature: number, tint: number }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

local NEUTRAL_TEMPERATURE, NO_TINT = 6500, 0

local function white_custom_adapts_from(ctx: Ctx): (number, number)
	local white = ctx.as_shot
	if white then
		return f32(white.kelvin), f32(white.tint)
	end
	return NEUTRAL_TEMPERATURE, NO_TINT
end

local function as_shot_saves_nothing_photo_specific(): Writes
	return { temperature = prism.default, tint = prism.default }
end

local function custom_starts_from_the_as_shot_white_so_the_photo_does_not_change(ctx: Ctx): Writes
	local temperature, tint = white_custom_adapts_from(ctx)
	return { temperature = temperature, tint = tint }
end

local function moving_temp_or_tint(p: Params, ctx: Ctx, moved: string): Writes?
	local custom = p.mode == "custom"
	local temperature, tint = white_custom_adapts_from(ctx)
	local next_temperature = if custom or moved == "temperature" then p.temperature or NEUTRAL_TEMPERATURE else temperature
	local next_tint = if custom or moved == "tint" then p.tint or NO_TINT else tint
	local back_at_the_as_shot_white = next_temperature == temperature and next_tint == tint
	if back_at_the_as_shot_white then
		local writes = as_shot_saves_nothing_photo_specific()
		writes.mode = "as_shot"
		return writes
	elseif custom then
		return nil
	end
	return { mode = "custom", temperature = next_temperature, tint = next_tint }
end

function hooks.on_change(p: Params, ctx: Ctx, path: string): Writes?
	if path == "mode" then
		if p.mode == "custom" then
			return custom_starts_from_the_as_shot_white_so_the_photo_does_not_change(ctx)
		end
		return as_shot_saves_nothing_photo_specific()
	elseif path == "temperature" or path == "tint" then
		return moving_temp_or_tint(p, ctx, path)
	end
	return nil
end

local WORKING_SPACE_CHANNEL_TELLS_A_CAST = table.freeze({ min = f32(0.004), max = f32(0.95) })
local NON_RAW_CHANNEL_CLIPS_IN_REC709_ABOVE = f32(0.99)
local TEMP_SLIDER = table.freeze({ min = 2000, max = 50000 })
local D65_X, D65_Y = 0.3127, 0.3290
local DUV_PER_LOCUS_TINT_UNIT = 1e-4
local LIGHTROOM_TINT_OF_ONE_LOCUS_TINT_UNIT = -0.3
local LOCUS_TINT_PER_LIGHTROOM_TINT = -1 / 0.3
local LOCUS_BISECTION_STEPS = 60
local V1_TINT_TO_LIGHTROOM_TINT = f32(-0.3)

local function times(m: Matrix, v: { number }): { number }
	local out = {}
	for i = 1, 3 do
		out[i] = m[i][1] * v[1] + m[i][2] * v[2] + m[i][3] * v[3]
	end
	return out
end

local function linear_rgb_from_d65_xyz(r: { number }, g: { number }, b: { number }): Matrix
	local function xyz(c: { number }): { number }
		return { c[1] / c[2], 1, (1 - c[1] - c[2]) / c[2] }
	end
	local cr, cg, cb = xyz(r), xyz(g), xyz(b)
	local m = { { cr[1], cg[1], cb[1] }, { cr[2], cg[2], cb[2] }, { cr[3], cg[3], cb[3] } }
	local s = times(prism.mat3_inverse(m) :: Matrix, xyz({ D65_X, D65_Y }))
	local to = {}
	for i = 1, 3 do
		to[i] = { m[i][1] * s[1], m[i][2] * s[2], m[i][3] * s[3] }
	end
	return prism.mat3_inverse(to) :: Matrix
end

local REC2020_WORKING_SPACE = linear_rgb_from_d65_xyz({ 0.708, 0.292 }, { 0.170, 0.797 }, { 0.131, 0.046 })
local REC709 = linear_rgb_from_d65_xyz({ 0.64, 0.33 }, { 0.30, 0.60 }, { 0.15, 0.06 })

local function max3(v: { number }): number
	return math.max(v[1], v[2], v[3])
end

local function cie1960_uv(x: number, y: number): (number, number)
	local d = -2 * x + 12 * y + 3
	return 4 * x / d, 6 * y / d
end

local function across_and_toward_magenta_from_the_locus_at(kelvin: number, u: number, v: number): (number, number)
	local au, av = cie1960_uv(prism.cct_to_xy(kelvin, 0))
	local bu, bv = cie1960_uv(prism.cct_to_xy(kelvin, LIGHTROOM_TINT_OF_ONE_LOCUS_TINT_UNIT))
	local nu, nv = (bu - au) / DUV_PER_LOCUS_TINT_UNIT, (bv - av) / DUV_PER_LOCUS_TINT_UNIT
	local du, dv = u - au, v - av
	return du * nv - dv * nu, (du * nu + dv * nv) / DUV_PER_LOCUS_TINT_UNIT
end

local function white_with_temperature_stopping_at_the_slider_ends(x: number, y: number): (number, number)
	local u, v = cie1960_uv(x, y)
	local lo, hi = TEMP_SLIDER.min, TEMP_SLIDER.max
	for _ = 1, LOCUS_BISECTION_STEPS do
		local mid = (lo + hi) * 0.5
		if across_and_toward_magenta_from_the_locus_at(mid, u, v) > 0 then
			lo = mid
		else
			hi = mid
		end
	end
	local kelvin = (lo + hi) * 0.5
	local _, toward_magenta = across_and_toward_magenta_from_the_locus_at(kelvin, u, v)
	return kelvin, toward_magenta / LOCUS_TINT_PER_LIGHTROOM_TINT
end

local function scene_light_that_neutralises(c: { number }, ctx: Ctx): { number }
	local ax, ay = prism.cct_to_xy(white_custom_adapts_from(ctx))
	return times(prism.bradford(D65_X, D65_Y, ax, ay), c)
end

function hooks.pick(p: Params, ctx: Ctx, xyz: vector, raw: boolean): (Writes?, string?)
	local c = { xyz.x, xyz.y, xyz.z }
	local brightest = max3(times(REC2020_WORKING_SPACE, c))
	if brightest < WORKING_SPACE_CHANNEL_TELLS_A_CAST.min then
		return nil, "Too dark to pick"
	end
	local clipped = not raw and max3(times(REC709, c)) > NON_RAW_CHANNEL_CLIPS_IN_REC709_ABOVE
	if brightest > WORKING_SPACE_CHANNEL_TELLS_A_CAST.max or clipped then
		return nil, "Too bright to pick"
	end
	local light = scene_light_that_neutralises(c, ctx)
	for _, l in light do
		if not (l > 0 and l < math.huge) then
			return nil, "That color can't be made neutral"
		end
	end
	local sum = light[1] + light[2] + light[3]
	local temperature, tint = white_with_temperature_stopping_at_the_slider_ends(light[1] / sum, light[2] / sum)
	return { temperature = temperature, tint = prism.clamped("tint", tint) }
end

local function v1_relative_values_become_custom_exact_only_on_files_without_an_as_shot_white(p: any): Writes
	local temperature = if type(p.temperature) == "number" then f32(p.temperature) else NEUTRAL_TEMPERATURE
	local tint = if type(p.tint) == "number" then f32(f32(p.tint) * V1_TINT_TO_LIGHTROOM_TINT) else NO_TINT
	if temperature == NEUTRAL_TEMPERATURE and tint == NO_TINT then
		return { mode = prism.default, temperature = prism.default, tint = prism.default }
	end
	return { mode = "custom", temperature = prism.clamped("temperature", temperature), tint = prism.clamped("tint", tint) }
end

hooks.migrate = { [1] = v1_relative_values_become_custom_exact_only_on_files_without_an_as_shot_white }

return hooks
