#include "common.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    if (params.bitmap == 0u) {
        textureStore(core_out, px, vec4f(0.0, 0.0, 0.0, 1.0));
        return;
    }
    let d = vec2f(blob_bitmap_size());
    let frame = core_frame_size();
    let texel_px = frame / d * core_px_per_pt();
    let here = vec2f(px) + 0.5;
    let tp = core_px_to_pos(here) / frame * d - 0.5;
    let base = vec2i(floor(tp));
    let g = core_load(tex_guide, px).rgb;
    let bilinear = blob_bitmap_sample(core_px_to_pos(here), frame).r;
    let inv_two_sigma_space2 = 1.0 / (2.0 * SIGMA_SPACE_TEXELS * SIGMA_SPACE_TEXELS);
    let inv_two_sigma_range2 = 1.0 / (2.0 * SIGMA_RANGE_PERCEPTUAL_RGB * SIGMA_RANGE_PERCEPTUAL_RGB);
    var acc = 1e-4 * bilinear;
    var ws = 1e-4;
    for (var j = -1; j <= 2; j++) {
        for (var i = -1; i <= 2; i++) {
            let t = base + vec2i(i, j);
            let c = core_pos_to_px((vec2f(t) + 0.5) / d * frame);
            if (any(abs(c - here) > vec2f(MAX_REACH))) { continue; }
            let m = blob_bitmap_load(t).r;
            let ds = vec2f(t) - tp;
            let dg = g - texel_guide(tex_guide, c, texel_px);
            let conf = abs(2.0 * m - 1.0);
            let sure = 0.01 + conf * conf;
            let w = exp(-(dot(ds, ds) * inv_two_sigma_space2 + dot(dg, dg) * inv_two_sigma_range2)) * sure;
            acc += w * m;
            ws += w;
        }
    }
    var refined = clamp(acc / ws, 0.0, 1.0);
    if (!feather_passes_run()) { refined = shift_and_contrast(refined); }
    textureStore(core_out, px, vec4f(refined, 0.0, 0.0, 1.0));
}
