--!strict
type Params = {
	bitmap: string?,
	model: string,
	quality: "fast" | "balanced" | "best",
	feather: number,
	shift: number,
	contrast: number,
}

local hooks: Hooks<Params> = {}

local INPUT_PX_WHEN_NO_MODEL_IS_INSTALLED = 1024

local function mask_not_made_yet(p: Params): boolean
	return p.bitmap == nil
end

hooks.identity = mask_not_made_yet

function hooks.bake_size(p: Params, ctx: Ctx): number
	return prism.ml.input_size({ model = p.model, quality = p.quality, refine = true }) or INPUT_PX_WHEN_NO_MODEL_IS_INSTALLED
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
