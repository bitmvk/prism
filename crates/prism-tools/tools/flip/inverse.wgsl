fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f {
    var q = out_pos;
    if (p.horizontal != 0u) { q.x = ctx.frame.x - q.x; }
    if (p.vertical != 0u) { q.y = ctx.frame.y - q.y; }
    return q;
}
