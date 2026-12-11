fn bilinear(pos: vec2f) -> vec4f {
    let i = vec2i(floor(pos));
    let f = pos - floor(pos);
    let a = mix(core_load(core_input, i), core_load(core_input, i + vec2i(1, 0)), f.x);
    let b = mix(core_load(core_input, i + vec2i(0, 1)), core_load(core_input, i + vec2i(1, 1)), f.x);
    return mix(a, b, f.y);
}
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= core_globals.render_size.x || id.y >= core_globals.render_size.y) { return; }
    let x0 = vec2f(id.xy) * p.proxy_px_per_output_px + p.proxy_texel_under_tile_top_left;
    if (p.proxy_px_per_output_px <= 1.0) {
        textureStore(core_out, vec2i(id.xy), bilinear(x0 + 0.5 * p.proxy_px_per_output_px - 0.5));
        return;
    }
    let x1 = x0 + p.proxy_px_per_output_px;
    var acc = vec4f(0.0);
    var wsum = 0.0;
    for (var y = i32(floor(x0.y)); y < i32(ceil(x1.y)); y++) {
        let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
        for (var x = i32(floor(x0.x)); x < i32(ceil(x1.x)); x++) {
            let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
            acc += core_load(core_input, vec2i(x, y)) * (wx * wy);
            wsum += wx * wy;
        }
    }
    textureStore(core_out, vec2i(id.xy), acc / max(wsum, 1e-8));
}
