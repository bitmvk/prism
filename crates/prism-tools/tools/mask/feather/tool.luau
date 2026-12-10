--!strict
-- builtin.mask.feather's halo. Held to the Rust hook it replaced, bit for bit, by
-- crates/prism-tools/src/conformance.rs: each f32 step is rounded with `prism.f32`.

type Params = { radius: number }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

-- Px the feather reads around each output px (see common.wgsl): its 3 sigma (1.5 radius),
-- plus the 8 px blocks the 1/8 size path rounds to and interpolates. That path starts above
-- 64 px; one less allows for rounding.
function hooks.halo(p: Params, ctx: Ctx): number
	local reach = f32(f32(f32(p.radius) * f32(ctx.scale)) * 1.5)
	local extra = if reach > 63 then 24 else 2
	return math.ceil(math.max(f32(reach + extra), 0))
end

return hooks
