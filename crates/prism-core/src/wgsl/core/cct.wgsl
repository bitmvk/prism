// `#include "core/cct.wgsl"`: correlated color temperature (kelvin + tint) and Bradford
// chromatic adaptation.

// Planckian locus (Kim et al.) + tint (±150 ≈ ±0.015 Δuv, positive = magenta).
fn core_internal_planck_xy(t_in: f32) -> vec2f {
    let t = t_in; // inside `cct_to_xy`'s domain (or one tangent step past its top)
    let t1 = 1.0 / t;
    var x: f32;
    if (t <= 4000.0) {
        x = -0.2661239e9 * t1 * t1 * t1 - 0.2343589e6 * t1 * t1 + 0.8776956e3 * t1 + 0.179910;
    } else {
        x = -3.0258469e9 * t1 * t1 * t1 + 2.1070379e6 * t1 * t1 + 0.2226347e3 * t1 + 0.240390;
    }
    var y: f32;
    if (t <= 2222.0) {
        y = -1.1063814 * x * x * x - 1.34811020 * x * x + 2.18555832 * x - 0.20219683;
    } else if (t <= 4000.0) {
        y = -0.9549476 * x * x * x - 1.37418593 * x * x + 2.09137015 * x - 0.16748867;
    } else {
        y = 3.0817580 * x * x * x - 5.87338670 * x * x + 3.75112997 * x - 0.37001483;
    }
    return vec2f(x, y);
}

fn core_internal_xy_to_uv(p: vec2f) -> vec2f { let d = -2.0 * p.x + 12.0 * p.y + 3.0; return vec2f(4.0 * p.x, 6.0 * p.y) / d; }
fn core_internal_uv_to_xy(p: vec2f) -> vec2f { let d = 2.0 * p.x - 8.0 * p.y + 4.0; return vec2f(3.0 * p.x, 2.0 * p.y) / d; }

// `cct_to_xy`: `tint` in 1e-4 Δuv toward magenta. White Balance's (Lightroom) tint `t` is
// `-t / 0.3` here.
fn core_cct_to_xy(kelvin: f32, tint: f32) -> vec2f {
    let k = clamp(kelvin, 1667.0, 50000.0); // `cct_to_xy`'s domain, extrapolated past 25000 K
    let uv = core_internal_xy_to_uv(core_internal_planck_xy(k));
    let uv2 = core_internal_xy_to_uv(core_internal_planck_xy(k * 1.002)); // relative: f32 at 50000 K
    let tangent = normalize(uv2 - uv);
    let normal = vec2f(-tangent.y, tangent.x);
    return core_internal_uv_to_xy(uv + normal * (tint * 1e-4)); // normal points to the magenta side
}

fn core_internal_xy_to_xyz(p: vec2f) -> vec3f { return vec3f(p.x / p.y, 1.0, (1.0 - p.x - p.y) / p.y); }

// Bradford adaptation of a working-space color between two white chromaticities.
fn core_adapt(rgb: vec3f, from_white: vec2f, to_white: vec2f) -> vec3f {
    let b = mat3x3f(vec3f(0.8951, -0.7502, 0.0389), vec3f(0.2664, 1.7135, -0.0685), vec3f(-0.1614, 0.0367, 1.0296));
    let bi = mat3x3f(vec3f(0.9869929, 0.4323053, -0.0085287), vec3f(-0.1470543, 0.5183603, 0.0400428), vec3f(0.1599627, 0.0492912, 0.9684867));
    let s = b * core_internal_xy_to_xyz(from_white);
    let d = b * core_internal_xy_to_xyz(to_white);
    let lms = (b * core_to_xyz(rgb)) * (d / s);
    return core_from_xyz(bi * lms);
}
