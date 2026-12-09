--!strict
-- builtin.presence's halo (crates/prism-tools/src/lib.rs, `presence_halo`) in Luau: the
-- conformance port that shows the hook API can express a real tool (luau_conformance.rs).
-- Pixels of context each active stage needs; sequential stages add up.
--
-- The Rust hook computes in f32, so this port rounds each step with `prism.f32` to give the
-- same answers where a product lands on an integer (6 * 0.33333334 is exactly 2 in f32).
--
-- The types (`Hooks`, `Ctx`) are in docs/formats/prism.d.luau. `Params` lists only the
-- fields this hook reads.
type Params = { presence: { dehaze: number, texture: number, clarity: number } }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

function hooks.halo(p: Params, ctx: Ctx): number
  local s = p.presence
  local halo = 0
  if s.dehaze ~= 0 then
    local r_min = math.clamp(math.round(f32(f32(8 * ctx.scale) * 0.25)), 1, 12)
    local r_g = math.clamp(math.round(f32(f32(20 * ctx.scale) * 0.25)), 2, 20)
    halo += math.ceil(4 * (r_min + 2 * r_g) + 16)
  end
  if s.texture ~= 0 then
    local sigma_hi = math.max(f32(6 * ctx.scale), f32(0.4))
    local r_hi = math.min(math.ceil(f32(sigma_hi * 3)), 32)
    halo += math.ceil(r_hi + 4)
  end
  if s.clarity ~= 0 then
    halo += math.ceil(f32(f32(f32(40 * ctx.scale) * 1.5) + 16))
  end
  return halo
end

return hooks
