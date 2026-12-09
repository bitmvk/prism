--!strict
-- builtin.white_balance's hooks: keeping the mode and the values consistent, the upgrade of
-- v1 params, and the neutral eyedropper on Temp (`pick`). Held to the Rust hooks they
-- replaced by crates/prism-tools/src/conformance.rs: bit for bit, and `pick` closely (its
-- colour arrives as f32).
--
-- Setting `temperature` and `tint` to nil gives them their defaults: the neutral 6500 K and
-- no tint.

type Params = { mode: "as_shot" | "custom", temperature: number, tint: number }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

-- Sets the white Custom adapts from (the shader's `core_as_shot()`): the photo's as-shot
-- white, else the neutral default.
local function from_as_shot(p: Params, ctx: Ctx)
	local white = ctx.as_shot
	if white then
		p.temperature, p.tint = f32(white.kelvin), f32(white.tint)
	else
		(p :: any).temperature, (p :: any).tint = nil, nil
	end
end

-- - Choosing As Shot resets Temp and Tint to their defaults, so an As Shot instance is at
--   its (identity) defaults and nothing photo-specific is saved or copied.
-- - Choosing Custom starts from the as-shot values, so the photo does not change. (Every
--   write of the mode runs this: the app writes Custom only when it is not already chosen.)
-- - Moving Temp or Tint in As Shot switches to Custom; the other value takes its as-shot
--   value, so both continue from what the panel showed. (The app keeps the value it wrote
--   and drops this hook's write to it.)
function hooks.on_change(p: Params, ctx: Ctx, path: string)
	local custom = p.mode == "custom"
	if path == "mode" then
		if custom then
			from_as_shot(p, ctx)
		else
			(p :: any).temperature, (p :: any).tint = nil, nil
		end
	elseif not custom and (path == "temperature" or path == "tint") then
		p.mode = "custom"
		from_as_shot(p, ctx)
	end
end

-- ── the neutral eyedropper ───────────────────────────────────────

-- What the brightest channel of a neutral sample must lie within (linear Rec.2020, the
-- working space) to tell its cast, and the top in linear Rec.709, where a channel of a
-- non-raw photo clips: in the wider space a clipped channel can read well below 1.
local NEUTRAL_MIN, NEUTRAL_MAX, NEUTRAL_MAX_709 = f32(0.004), f32(0.95), f32(0.99)
-- The Temp slider's range (tool.toml), which the search for the light stays within.
local TEMP_MIN, TEMP_MAX = 2000, 50000
local D65_X, D65_Y = 0.3127, 0.3290

-- `m · v` for a matrix and 3 numbers.
local function apply(m: Matrix, v: { number }): { number }
	local out = {}
	for i = 1, 3 do
		out[i] = m[i][1] * v[1] + m[i][2] * v[2] + m[i][3] * v[3]
	end
	return out
end

-- XYZ (D65 white) to linear RGB with primaries `r`, `g`, `b` (x, y pairs) and a D65 white,
-- as the app builds it (`Primaries::to_xyz`).
local function from_xyz(r: { number }, g: { number }, b: { number }): Matrix
	local function xyz(c: { number }): { number }
		return { c[1] / c[2], 1, (1 - c[1] - c[2]) / c[2] }
	end
	local cr, cg, cb = xyz(r), xyz(g), xyz(b)
	local m = { { cr[1], cg[1], cb[1] }, { cr[2], cg[2], cb[2] }, { cr[3], cg[3], cb[3] } }
	local s = apply(prism.mat3_inverse(m) :: Matrix, xyz({ D65_X, D65_Y }))
	local to = {}
	for i = 1, 3 do
		to[i] = { m[i][1] * s[1], m[i][2] * s[2], m[i][3] * s[3] }
	end
	return prism.mat3_inverse(to) :: Matrix
end

local TO_2020 = from_xyz({ 0.708, 0.292 }, { 0.170, 0.797 }, { 0.131, 0.046 })
local TO_709 = from_xyz({ 0.64, 0.33 }, { 0.30, 0.60 }, { 0.15, 0.06 })

local function max3(v: { number }): number
	return math.max(v[1], v[2], v[3])
end

-- CIE 1960 uv of a chromaticity.
local function uv(x: number, y: number): (number, number)
	local d = -2 * x + 12 * y + 3
	return 4 * x / d, 6 * y / d
end

-- Where `u, v` lies from the locus at `kelvin`: along it, and to its magenta side in units
-- of 1e-4 along its normal (the locus formula's tint, which is Lightroom's × -1 / 0.3).
local function offset(kelvin: number, u: number, v: number): (number, number)
	local au, av = uv(prism.cct_to_xy(kelvin, 0))
	local bu, bv = uv(prism.cct_to_xy(kelvin, -0.3))
	local nu, nv = (bu - au) / 1e-4, (bv - av) / 1e-4
	local du, dv = u - au, v - av
	return du * nv - dv * nu, (du * nu + dv * nv) / 1e-4
end

-- The white (`kelvin`, Lightroom tint) of chromaticity `x, y`, its temperature searched
-- within `lo .. hi`: the temperature whose locus normal passes through it (by bisection),
-- and the offset along that normal. Past either end the temperature stops there and the
-- tint is measured at it, so an extreme pick's Tint is the one at the Temp it gets.
local function white_within(x: number, y: number, lo: number, hi: number): (number, number)
	local u, v = uv(x, y)
	for _ = 1, 60 do
		local mid = (lo + hi) * 0.5
		if offset(mid, u, v) > 0 then
			lo = mid
		else
			hi = mid
		end
	end
	local kelvin = (lo + hi) * 0.5
	local _, along = offset(kelvin, u, v)
	return kelvin, along / (-1 / 0.3)
end

-- Picks the scene light that makes the picked colour neutral. The shader scales the
-- Bradford cone responses by as-shot / light (`shared/white_balance.wgsl`), so the light has
-- the responses of the colour scaled by what the as-shot white has over the output white
-- (D65, `xyz`'s white). Writing Temp switches As Shot to Custom (`on_change`); a Tint past
-- its slider is clamped like any write.
function hooks.pick(p: Params, ctx: Ctx, xyz: vector, raw: boolean): (Params?, string?)
	local c = { xyz.x, xyz.y, xyz.z }
	local max = max3(apply(TO_2020, c))
	if max < NEUTRAL_MIN then
		return nil, "Too dark to pick"
	end
	if max > NEUTRAL_MAX or (not raw and max3(apply(TO_709, c)) > NEUTRAL_MAX_709) then
		return nil, "Too bright to pick"
	end
	-- The same (decode-clamped) as-shot white the shader adapts to.
	local white = ctx.as_shot
	local kelvin, tint = 6500, 0
	if white then
		kelvin, tint = f32(white.kelvin), f32(white.tint)
	end
	local ax, ay = prism.cct_to_xy(kelvin, tint)
	local light = apply(prism.bradford(D65_X, D65_Y, ax, ay), c)
	for _, l in light do
		if not (l > 0 and l < math.huge) then
			return nil, "That color can't be made neutral"
		end
	end
	local sum = light[1] + light[2] + light[3]
	p.temperature, p.tint = white_within(light[1] / sum, light[2] / sum, TEMP_MIN, TEMP_MAX)
	return p
end

-- v1 → v2. v1's Temp and Tint were relative to the photo's colors (6500 K / 0 = no change)
-- and its Tint counted 1e-4 Δuv toward magenta; v2's Tint is Lightroom's (3000 × Δuv,
-- positive = green), so it is scaled by -0.3. A v1 instance off the defaults becomes Custom
-- with those values, others the As Shot default.
--
-- That renders the same on a file without an as-shot white (JPEG, PNG…), where Custom
-- adapts from 6500 K / 0 as v1 did. A camera raw file's Custom adapts from its as-shot white
-- instead, so its old edits shift: keeping them needs the as-shot white, which a params-only
-- migration doesn't get.
function hooks.migrate(from: number, p: any): Params
	if from < 2 then
		local temperature = if type(p.temperature) == "number" then f32(p.temperature) else 6500
		local tint = if type(p.tint) == "number" then f32(f32(p.tint) * f32(-0.3)) else 0
		if temperature == 6500 and tint == 0 then
			-- Every param at its default.
			return {} :: any
		end
		p.mode = "custom"
		p.temperature = temperature
		p.tint = tint
	end
	return p
end

return hooks
