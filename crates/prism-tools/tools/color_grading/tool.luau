--!strict
local f32 = prism.f32
local hooks: Hooks<any> = {}

local DEGREES_PER_SECTOR = 60
local RED_PEAK, GREEN_PEAK, BLUE_PEAK = 0, 120, 240
local CORNERS_ROUNDED_OVER_SECTORS = 0.25
local RAMP_TURNS_AT_SECTOR = table.freeze({ first = 1, second = 2 })
local ROUNDED_CORNER_SCALE = 24
local DEG_PER_RAD = f32(57.29577951308232)
local BISECTION_STEPS = 32
local WHEELS_SAVED_AS_TINT_ANGLES = table.freeze({ "shadows", "midtones", "highlights" })

local function modulo_into_0_to(x: number, m: number): number
	local r = math.fmod(x, m)
	return if r < 0 then f32(r + m) else r
end

local function cube(x: number): number
	return f32(f32(x * x) * x)
end

local function saturated_srgb_at_wheel_hue(hue: number): (number, number, number)
	local function channel(peak: number): number
		local sectors_from_peak =
			f32(math.abs(f32(modulo_into_0_to(f32(f32(hue - peak) + 180), 360) - 180)) / DEGREES_PER_SECTOR)
		local function rounding_near(corner: number): number
			local within = f32(math.abs(f32(sectors_from_peak - corner)) / CORNERS_ROUNDED_OVER_SECTORS)
			return cube(math.max(f32(1 - within), 0))
		end
		local plain_ramp = math.clamp(f32(2 - sectors_from_peak), 0, 1)
		local rounding = f32(rounding_near(RAMP_TURNS_AT_SECTOR.second) - rounding_near(RAMP_TURNS_AT_SECTOR.first))
		return f32(plain_ramp + f32(rounding / ROUNDED_CORNER_SCALE))
	end
	return channel(RED_PEAK), channel(GREEN_PEAK), channel(BLUE_PEAK)
end

local function srgb_decoded(v: number): number
	if v <= f32(0.04045) then
		return f32(v / f32(12.92))
	end
	return f32(math.pow(f32(f32(v + f32(0.055)) / f32(1.055)), f32(2.4)))
end

local function cbrt(x: number): number
	return f32(if x < 0 then -math.pow(-x, 1 / 3) else math.pow(x, 1 / 3))
end

local function dot(a: number, b: number, c: number, x: number, y: number, z: number): number
	return f32(f32(f32(f32(a) * x) + f32(f32(b) * y)) + f32(f32(c) * z))
end

local function ottosson_oklab_ab_of_linear_srgb(r: number, g: number, b: number): (number, number)
	local l = cbrt(dot(0.41222146, 0.53633255, 0.051445995, r, g, b))
	local m = cbrt(dot(0.2119035, 0.6806995, 0.10739696, r, g, b))
	local s = cbrt(dot(0.08830246, 0.28171885, 0.6299787, r, g, b))
	local oa = f32(f32(f32(f32(1.9779985) * l) - f32(f32(2.4285922) * m)) + f32(f32(0.4505937) * s))
	local ob = f32(f32(f32(f32(0.025904037) * l) + f32(f32(0.78277177) * m)) - f32(f32(0.80867577) * s))
	return oa, ob
end

local function oklab_tint_degrees_at_wheel_hue(hue: number): number
	local r, g, b = saturated_srgb_at_wheel_hue(hue)
	local oa, ob = ottosson_oklab_ab_of_linear_srgb(srgb_decoded(r), srgb_decoded(g), srgb_decoded(b))
	return modulo_into_0_to(f32(f32(math.atan2(ob, oa)) * DEG_PER_RAD), 360)
end

local function wheel_hue_tinting_toward(angle: number): number
	local red = oklab_tint_degrees_at_wheel_hue(0)
	local function travelled_from_red_turning_one_way(hue: number): number
		return modulo_into_0_to(f32(oklab_tint_degrees_at_wheel_hue(hue) - red), 360)
	end
	local wanted = modulo_into_0_to(f32(f32(angle) - red), 360)
	local lo, hi = 0, 360
	for _ = 1, BISECTION_STEPS do
		local mid = f32(f32(lo + hi) * 0.5)
		if travelled_from_red_turning_one_way(mid) < wanted then
			lo = mid
		else
			hi = mid
		end
	end
	return modulo_into_0_to(f32(f32(lo + hi) * 0.5), 360)
end

local function v1_wheel_tint_angles_become_wheel_hues(p: any): Writes
	local writes: Writes = {}
	for _, key in WHEELS_SAVED_AS_TINT_ANGLES do
		local wheel = p[key]
		local untouched = typeof(wheel) ~= "vector" or wheel.y == 0
		if not untouched then
			writes[key] = vector.create(wheel_hue_tinting_toward(wheel.x), wheel.y, wheel.z)
		end
	end
	return writes
end

local function v2_gains_the_global_wheel_at_its_default(p: any): Writes?
	return if p.global == nil then { global = vector.create(0, 0, 0) } else nil
end

hooks.migrate = {
	[1] = v1_wheel_tint_angles_become_wheel_hues,
	[2] = v2_gains_the_global_wheel_at_its_default,
}

return hooks
