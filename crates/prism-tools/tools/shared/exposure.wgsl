fn apply_exposure(px: vec4f, exposure: f32) -> vec4f {
    if (exposure == 0.0) { return px; }
    return vec4f(px.rgb * exp2(exposure), px.a);
}
