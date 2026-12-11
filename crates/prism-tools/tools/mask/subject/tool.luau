--!strict
-- builtin.mask.subject's hooks (AI masks: Subject, and Background as the same layer
-- inverted). The model runs once, in `bake`, through `prism.ml`, with the refinement the
-- app's mask settings ask for (a second pass over the subject, matting along its edge);
-- the mask is frozen in `bitmap` until the user makes it again. Held to the Rust hooks they
-- replaced by crates/prism-tools/src/conformance.rs.

type Params = {
	bitmap: string?,
	model: string,
	quality: "fast" | "balanced" | "best",
	feather: number,
	shift: number,
	contrast: number,
}

local hooks: Hooks<Params> = {}

-- The input size asked for when no installed model is known (the bake then fails anyway).
local FALLBACK_INPUT = 1024
-- Until its mask is made, the layer selects nothing, inverted or not: the engine skips it.
function hooks.identity(p: Params): boolean
	return p.bitmap == nil
end

-- The model's input, larger for the refinement.
function hooks.bake_size(p: Params, ctx: Ctx): number
	return prism.ml.input_size({ model = p.model, quality = p.quality, refine = true }) or FALLBACK_INPUT
end

function hooks.bake(input: Image, p: Params, ctx: Ctx): { [string]: Image }
	if p.model == "" then
		error("no model is chosen for this mask", 0)
	end
	local mask, why = prism.ml.subject(input, { model = p.model, quality = p.quality, refine = true })
	if not mask then
		error(why, 0)
	end
	return { bitmap = mask }
end

return hooks
