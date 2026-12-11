--!strict
type Params = { strokes: { Stroke }, size: number, feather: number, flow: number, mode: "brush" | "erase" }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

function hooks.stroke(p: Params, ctx: Ctx, ev: StrokeEvent): (Stroke | StrokePoint)?
	local point = { at = ev.at, pressure = ev.pressure }
	if ev.phase == "begin" then
		return {
			points = { point },
			radius = p.size,
			hardness = f32(1 - f32(f32(p.feather) / 100)),
			flow = f32(f32(p.flow) / 100),
			erase = p.mode == "erase",
		}
	elseif ev.phase == "move" then
		return point
	end
	return nil
end

local function v1_erase_becomes_mode_and_hardness_becomes_feather(p: any): Writes
	local writes: Writes = {}
	if type(p.erase) == "boolean" then
		writes.mode = if p.erase then "erase" else "brush"
	end
	if type(p.hardness) == "number" then
		writes.feather = prism.clamped("feather", f32(100 - f32(p.hardness)))
	end
	return writes
end

hooks.migrate = { [1] = v1_erase_becomes_mode_and_hardness_becomes_feather }

return hooks
