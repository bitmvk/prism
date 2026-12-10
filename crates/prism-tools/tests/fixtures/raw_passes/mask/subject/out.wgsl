// Shift edge, then edge contrast; both keep 0 and 1 where they are, so the flat inside and
// outside of the selection never change.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    var m = clamp(textureLoad(tex_soft, vec2i(id.xy), 0).r, 0.0, 1.0);
    // A gamma across the soft edge: +100 lifts its midpoint to 0.5^(1/4) (grow), -100
    // drops it to 0.5^4 (shrink).
    m = pow(m, exp2(-params.shift / 50.0));
    // Levels around the middle: at 100 the edge is 2 % of its former width.
    let lo = 0.49 * params.contrast / 100.0;
    m = clamp((m - lo) / (1.0 - 2.0 * lo), 0.0, 1.0);
    textureStore(core_out, vec2i(id.xy), vec4f(m, 0.0, 0.0, 1.0));
}
