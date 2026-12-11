#include "range_safe.wgsl"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let o = vec2f(vec2i(id.xy) + core_globals.origin);
    let x0 = o * p.analysis_px_per_render_px;
    let x1 = (o + 1.0) * p.analysis_px_per_render_px;
    var acc = 0.0;
    var wsum = 0.0;
    for (var y = i32(floor(x0.y)); y < i32(ceil(x1.y)); y++) {
        let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
        for (var x = i32(floor(x0.x)); x < i32(ceil(x1.x)); x++) {
            let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
            acc += range_safe(core_load(core_input, vec2i(x, y)).r) * (wx * wy);
            wsum += wx * wy;
        }
    }
    textureStore(core_out, vec2i(id.xy), vec4f(acc / max(wsum, 1e-8), 0.0, 0.0, 1.0));
}
