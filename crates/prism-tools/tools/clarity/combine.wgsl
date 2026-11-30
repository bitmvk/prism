// Local contrast in log luminance against the blurred local mean, weighted to midtones.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let c = textureLoad(core_input, px, 0);
    if (params.amount == 0.0) { textureStore(core_out, px, c); return; }
    let pos = core_px_to_pos(vec2f(px) + 0.5);
    let l = max(core_luminance(c.rgb), 1e-6);
    let lb = max(core_luminance(core_sample(tex_blur, pos).rgb), 1e-6);
    let ev = log2(l / 0.18);
    let mid = 1.0 - smoothstep(1.0, 4.0, abs(ev));
    let delta = params.amount / 100.0 * 0.6 * (log2(l) - log2(lb)) * mid;
    textureStore(core_out, px, vec4f(c.rgb * exp2(delta), c.a));
}
