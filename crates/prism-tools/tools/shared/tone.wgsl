// Works on log2 luminance around middle gray (0.18) and scales RGB by the luminance ratio.
fn apply_tone(
    px: vec4f,
    contrast: f32,
    highlights: f32,
    shadows: f32,
    whites: f32,
    blacks: f32,
) -> vec4f {
    if (contrast == 0.0 && highlights == 0.0 && shadows == 0.0 && whites == 0.0 && blacks == 0.0) {
        return px;
    }
    let l = core_luminance(px.rgb);
    if (l <= 1e-7) { return px; }
    let ev = log2(l / 0.18);
    var e = ev * (1.0 + contrast / 200.0);
    e += highlights / 100.0 * smoothstep(0.0, 3.0, ev);
    e += shadows / 100.0 * (1.0 - smoothstep(-4.0, 0.0, ev));
    e += whites / 100.0 * smoothstep(1.0, 4.0, ev);
    e += blacks / 100.0 * (1.0 - smoothstep(-6.0, -2.0, ev));
    return vec4f(px.rgb * exp2(e - ev), px.a);
}
