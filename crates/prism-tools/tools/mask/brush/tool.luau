--!strict
-- builtin.mask.brush's hooks: painting strokes, and the upgrade of v1 params. Held to the
-- Rust hooks they replaced, bit for bit, by crates/prism-tools/src/conformance.rs.

type Params = { strokes: { Stroke }, size: number, feather: number, flow: number, mode: "brush" | "erase" }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

-- A stroke starts with the brush's settings; each move adds a point to the last stroke. The
-- app owns `p.strokes` (it is nil here) and adds what this returns.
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

-- v1 → v2: `erase` becomes `mode`, and `hardness` becomes `feather` = 100 − hardness. The
-- painted strokes carry their own hardness and stay as they are.
function hooks.migrate(from: number, p: any): Params
	if from >= 2 then
		return p
	end
	local erase, hardness = p.erase, p.hardness
	p.erase, p.hardness = nil, nil
	if type(erase) == "boolean" then
		p.mode = if erase then "erase" else "brush"
	end
	if type(hardness) == "number" then
		p.feather = f32(100 - f32(hardness))
	end
	return p
end

return hooks
