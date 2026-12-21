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

fn source_px_footprint_through_warp_jacobian(d: vec2f, rho: f32, k: f32, dk: f32) -> vec2f {
    let len = length(d);
    let u = select(vec2f(1.0, 0.0), d / max(len, 1e-6), len > 1e-6);
    let a = rho * dk;
    let j00 = k + a * u.x * u.x;
    let j11 = k + a * u.y * u.y;
    let j01 = a * u.x * u.y;
    return vec2f(abs(j00) * p.src_px_per_render_px.x + abs(j01) * p.src_px_per_render_px.y, abs(j01) * p.src_px_per_render_px.x + abs(j11) * p.src_px_per_render_px.y);
}

fn source_area_mean(q: vec2f, fp: vec2f) -> vec4f {
    let half = 0.5 * max(fp, vec2f(1.0));
    let from_px = q - half;
    let to_px = q + half;
    var sum = vec4f(0.0);
    var area = 0.0;
    for (var y = i32(floor(from_px.y)); y < i32(ceil(to_px.y)); y++) {
        let height = min(f32(y + 1), to_px.y) - max(f32(y), from_px.y);
        for (var x = i32(floor(from_px.x)); x < i32(ceil(to_px.x)); x++) {
            let width = min(f32(x + 1), to_px.x) - max(f32(x), from_px.x);
            sum += core_internal_input_texel(vec2i(x, y)) * (width * height);
            area += width * height;
        }
    }
    return sum / max(area, 1e-8);
}

fn sample_source_over_footprint(q: vec2f, fp: vec2f) -> vec4f {
    let widened = core_internal_share_of_widened_filter(max(fp.x, fp.y));
    if (widened <= 0.0) { return core_internal_sample_cubic(q); }
    if (widened >= 1.0) { return source_area_mean(q, fp); }
    return mix(core_internal_sample_cubic(q), source_area_mean(q, fp), widened);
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
