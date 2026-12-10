--!strict
-- builtin.tone_curve's upgrade of v1 params. Held to the Rust hook it replaced by
-- crates/prism-tools/src/conformance.rs.

local hooks: Hooks<any> = {}

-- v1 → v2: adds the Luminance point curve (identity) and the four "vs" curves (flat at 0.5,
-- no change), where the params lack them.
function hooks.migrate(from: number, p: any): any
	if from >= 2 then
		return p
	end
	if p.luminance == nil then
		p.luminance = { vector.create(0, 0), vector.create(1, 1) }
	end
	for _, key in { "lum_sat", "hue_hue", "hue_sat", "hue_lum" } do
		if p[key] == nil then
			p[key] = { vector.create(0, 0.5), vector.create(1, 0.5) }
		end
	end
	return p
end

return hooks
