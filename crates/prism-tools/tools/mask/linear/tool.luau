--!strict
type Params = { start: vector, ["end"]: vector }

local hooks: Hooks<Params> = {}

local function midpoint(a: vector, b: vector): vector
	return (a + b) * 0.5
end

function hooks.handles(p: Params, ctx: Ctx): { Handle }
	local start, finish = p.start, p["end"]
	return {
		{ id = "start", at = start, shape = { line = finish } },
		{ id = "end", at = finish, shape = "point" },
		{ id = "move", at = midpoint(start, finish), shape = "point" },
	}
end

function hooks.drag(p: Params, ctx: Ctx, id: string, at: vector): Writes?
	if id == "start" then
		return { start = at }
	elseif id == "end" then
		return { ["end"] = at }
	elseif id == "move" then
		local mid = midpoint(p.start, p["end"])
		return { start = p.start + at - mid, ["end"] = p["end"] + at - mid }
	end
	return nil
end

return hooks
