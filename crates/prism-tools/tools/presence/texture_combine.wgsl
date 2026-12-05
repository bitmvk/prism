// Adds or attenuates the mid-frequency DoG band (G_lo - G_hi) in log2 luminance, masked
// to midtones so crushed shadows and bright highlights stay free of halos.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let c = textureLoad(tex_s1, px, 0);
    let amt = params.presence.texture / 100.0;
    if (amt == 0.0) {
        textureStore(core_out, px, c);
        return;
    }
    let l = max(core_luminance(c.rgb), 1e-6);
    let ev = log2(l / 0.18);
    let mid = 1.0 - smoothstep(1.5, 4.0, abs(ev));
    let blur = textureLoad(tex_tex_blur, px, 0);
    let band = blur.x - blur.y;
    // Positive boosts medium detail; negative softens up to -1.0 (removing mid-band energy
    // cleanly without inverting contrast phase).
    let gain = select(amt, amt * 1.2, amt >= 0.0);
    let delta = clamp(gain * band, -2.0, 2.0) * mid;
    textureStore(core_out, px, vec4f(c.rgb * exp2(delta), c.a));
}
