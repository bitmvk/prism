--!strict
-- builtin.color_grading's upgrade of v1 and v2 params. Held to the Rust hook it replaced,
-- bit for bit, by crates/prism-tools/src/conformance.rs: the maths is f32, each step
-- rounded with `prism.f32` in Rust's order.

local f32 = prism.f32
local hooks: Hooks<any> = {}

-- Rust's f32 `rem_euclid`: `x mod m` in 0..m.
local function rem_euclid(x: number, m: number): number
	local r = math.fmod(x, m)
	return if r < 0 then f32(r + m) else r
end

-- `x` cubed, as Rust's `powi(3)`.
local function cube(x: number): number
	return f32(f32(x * x) * x)
end

-- The fully saturated sRGB colour at a wheel hue (`hue_srgb` in shader.wgsl): the HSV ramp
-- with its 60° corners rounded over ±15°. Red, green and blue peak at 0°, 120° and 240°.
local function hue_srgb(hue: number): (number, number, number)
	local function channel(peak: number): number
		-- Distance from the channel's peak in 60° sectors, 0..3. The plain ramp turns at 1
		-- and 2.
		local away = f32(math.abs(f32(rem_euclid(f32(f32(hue - peak) + 180), 360) - 180)) / 60)
		local function near(corner: number): number
			return cube(math.max(f32(1 - f32(math.abs(f32(away - corner)) * 4)), 0))
		end
		return f32(math.clamp(f32(2 - away), 0, 1) + f32(f32(near(2) - near(1)) / 24))
	end
	return channel(0), channel(120), channel(240)
end

local function decode(v: number): number
	if v <= f32(0.04045) then
		return f32(v / f32(12.92))
	end
	return f32(math.pow(f32(f32(v + f32(0.055)) / f32(1.055)), f32(2.4)))
end

local function cbrt(x: number): number
	return f32(if x < 0 then -math.pow(-x, 1 / 3) else math.pow(x, 1 / 3))
end

-- a·x + b·y + c·z in f32, in Rust's order.
local function dot(a: number, b: number, c: number, x: number, y: number, z: number): number
	return f32(f32(f32(f32(a) * x) + f32(f32(b) * y)) + f32(f32(c) * z))
end

-- The OKLab angle, in degrees 0..360, that colour grading tints toward at a wheel hue (the
-- CPU side of `tint` in shader.wgsl).
local function tint_angle(hue: number): number
	local r, g, b = hue_srgb(hue)
	r, g, b = decode(r), decode(g), decode(b)
	-- Björn Ottosson's linear sRGB → OKLab.
	local l = cbrt(dot(0.41222146, 0.53633255, 0.051445995, r, g, b))
	local m = cbrt(dot(0.2119035, 0.6806995, 0.10739696, r, g, b))
	local s = cbrt(dot(0.08830246, 0.28171885, 0.6299787, r, g, b))
	local oa = f32(f32(f32(f32(1.9779985) * l) - f32(f32(2.4285922) * m)) + f32(f32(0.4505937) * s))
	local ob = f32(f32(f32(f32(0.025904037) * l) + f32(f32(0.78277177) * m)) - f32(f32(0.80867577) * s))
	return rem_euclid(f32(f32(math.atan2(ob, oa)) * f32(57.29577951308232)), 360)
end

-- The wheel hue whose `tint_angle` is `angle`. One turn of the hue is one turn of the
-- angle, from red back to red and never backwards, so bisecting the angle travelled from
-- red finds it.
local function hue_for_tint_angle(angle: number): number
	local red = tint_angle(0)
	local function travel(hue: number): number
		return rem_euclid(f32(tint_angle(hue) - red), 360)
	end
	local wanted = rem_euclid(f32(f32(angle) - red), 360)
	local lo, hi = 0, 360
	for _ = 1, 32 do
		local mid = f32(f32(lo + hi) * 0.5)
		if travel(mid) < wanted then
			lo = mid
		else
			hi = mid
		end
	end
	return rem_euclid(f32(f32(lo + hi) * 0.5), 360)
end

-- v1 → v2: each wheel's `hue` was an OKLab tint angle and becomes the HSV wheel hue with the
-- same tint (untouched wheels, at saturation 0, stay as they are). v2 → v3: adds the
-- `global` wheel at its default.
hooks.migrate = {
	[1] = function(p: any): Writes
		local writes: Writes = {}
		for _, key in { "shadows", "midtones", "highlights" } do
			local wheel = p[key]
			if typeof(wheel) == "vector" and wheel.y ~= 0 then
				writes[key] = vector.create(hue_for_tint_angle(wheel.x), wheel.y, wheel.z)
			end
		end
		return writes
	end,
	[2] = function(p: any): Writes?
		return if p.global == nil then { global = vector.create(0, 0, 0) } else nil
	end,
}

return hooks
