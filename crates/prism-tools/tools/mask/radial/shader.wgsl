fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {
    let a = radians(-p.angle);
    let d0 = ctx.pos - p.center;
    let d = vec2f(d0.x * cos(a) - d0.y * sin(a), d0.x * sin(a) + d0.y * cos(a));
    let r = length(d / vec2f(p.radius_x, p.radius_y));
    let f = max(p.feather / 100.0, 0.001);
    return 1.0 - smoothstep(1.0 - f, 1.0, r);
}
