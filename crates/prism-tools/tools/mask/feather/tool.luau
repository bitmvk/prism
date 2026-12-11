--!strict
-- builtin.mask.feather's reach. Held to the Rust hook it replaced, bit for bit, by
-- crates/prism-tools/src/conformance.rs: each f32 step is rounded with `prism.f32`.

type Params = { radius: number }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

-- Px the feather reads around each output px (see common.wgsl): its 3 sigma (1.5 radius),
-- plus the 8 px blocks the 1/8 size path rounds to and interpolates. That path starts above
-- 64 px; one less allows for rounding.
function hooks.reach(p: Params, ctx: Ctx, pass: string): Length
	local reach = f32(f32(f32(p.radius) * f32(ctx.render_px_per_source_px)) * 1.5)
	local extra = if reach > 63 then 24 else 2
	return { render_px = math.ceil(math.max(f32(reach + extra), 0)) }
end

return hooks
