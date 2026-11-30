@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    // 3×3 is enough for Bayer; larger patterns (X-Trans) need 5×5 to find every color.
    var r = 1;
    if (max(core_globals.cfa_size.x, core_globals.cfa_size.y) > 2u) { r = 2; }
    var sum = vec3f(0.0);
    var wsum = vec3f(0.0);
    for (var dy = -r; dy <= r; dy++) {
        for (var dx = -r; dx <= r; dx++) {
            let q = clamp(px + vec2i(dx, dy), vec2i(0), vec2i(dims) - 1);
            let c = core_cfa(q);
            let w = 1.0 / f32(1 + dx * dx + dy * dy);
            sum[c] += textureLoad(core_input, q, 0).r * w;
            wsum[c] += w;
        }
    }
    var rgb = sum / max(wsum, vec3f(1e-6));
    rgb[core_cfa(px)] = textureLoad(core_input, px, 0).r;
    textureStore(core_out, px, vec4f(rgb, 1.0));
}
