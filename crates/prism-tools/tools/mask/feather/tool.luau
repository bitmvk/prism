--!strict
type Params = { radius: number }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

local THREE_SIGMA_PER_RADIUS = 1.5
local EIGHTH_SIZE_PATH_ABOVE_REACH_PX = 63
local EIGHTH_SIZE_BLOCKS_INTERPOLATED_PX = 24
local FULL_SIZE_ROUNDING_PX = 2

function hooks.reach(p: Params, ctx: Ctx, pass: string): Length
	local reach = f32(f32(f32(p.radius) * f32(ctx.render_px_per_source_px)) * THREE_SIGMA_PER_RADIUS)
	local extra = if reach > EIGHTH_SIZE_PATH_ABOVE_REACH_PX then EIGHTH_SIZE_BLOCKS_INTERPOLATED_PX else FULL_SIZE_ROUNDING_PX
	return { render_px = math.ceil(math.max(f32(reach + extra), 0)) }
end

return hooks
