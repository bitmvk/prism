--!strict
-- builtin.white_balance's hooks: keeping the mode and the values consistent, and the
-- upgrade of v1 params. Held to the Rust hooks they replaced, bit for bit, by
-- crates/prism-tools/src/conformance.rs.
--
-- Setting `temperature` and `tint` to nil gives them their defaults: the neutral 6500 K and
-- no tint.

type Params = { mode: "as_shot" | "custom", temperature: number, tint: number }

local f32 = prism.f32
local hooks: Hooks<Params> = {}

-- Sets the white Custom adapts from (the shader's `core_as_shot()`): the photo's as-shot
-- white, else the neutral default.
local function from_as_shot(p: Params, ctx: Ctx)
	local white = ctx.as_shot
	if white then
		p.temperature, p.tint = f32(white.kelvin), f32(white.tint)
	else
		(p :: any).temperature, (p :: any).tint = nil, nil
	end
end

-- - Choosing As Shot resets Temp and Tint to their defaults, so an As Shot instance is at
--   its (identity) defaults and nothing photo-specific is saved or copied.
-- - Choosing Custom starts from the as-shot values, so the photo does not change. (Every
--   write of the mode runs this: the app writes Custom only when it is not already chosen.)
-- - Moving Temp or Tint in As Shot switches to Custom; the other value takes its as-shot
--   value, so both continue from what the panel showed. (The app keeps the value it wrote
--   and drops this hook's write to it.)
function hooks.on_change(p: Params, ctx: Ctx, path: string)
	local custom = p.mode == "custom"
	if path == "mode" then
		if custom then
			from_as_shot(p, ctx)
		else
			(p :: any).temperature, (p :: any).tint = nil, nil
		end
	elseif not custom and (path == "temperature" or path == "tint") then
		p.mode = "custom"
		from_as_shot(p, ctx)
	end
end

-- v1 → v2. v1's Temp and Tint were relative to the photo's colors (6500 K / 0 = no change)
-- and its Tint counted 1e-4 Δuv toward magenta; v2's Tint is Lightroom's (3000 × Δuv,
-- positive = green), so it is scaled by -0.3. A v1 instance off the defaults becomes Custom
-- with those values, others the As Shot default.
--
-- That renders the same on a file without an as-shot white (JPEG, PNG…), where Custom
-- adapts from 6500 K / 0 as v1 did. A camera raw file's Custom adapts from its as-shot white
-- instead, so its old edits shift: keeping them needs the as-shot white, which a params-only
-- migration doesn't get.
function hooks.migrate(from: number, p: any): Params
	if from < 2 then
		local temperature = if type(p.temperature) == "number" then f32(p.temperature) else 6500
		local tint = if type(p.tint) == "number" then f32(f32(p.tint) * f32(-0.3)) else 0
		if temperature == 6500 and tint == 0 then
			-- Every param at its default.
			return {} :: any
		end
		p.mode = "custom"
		p.temperature = temperature
		p.tint = tint
	end
	return p
end

return hooks
