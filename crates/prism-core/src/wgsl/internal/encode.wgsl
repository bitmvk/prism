#include "generated/encode_transfer.wgsl"
#include "core/srgb.wgsl"


@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn encode_pq(x: vec3f) -> vec3f {
    let p = pow(max(x, vec3f(0.0)), vec3f(0.1593017578125));
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), vec3f(78.84375));
}

fn hlg(x: f32) -> f32 {
    if (x <= 1.0 / 12.0) { return sqrt(3.0 * x); }
    return 0.17883277 * log(12.0 * x - 0.28466892) + 0.55991073;
}

fn dither_noise(p: vec2u, seed: u32) -> f32 {
    var h = p.x * 1664525u + p.y * 22695477u + seed * 2654435761u;
    h ^= h >> 16u; h *= 2246822519u; h ^= h >> 13u; h *= 3266489917u; h ^= h >> 16u;
    return f32(h) / 4294967296.0;
}

fn encoded(pos: vec4f) -> vec4f {
    let px = vec2i(pos.xy) + e.origin;
    let src = core_load(core_input, px);
    let t = e.m * src.rgb;
    var v: vec3f;
    switch e.tf {
        case TF_LINEAR: { v = clamp(t, vec3f(0.0), vec3f(1.0)); }
        case TF_GAMMA: { v = pow(clamp(t, vec3f(0.0), vec3f(1.0)), vec3f(1.0 / e.gamma)); }
        case TF_SRGB: { v = core_encode_srgb(clamp(t, vec3f(0.0), vec3f(1.0))); }
        case TF_PQ: { v = encode_pq(clamp(t * e.pq_linear_per_working_one, vec3f(0.0), vec3f(e.pq_peak_linear))); }
        case TF_HLG: {
            let hlg_sdr_white_scene_light = 0.26496;
            let s = clamp(t * hlg_sdr_white_scene_light, vec3f(0.0), vec3f(1.0));
            v = vec3f(hlg(s.r), hlg(s.g), hlg(s.b));
        }
        case TF_ATLAS_TABLE, default: {
            let c = clamp(t, vec3f(0.0), vec3f(1.0));
            v = vec3f(core_internal_atlas_row(e.row, c.r).r, core_internal_atlas_row(e.row, c.g).r, core_internal_atlas_row(e.row, c.b).r);
        }
    }
    var out = vec4f(v, clamp(src.a, 0.0, 1.0));
    if (e.levels_0_for_float_output > 0.0) {
        var n = vec4f(0.0);
        if (e.dither != 0u) {
            let q = vec2u(vec2i(pos.xy) + e.framebuffer_origin_px);
            for (var c = 0u; c < 3u; c++) {
                n[c] = dither_noise(q, c * 2u) + dither_noise(q, c * 2u + 1u) - 1.0;
            }
        }
        let levels = e.levels_0_for_float_output;
        out = clamp(floor(out * levels + 0.5 + n) / levels, vec4f(0.0), vec4f(1.0));
    }
    return out;
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    return encoded(pos);
}

@fragment
fn fs_codes(@builtin(position) pos: vec4f) -> @location(0) vec4u {
    let code = encoded(pos) * e.levels_0_for_float_output + 0.5;
    let magnitude_bits = bitcast<vec4u>(code) & vec4u(0x7fffffffu);
    let not_a_number = magnitude_bits > vec4u(0x7f800000u);
    return vec4u(select(code, vec4f(0.0), not_a_number));
}
