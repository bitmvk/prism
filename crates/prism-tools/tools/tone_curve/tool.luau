--!strict
-- builtin.tone_curve's upgrade of v1 params. Held to the Rust hook it replaced by
-- crates/prism-tools/src/conformance.rs.

local hooks: Hooks<any> = {}

-- v1 → v2: adds the Luminance point curve (identity) and the four "vs" curves (flat at 0.5,
-- no change), where the params lack them.
hooks.migrate = {
	[1] = function(p: any): Writes
		local writes: Writes = {}
		if p.luminance == nil then
			writes.luminance = { vector.create(0, 0), vector.create(1, 1) }
		end
		for _, key in { "lum_sat", "hue_hue", "hue_sat", "hue_lum" } do
			if p[key] == nil then
				writes[key] = { vector.create(0, 0.5), vector.create(1, 0.5) }
			end
		end
		return writes
	end,
}

return hooks
