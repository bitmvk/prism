@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let sigma = max(params.radius, 0.3);
    let r = min(i32(ceil(sigma * 3.0)), 24);
    var blur = vec4f(0.0);
    var ws = 0.0;
    for (var i = -r; i <= r; i++) {
        let w = exp(-f32(i * i) / (2.0 * sigma * sigma));
        blur += core_load(tex_h, px + vec2i(0, i)) * w;
        ws += w;
    }
    let c = textureLoad(core_input, px, 0);
    let l = core_luminance(c.rgb);
    let lb = core_luminance((blur / ws).rgb);
    var d = l - lb;
    if (abs(d) < params.threshold / 1000.0) { d = 0.0; }
    let ln = max(l + params.amount / 100.0 * d, 0.0);
    var out = c;
    if (l > 1e-7) { out = vec4f(c.rgb * (ln / l), c.a); }
    textureStore(core_out, px, out);
}
