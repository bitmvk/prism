fn tint(w: CoreWheel) -> vec2f {
    let h = radians(w.hue);
    return vec2f(cos(h), sin(h)) * w.sat * 0.1;
}

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let s = p.shadows;
    let m = p.midtones;
    let h = p.highlights;
    if (s.sat == 0.0 && m.sat == 0.0 && h.sat == 0.0 && s.lum == 0.0 && m.lum == 0.0 && h.lum == 0.0) { return px; }
    var lab = core_to_oklab(px.rgb);
    let t = clamp(lab.x + p.balance / 200.0, 0.0, 1.0);
    let ws = (1.0 - t) * (1.0 - t);
    let wh = t * t;
    let wm = max(1.0 - ws - wh, 0.0);
    lab = vec3f(lab.x, lab.yz + ws * tint(s) + wm * tint(m) + wh * tint(h));
    lab.x = lab.x * (1.0 + 0.5 * (ws * s.lum + wm * m.lum + wh * h.lum));
    return vec4f(core_from_oklab(lab), px.a);
}
