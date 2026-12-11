--!strict
local hooks: Hooks<any> = {}

local IDENTITY_CURVE = table.freeze({ vector.create(0, 0), vector.create(1, 1) })
local VS_CURVE_THAT_CHANGES_NOTHING = table.freeze({ vector.create(0, 0.5), vector.create(1, 0.5) })
local VS_CURVES_ADDED_IN_V2 = table.freeze({ "lum_sat", "hue_hue", "hue_sat", "hue_lum" })

local function v1_gains_luminance_and_vs_curves_that_change_nothing(p: any): Writes
	local writes: Writes = {}
	if p.luminance == nil then
		writes.luminance = IDENTITY_CURVE
	end
	for _, key in VS_CURVES_ADDED_IN_V2 do
		if p[key] == nil then
			writes[key] = VS_CURVE_THAT_CHANGES_NOTHING
		end
	end
	return writes
end

hooks.migrate = { [1] = v1_gains_luminance_and_vs_curves_that_change_nothing }

return hooks
