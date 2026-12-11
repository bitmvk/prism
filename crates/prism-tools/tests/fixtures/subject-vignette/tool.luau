--!strict
type Params = { amount: number, size: number, subject: string? }

local hooks: Hooks<Params> = {}

local BAKE_LONG_EDGE_PX_NEAR_THE_MASK_MODELS_INPUT = 1024
local SOFTENING_BLUR_PER_LONG_EDGE = 1 / 200

function hooks.bake_size(p: Params, ctx: Ctx): number
  return BAKE_LONG_EDGE_PX_NEAR_THE_MASK_MODELS_INPUT
end

function hooks.bake(input: Image, p: Params, ctx: Ctx): { [string]: Image }
  local mask, no_mask_model = prism.ml.run(input, { quality = "best", matting = true })
  if not mask then
    error(no_mask_model)
  end
  local w, h = mask:size()
  return { subject = prism.blur(mask, math.max(w, h) * SOFTENING_BLUR_PER_LONG_EDGE) }
end

return hooks
