#include "generated/warp_table.wgsl"

struct Ratios { k: vec3f, dk: vec3f }
fn ratios_and_slopes_at_normalised_radius(r: f32) -> Ratios {
    let x = clamp(r, 0.0, 1.0) * f32(N - 1u);
    let i = min(u32(floor(x)), N - 2u);
    let a = p.t[i].rgb;
    let b = p.t[i + 1u].rgb;
    let slope = select(vec3f(0.0), (b - a) * f32(N - 1u), r < 1.0);
    return Ratios(mix(a, b, x - f32(i)), slope);
}

fn source_texel_clamped_to_frame(x: i32, y: i32) -> vec4f {
    let s = vec2i(clamp(x, 0, i32(p.src_size_full_res_px.x) - 1), clamp(y, 0, i32(p.src_size_full_res_px.y) - 1));
    return core_load(core_input, s - core_globals.input_origin);
}

fn source_px_footprint_through_warp_jacobian(d: vec2f, rho: f32, k: f32, dk: f32) -> vec2f {
    let len = length(d);
    let u = select(vec2f(1.0, 0.0), d / max(len, 1e-6), len > 1e-6);
    let a = rho * dk;
    let j00 = k + a * u.x * u.x;
    let j11 = k + a * u.y * u.y;
    let j01 = a * u.x * u.y;
    return vec2f(abs(j00) * p.src_px_per_render_px.x + abs(j01) * p.src_px_per_render_px.y, abs(j01) * p.src_px_per_render_px.x + abs(j11) * p.src_px_per_render_px.y);
}

struct FourTexels { left: vec4f, at: vec4f, right: vec4f, far_right: vec4f }

fn source_row_around(x: i32, y: i32) -> FourTexels {
    return FourTexels(
        source_texel_clamped_to_frame(x - 1, y),
        source_texel_clamped_to_frame(x, y),
        source_texel_clamped_to_frame(x + 1, y),
        source_texel_clamped_to_frame(x + 2, y));
}

fn weighted_row(r: FourTexels, w: vec4f) -> vec4f {
    var row = r.left * w.x;
    row += r.at * w.y;
    row += r.right * w.z;
    row += r.far_right * w.w;
    return row;
}

fn sample_source_over_footprint(q: vec2f, fp: vec2f) -> vec4f {
    if (max(fp.x, fp.y) <= 1.0) {
        let t = q - 0.5;
        let i = vec2i(floor(t));
        let f = t - floor(t);
        let wx = core_internal_cubic_w(f.x);
        let wy = core_internal_cubic_w(f.y);
        let above = source_row_around(i.x, i.y - 1);
        let top = source_row_around(i.x, i.y);
        let bottom = source_row_around(i.x, i.y + 1);
        let below = source_row_around(i.x, i.y + 2);
        var acc = weighted_row(above, wx) * wy.x;
        acc += weighted_row(top, wx) * wy.y;
        acc += weighted_row(bottom, wx) * wy.z;
        acc += weighted_row(below, wx) * wy.w;
        let lo = min(min(top.at, top.right), min(bottom.at, bottom.right));
        let hi = max(max(top.at, top.right), max(bottom.at, bottom.right));
        return clamp(acc, lo, hi);
    }
    let half = 0.5 * max(fp, vec2f(1.0));
    let x0 = q - half;
    let x1 = q + half;
    var acc = vec4f(0.0);
    var wsum = 0.0;
    for (var y = i32(floor(x0.y)); y < i32(ceil(x1.y)); y++) {
        let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
        for (var x = i32(floor(x0.x)); x < i32(ceil(x1.x)); x++) {
            let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
            acc += source_texel_clamped_to_frame(x, y) * (wx * wy);
            wsum += wx * wy;
        }
    }
    return acc / max(wsum, 1e-8);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let o = vec2f(id.xy) + vec2f(core_globals.origin);
    let q = clamp((o + 0.5) * p.src_px_per_render_px, 0.5 * p.src_px_per_render_px, p.src_size_full_res_px - 0.5 * p.src_px_per_render_px);
    let d = q - p.centre_src_px;
    let rho = length(d) / p.radius_normalisation_src_px;
    let w = ratios_and_slopes_at_normalised_radius(rho);
    let qg = p.centre_src_px + d * w.k.g;
    if (any(qg < vec2f(0.0)) || any(qg > p.src_size_full_res_px)) {
        textureStore(core_out, vec2i(id.xy), vec4f(1.0));
        return;
    }
    var c = sample_source_over_footprint(qg, source_px_footprint_through_warp_jacobian(d, rho, w.k.g, w.dk.g));
    if (any(w.k != vec3f(w.k.g)) || any(w.dk != vec3f(w.dk.g))) {
        c.r = sample_source_over_footprint(p.centre_src_px + d * w.k.r, source_px_footprint_through_warp_jacobian(d, rho, w.k.r, w.dk.r)).r;
        c.b = sample_source_over_footprint(p.centre_src_px + d * w.k.b, source_px_footprint_through_warp_jacobian(d, rho, w.k.b, w.dk.b)).b;
    }
    textureStore(core_out, vec2i(id.xy), vec4f(p.source_to_working * c.rgb, c.a));
}
