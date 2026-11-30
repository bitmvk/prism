fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f {
    let c = ctx.frame * 0.5;
    let a = radians(-p.angle);
    let d = out_pos - c;
    return c + vec2f(d.x * cos(a) - d.y * sin(a), d.x * sin(a) + d.y * cos(a));
}
