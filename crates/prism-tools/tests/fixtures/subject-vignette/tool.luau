--!strict
type Params = { amount: number, size: number, subject: string? }

local hooks: Hooks<Params> = {}

local BAKE_LONG_EDGE_PX_NEAR_THE_MASK_MODELS_INPUT = 1024
local SOFTENING_BLUR_PER_LONG_EDGE = 1 / 200

function hooks.bake_size(p: Params, ctx: Ctx): number
  return BAKE_LONG_EDGE_PX_NEAR_THE_MASK_MODELS_INPUT
end

local function refined_when_a_matting_model_is_installed(input: Image, coarse: Image): Image
  if #prism.ml.models("matting") == 0 then
    return coarse
  end
  return prism.ml.matting(input, coarse) or coarse
end

function hooks.bake(input: Image, p: Params, ctx: Ctx): { [string]: Image }
  local mask, no_mask_model = prism.ml.subject(input, { quality = "best" })
  if not mask then
    error(no_mask_model)
  end
  mask = refined_when_a_matting_model_is_installed(input, mask)
  local w, h = mask:size()
  return { subject = prism.blur(mask, math.max(w, h) * SOFTENING_BLUR_PER_LONG_EDGE) }
end

return hooks
