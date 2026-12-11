--!strict
-- builtin.mask.radial's on-canvas handles. Held to the Rust hooks they replaced, bit for
-- bit, by crates/prism-tools/src/conformance.rs: the maths is scalar, each f32 step rounded
-- with `prism.f32` in Rust's order.

type Params = { center: vector, radius_x: number, radius_y: number, angle: number, feather: number }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

-- Pt between the top of the ellipse and the `rotation` handle above it.
local ROTATION_GAP = f32(0.04)
-- The radii's range (as in tool.toml).
local RADIUS_MIN, RADIUS_MAX = f32(0.001), 2
-- Rust's f32 `to_radians` and `to_degrees` factors.
local RAD_PER_DEG = f32(f32(math.pi) / 180)
local DEG_PER_RAD = f32(57.29577951308232)

-- `pt` turned by `degrees` around `c`.
local function rotate(x: number, y: number, degrees: number, cx: number, cy: number): (number, number)
	local a = f32(degrees * RAD_PER_DEG)
	local s, c = f32(math.sin(a)), f32(math.cos(a))
	local dx, dy = f32(x - cx), f32(y - cy)
	return f32(f32(cx + f32(dx * c)) - f32(dy * s)), f32(f32(cy + f32(dx * s)) + f32(dy * c))
end

-- The ellipse. "Local" positions are Pt offsets from its center along its own axes; Pt is
-- isotropic, so turning them needs no aspect correction.
type Ellipse = { cx: number, cy: number, rx: number, ry: number, angle: number, feather: number }

local function ellipse(p: Params): Ellipse
	return {
		cx = p.center.x,
		cy = p.center.y,
		rx = f32(p.radius_x),
		ry = f32(p.radius_y),
		angle = f32(p.angle),
		-- The feather's share of the radius, 0..1.
		feather = f32(f32(p.feather) / 100),
	}
end

local function to_frame(e: Ellipse, lx: number, ly: number): vector
	local x, y = rotate(f32(e.cx + lx), f32(e.cy + ly), e.angle, e.cx, e.cy)
	return vector.create(x, y)
end

local function point(id: string, at: vector): Handle
	return { id = id, at = at, shape = "point" }
end

-- `center` (carrying the ellipse), `width` and `height` on its edge, `rotation` beyond its
-- top, and `feather` where the full effect ends, opposite `width` (on the center at 100 %).
function hooks.handles(p: Params, ctx: Ctx): { Handle }
	local e = ellipse(p)
	return {
		{ id = "center", at = p.center, shape = { ellipse = vector.create(e.rx, e.ry, e.angle) } },
		point("width", to_frame(e, e.rx, 0)),
		point("height", to_frame(e, 0, e.ry)),
		point("rotation", to_frame(e, 0, f32(-e.ry - ROTATION_GAP))),
		point("feather", to_frame(e, f32(-e.rx * f32(1 - e.feather)), 0)),
	}
end

function hooks.drag(p: Params, ctx: Ctx, id: string, at: vector): Writes?
	local e = ellipse(p)
	local rx, ry = rotate(at.x, at.y, -e.angle, e.cx, e.cy)
	local lx, ly = f32(rx - e.cx), f32(ry - e.cy)
	if id == "center" then
		return { center = at }
	elseif id == "width" then
		return { radius_x = math.clamp(math.abs(lx), RADIUS_MIN, RADIUS_MAX) }
	elseif id == "height" then
		return { radius_y = math.clamp(math.abs(ly), RADIUS_MIN, RADIUS_MAX) }
	elseif id == "rotation" then
		-- The handle points up at 0°; on the center itself there is no direction.
		local dx, dy = f32(at.x - e.cx), f32(at.y - e.cy)
		if f32(math.sqrt(f32(f32(dx * dx) + f32(dy * dy)))) > f32(1e-6) then
			return { angle = f32(f32(math.atan2(dx, -dy)) * DEG_PER_RAD) }
		end
	elseif id == "feather" then
		local a, b = f32(lx / e.rx), f32(ly / e.ry)
		local r = f32(math.sqrt(a * a + b * b))
		return { feather = math.clamp(f32(100 * f32(1 - r)), 0, 100) }
	end
	return nil
end

return hooks
