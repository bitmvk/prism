fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {
    let a = radians(-p.angle);
    let ca = cos(a);
    let sa = sin(a);
    let d0 = ctx.pos - p.center;
    let d = vec2f(d0.x * ca - d0.y * sa, d0.x * sa + d0.y * ca);
    let r = length(d / vec2f(p.radius_x, p.radius_y));
    let f = max(p.feather / 100.0, 0.001);
    return 1.0 - smoothstep(1.0 - f, 1.0, r);
}
