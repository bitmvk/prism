@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let o = vec2f(id.xy) + vec2f(core_globals.origin);
    let x0 = o * p.src_px_per_render_px;
    let x1 = (o + 1.0) * p.src_px_per_render_px;
    let io = core_globals.input_origin;
    var acc = vec4f(0.0);
    var wsum = 0.0;
    for (var y = i32(floor(x0.y)); y < i32(ceil(x1.y)); y++) {
        let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
        let sy = clamp(y, 0, i32(p.src_size_full_res_px.y) - 1) - io.y;
        for (var x = i32(floor(x0.x)); x < i32(ceil(x1.x)); x++) {
            let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
            let sx = clamp(x, 0, i32(p.src_size_full_res_px.x) - 1) - io.x;
            acc += core_load(core_input, vec2i(sx, sy)) * (wx * wy);
            wsum += wx * wy;
        }
    }
    let c = acc / max(wsum, 1e-8);
    textureStore(core_out, vec2i(id.xy), vec4f(p.source_to_working * c.rgb, c.a));
}
