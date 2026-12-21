#include "range_prefilter.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let analysis_texel = (vec2f(px + core_globals.origin) + 0.5) * p.analysis_px_per_render_px - 0.5;
    let i = vec2i(floor(analysis_texel));
    let f = analysis_texel - floor(analysis_texel);
    let top = mix(core_load(tex_coefficients, i), core_load(tex_coefficients, i + vec2i(1, 0)), f.x);
    let bottom = mix(core_load(tex_coefficients, i + vec2i(0, 1)), core_load(tex_coefficients, i + vec2i(1, 1)), f.x);
    let coefficients = mix(top, bottom, f.y);
    let here = textureLoad(core_input, px, 0);
    let smoothed = coefficients.x * prefilter_guide(here.rgb) + coefficients.yzw;
    textureStore(core_out, px, vec4f(core_from_oklab(smoothed), 1.0));
}
