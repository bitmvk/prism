--!strict
-- builtin.mask.linear's on-canvas handles. Held to the Rust hooks they replaced, bit for
-- bit, by crates/prism-tools/src/conformance.rs. Vector arithmetic is f32, as Rust's was.

type Params = { start: vector, ["end"]: vector }

local hooks: Hooks<Params> = {}

local function midpoint(a: vector, b: vector): vector
	return (a + b) * 0.5
end

-- `start` (carrying the gradient line), `end`, and `move` halfway between them.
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
		-- Both ends move by `at - mid`, added in Rust's order: (q + at) - mid.
		local mid = midpoint(p.start, p["end"])
		return { start = p.start + at - mid, ["end"] = p["end"] + at - mid }
	end
	return nil
end

return hooks
