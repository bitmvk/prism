--!strict
-- Subject Vignette's bake: finds the subject once, refines its edge when a matting model
-- is installed, and softens it so the vignette fades out around the subject.
--
-- The types (`Hooks`, `Ctx`, `Image`) are in docs/formats/prism.d.luau, for luau-lsp; the
-- app ignores them.
type Params = { amount: number, size: number, subject: string? }

local hooks: Hooks<Params> = {}

-- The bake's input long edge, in px. The mask model runs near 1024 px anyway, and a smaller
-- input keeps the blur and the stored blob small.
function hooks.bake_size(p: Params, ctx: Ctx): number
  return 1024
end

function hooks.bake(input: Image, p: Params, ctx: Ctx): { [string]: Image }
  local mask, why = prism.ml.subject(input, { quality = "best" })
  if not mask then
    -- No mask model installed: fail the bake, so the app shows why.
    error(why)
  end
  if #prism.ml.models("matting") > 0 then
    -- Matting failing is no reason to give up: keep the coarse mask.
    mask = prism.ml.matting(input, mask) or mask
  end
  local w, h = mask:size()
  return { subject = prism.blur(mask, math.max(w, h) / 200) }
end

return hooks
