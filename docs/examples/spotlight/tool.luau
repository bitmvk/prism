-- Spotlight's hooks: two handles on the photo, the centre and a point on the disc's edge.
-- Positions are in Pt units (fractions of the original's long edge); `ctx.frame` is the
-- frame the tool sees, `{x0 = 0, y0 = 0, x1, y1}`.
local hooks = {}

local function short_edge(ctx)
  return math.min(ctx.frame.x1, ctx.frame.y1)
end

local function center_of(p, ctx)
  return { x = p.center.x * ctx.frame.x1, y = p.center.y * ctx.frame.y1 }
end

function hooks.handles(p, ctx)
  local c = center_of(p, ctx)
  local r = p.radius * short_edge(ctx)
  return {
    -- The centre draws the disc's outline.
    { id = "center", at = c, shape = { ellipse = { rx = r, ry = r, angle = 0 } } },
    -- The edge handle sits right of the centre, joined to it by a line.
    { id = "edge", at = { x = c.x + r, y = c.y }, shape = { line = c } },
  }
end

function hooks.drag(p, ctx, id, at)
  if id == "center" then
    p.center = { x = at.x / ctx.frame.x1, y = at.y / ctx.frame.y1 }
  elseif id == "edge" then
    local c = center_of(p, ctx)
    local d = math.sqrt((at.x - c.x) ^ 2 + (at.y - c.y) ^ 2)
    -- Out of range is clamped to 0.02..1 on the way back.
    p.radius = d / short_edge(ctx)
  end
end

-- v1 had `strength`, 0..1; v2 has `amount`, -100..100.
function hooks.migrate(from, p)
  if from < 2 then
    p.amount = (p.strength or 0) * 100
    p.strength = nil
  end
  return p
end

return hooks
