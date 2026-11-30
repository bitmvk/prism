// Curves act on sRGB-encoded values in 0..1; values above 1 pass through.
fn channel(v: f32, c: CoreCurve, m: CoreCurve) -> f32 {
    if (v > 1.0 || v < 0.0) { return v; }
    let e = core_encode_srgb(vec3f(v)).x;
    return core_decode_srgb(vec3f(core_curve(c, core_curve(m, e)))).x;
}

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    return vec4f(channel(px.r, p.red, p.master), channel(px.g, p.green, p.master), channel(px.b, p.blue, p.master), px.a);
}
