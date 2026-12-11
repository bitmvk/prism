--!strict
type Params = { center: vector, radius_x: number, radius_y: number, angle: number, feather: number }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

local ROTATION_HANDLE_GAP_ABOVE_TOP_PT = f32(0.04)
local NO_DIRECTION_WITHIN_PT = f32(1e-6)
local RAD_PER_DEG = f32(f32(math.pi) / 180)
local DEG_PER_RAD = f32(57.29577951308232)

local function turned_about(x: number, y: number, degrees: number, cx: number, cy: number): (number, number)
	local a = f32(degrees * RAD_PER_DEG)
	local s, c = f32(math.sin(a)), f32(math.cos(a))
	local dx, dy = f32(x - cx), f32(y - cy)
	return f32(f32(cx + f32(dx * c)) - f32(dy * s)), f32(f32(cy + f32(dx * s)) + f32(dy * c))
end

type Ellipse = { cx: number, cy: number, rx: number, ry: number, angle: number, feather_share_of_radius: number }

local function ellipse(p: Params): Ellipse
	return {
		cx = p.center.x,
		cy = p.center.y,
		rx = f32(p.radius_x),
		ry = f32(p.radius_y),
		angle = f32(p.angle),
		feather_share_of_radius = f32(f32(p.feather) / 100),
	}
end

local function at_offset_along_its_axes(e: Ellipse, along_x: number, along_y: number): vector
	local x, y = turned_about(f32(e.cx + along_x), f32(e.cy + along_y), e.angle, e.cx, e.cy)
	return vector.create(x, y)
end

local function point(id: string, at: vector): Handle
	return { id = id, at = at, shape = "point" }
end

function hooks.handles(p: Params, ctx: Ctx): { Handle }
	local e = ellipse(p)
	local full_effect_ends_along_x = f32(-e.rx * f32(1 - e.feather_share_of_radius))
	return {
		{ id = "center", at = p.center, shape = { ellipse = vector.create(e.rx, e.ry, e.angle) } },
		point("width", at_offset_along_its_axes(e, e.rx, 0)),
		point("height", at_offset_along_its_axes(e, 0, e.ry)),
		point("rotation", at_offset_along_its_axes(e, 0, f32(-e.ry - ROTATION_HANDLE_GAP_ABOVE_TOP_PT))),
		point("feather", at_offset_along_its_axes(e, full_effect_ends_along_x, 0)),
	}
end

local function degrees_clockwise_from_up(dx: number, dy: number): number
	return f32(f32(math.atan2(dx, -dy)) * DEG_PER_RAD)
end

function hooks.drag(p: Params, ctx: Ctx, id: string, at: vector): Writes?
	local e = ellipse(p)
	local rx, ry = turned_about(at.x, at.y, -e.angle, e.cx, e.cy)
	local along_x, along_y = f32(rx - e.cx), f32(ry - e.cy)
	if id == "center" then
		return { center = at }
	elseif id == "width" then
		return { radius_x = prism.clamped("radius_x", math.abs(along_x)) }
	elseif id == "height" then
		return { radius_y = prism.clamped("radius_y", math.abs(along_y)) }
	elseif id == "rotation" then
		local dx, dy = f32(at.x - e.cx), f32(at.y - e.cy)
		if f32(math.sqrt(f32(f32(dx * dx) + f32(dy * dy)))) > NO_DIRECTION_WITHIN_PT then
			return { angle = degrees_clockwise_from_up(dx, dy) }
		end
	elseif id == "feather" then
		local a, b = f32(along_x / e.rx), f32(along_y / e.ry)
		local r = f32(math.sqrt(a * a + b * b))
		return { feather = math.clamp(f32(100 * f32(1 - r)), 0, 100) }
	end
	return nil
end

return hooks
