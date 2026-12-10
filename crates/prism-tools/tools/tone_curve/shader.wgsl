fn channel(v: f32, c: CoreCurve, m: CoreCurve) -> f32 {
    let outside_0_1_passes_through = v > 1.0 || v < 0.0;
    if (outside_0_1_passes_through) { return v; }
    let srgb_encoded = core_encode_srgb(vec3f(v)).x;
    let e = srgb_encoded;
    return core_decode_srgb(vec3f(core_curve(c, core_curve(m, e)))).x;
}

fn hue_x_oklch_turns(lch: vec3f) -> f32 { return fract(lch.z / 360.0); }

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    var lch = core_to_oklch(vec3f(
        channel(px.r, p.red, p.master),
        channel(px.g, p.green, p.master),
        channel(px.b, p.blue, p.master),
    ));

    if (lch.x >= 0.0 && lch.x <= 1.0) {
        lch.x = core_curve(p.luminance, lch.x);
    }

    let lum_sat = 2.0 * core_curve(p.lum_sat, clamp(lch.x, 0.0, 1.0));

    let own_hue_before_hue_vs_hue_moves_it_so_tabs_never_retarget = hue_x_oklch_turns(lch);
    let hx = own_hue_before_hue_vs_hue_moves_it_so_tabs_never_retarget;
    let flat_neutral = 0.5;
    let hue_shift = (core_curve(p.hue_hue, hx) - flat_neutral) * 360.0;
    let hue_sat = 2.0 * core_curve(p.hue_sat, hx);
    let hue_lum = 2.0 * core_curve(p.hue_lum, hx);

    let near_neutral_has_no_hue_so_hue_vs_lum_fades_out = clamp(lch.y / 0.02, 0.0, 1.0);
    let chroma_weight = near_neutral_has_no_hue_so_hue_vs_lum_fades_out;

    lch.z = fract((lch.z + hue_shift) / 360.0) * 360.0;
    lch.y = max(lch.y * lum_sat * hue_sat, 0.0);
    lch.x = max(lch.x * mix(1.0, hue_lum, chroma_weight), 0.0);
    return vec4f(core_from_oklch(lch), px.a);
}
