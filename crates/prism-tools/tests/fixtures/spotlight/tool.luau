--!strict
type Params = { amount: number, center: vector, radius: number, feather: number }

local hooks: Hooks<Params> = {}

local function short_edge(ctx: Ctx): number
  return math.min(ctx.frame_pt.max.x, ctx.frame_pt.max.y)
end

local function center_of(p: Params, ctx: Ctx): vector
  local center_as_fraction_of_the_frame = p.center
  return center_as_fraction_of_the_frame * ctx.frame_pt.max
end

function hooks.handles(p: Params, ctx: Ctx): { Handle }
  local c = center_of(p, ctx)
  local r = p.radius * short_edge(ctx)
  local disc_outline = { ellipse = vector.create(r, r, 0) }
  local edge_right_of_the_centre = c + vector.create(r, 0)
  return {
    { id = "center", at = c, shape = disc_outline },
    { id = "edge", at = edge_right_of_the_centre, shape = { line = c } },
  }
end

function hooks.drag(p: Params, ctx: Ctx, id: string, at: vector): Writes?
  if id == "center" then
    return { center = at / ctx.frame_pt.max }
  elseif id == "edge" then
    local radius = vector.magnitude(at - center_of(p, ctx)) / short_edge(ctx)
    return { radius = prism.clamped("radius", radius) }
  end
  return nil
end

local function v1_strength_fraction_becomes_amount_percent(p: any): Writes
  return { amount = prism.clamped("amount", (p.strength or 0) * 100) }
end

hooks.migrate = { [1] = v1_strength_fraction_becomes_amount_percent }

return hooks
