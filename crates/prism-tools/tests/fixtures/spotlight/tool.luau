--!strict
-- Spotlight's hooks: two handles on the photo, the centre and a point on the disc's edge.
-- Positions are in Pt units (fractions of the original's long edge), as vectors;
-- `ctx.frame_pt` is the frame the tool sees, `{min = vector.zero, max = its size}`.
--
-- The types (`Hooks`, `Ctx`, `Handle`) are in docs/formats/prism.d.luau, for luau-lsp; the
-- app ignores them. Annotating points as `vector` lets native code skip type checks.
type Params = { amount: number, center: vector, radius: number, feather: number }

local hooks: Hooks<Params> = {}

local function short_edge(ctx: Ctx): number
  return math.min(ctx.frame_pt.max.x, ctx.frame_pt.max.y)
end

-- `p.center` is a fraction of the frame: scaled by its size, it is a position.
local function center_of(p: Params, ctx: Ctx): vector
  return p.center * ctx.frame_pt.max
end

function hooks.handles(p: Params, ctx: Ctx): { Handle }
  local c = center_of(p, ctx)
  local r = p.radius * short_edge(ctx)
  return {
    -- The centre draws the disc's outline.
    { id = "center", at = c, shape = { ellipse = vector.create(r, r, 0) } },
    -- The edge handle sits right of the centre, joined to it by a line.
    { id = "edge", at = c + vector.create(r, 0), shape = { line = c } },
  }
end

function hooks.drag(p: Params, ctx: Ctx, id: string, at: vector): Writes?
  if id == "center" then
    -- `z` comes out as 0 / 0, which the app ignores for a point.
    return { center = at / ctx.frame_pt.max }
  elseif id == "edge" then
    local radius = vector.magnitude(at - center_of(p, ctx)) / short_edge(ctx)
    return { radius = prism.clamped("radius", radius) }
  end
  return nil
end

-- v1 had `strength`, 0..1; v2 has `amount`, -100..100. `p` holds v1's params, so it isn't
-- a `Params` yet.
hooks.migrate = {
  [1] = function(p: any): Writes
    return { amount = prism.clamped("amount", (p.strength or 0) * 100) }
  end,
}

return hooks
