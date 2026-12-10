#include "dehaze_common.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let c = textureLoad(core_input, px, 0);
    let s = params.presence.dehaze / 100.0;
    if (s == 0.0) {
        textureStore(core_out, px, c);
        return;
    }
    let ab = dehaze_sample_quarter(tex_dz_ab_blur, px).xy;
    let g = dehaze_guide(c.rgb);
    let t0 = 0.1;
    let t = clamp(ab.x * g + ab.y, t0, 1.0);
    let air = max(core_probe().rgb, vec3f(1e-4));
    var rgb = c.rgb;
    if (s > 0.0) {
        let recovered = (c.rgb - air) / t + air;
        rgb = max(recovered, min(c.rgb, vec3f(0.0)));
    } else {
        let amt = -s;
        let a_add = max(air, vec3f(0.65));
        let veil = amt * mix(0.75, 0.35, t);
        rgb = mix(c.rgb, a_add, veil);
    }
    textureStore(core_out, px, vec4f(rgb, c.a));
}
