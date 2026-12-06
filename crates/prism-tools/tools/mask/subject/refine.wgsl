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
    let d = vec2f(textureDimensions(blob_bitmap));
    let frame = core_frame_size();
    let texel_px = frame / d * core_globals.scale * core_globals.long_edge;
    let here = vec2f(px) + 0.5;
    let tp = core_px_to_pos(here) / frame * d - 0.5;
    let base = vec2i(floor(tp));
    let g = guide(px);
    // The bilinear value, with a tiny weight: the answer where no texel is alike.
    let bilinear = core_sample_frame(blob_bitmap, core_px_to_pos(here), frame).r;
    var acc = 1e-4 * bilinear;
    var ws = 1e-4;
    for (var j = -1; j <= 2; j++) {
        for (var i = -1; i <= 2; i++) {
            let t = base + vec2i(i, j);
            let c = core_pos_to_px((vec2f(t) + 0.5) / d * frame);
            if (any(abs(c - here) > vec2f(MAX_REACH))) { continue; }
            let m = core_load(blob_bitmap, t).r;
            let ds = vec2f(t) - tp;
            let dg = g - texel_guide(c, texel_px);
            let dg2 = dot(dg, dg);
            // Texels the model was unsure about (near 0.5, usually ones the edge crosses)
            // count for less: their guide is a mix of both sides.
            let conf = abs(2.0 * m - 1.0);
            let sure = 0.01 + conf * conf;
            let w = exp(-dot(ds, ds) / (2.0 * SIGMA_SPACE * SIGMA_SPACE))
                * exp(-dg2 / (2.0 * SIGMA_RANGE * SIGMA_RANGE)) * sure;
            acc += w * m;
            ws += w;
        }
    }
    textureStore(core_out, px, vec4f(clamp(acc / ws, 0.0, 1.0), 0.0, 0.0, 1.0));
}
