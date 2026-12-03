// Prism core prelude: prepended to every shader. Tools may call any `core_*` function except
// `core_internal_*`, which are not part of the tool API.
// Group 0 is owned by the core. Group 1 holds tool params/blobs, group 2 pass I/O.

// Images are tiles: a texture covers `region_size` px starting at `origin` (px at
// `scale`, in the current frame). Texture coordinates (`id.xy`, `PixelCtx.px`) are
// tile-local; positions (`Pt`) are always absolute. Use the core_* helpers to convert.
struct CoreGlobals {
    to_xyz: mat3x3f,      // working → XYZ (D65-relative to the working white)
    from_xyz: mat3x3f,
    frame: vec2f,         // current frame size, Pt units
    scale: f32,           // render px per source px
    long_edge: f32,       // source long edge, full-res px
    origin: vec2i,        // tile origin of this dispatch's full-scale images (px)
    input_origin: vec2i,  // tile origin of core_input (px; differs only for geometry/resampling)
    render_size: vec2u,   // dispatch grid size in px
    region_size: vec2u,   // size of this dispatch's full-scale tile in px
    cfa_size: vec2u,      // raw CFA pattern width, height (up to 8×8)
    source_scale: f32,    // render px per full-resolution source px (= scale / proxy bin)
    probe_len: u32,       // floats of the active tool's probe data (`core_probe_data`)
    cfa: array<vec4u, 16>, // raw CFA colors (0 R, 1 G, 2 B), row-major, 4 per vec4
    probe: vec4f,         // tile-consistent whole-frame probe statistic for the active tool
    // Lens focal length as a fraction of the sensor diagonal; 0 = unknown (tools fall back).
    lens_focal: f32,
    // The source's as-shot white as (kelvin, Lightroom tint), inside White Balance's ranges;
    // (6500, 0) when it has none.
    as_shot: vec2f,
}

@group(0) @binding(0) var<uniform> core_globals: CoreGlobals;
@group(0) @binding(1) var core_input: texture_2d<f32>;
@group(0) @binding(2) var core_atlas: texture_2d<f32>;      // 4096-wide rows: curves, gradients, tables
@group(0) @binding(3) var core_luts: texture_3d<f32>;      // 33³ LUT slots stacked in z
@group(0) @binding(4) var<storage, read> core_data: array<f32>;
@group(0) @binding(5) var core_probe_tex: texture_2d<f32>;   // probe data, 4096 floats per row

struct PixelCtx {
    pos: vec2f,    // Pt units (normalized to the original long edge), frame origin
    px: vec2i,     // tile-local render pixel (texture coordinate)
    scale: f32,    // render px per source px
    frame: vec2f,  // the tool's input frame size, Pt units
}

struct CoreRange { lo: f32, hi: f32, feather: f32 }
struct CoreWheel { hue: f32, sat: f32, lum: f32 }
struct CoreCurve { row: u32, periodic: u32 }
struct CoreGradient { row: u32 }
struct CoreLut3d { slot: u32, size: u32, present: u32 }
struct CoreDataRef { offset: u32, count: u32, stride: u32 }
struct CoreDab { pos: vec2f, radius: f32, hardness: f32, flow: f32, erase: f32 }

// ── coordinates & units ─────────────────────────────────────────────
// Tile-local px ↔ absolute Pt position.
fn core_px_to_pos(px: vec2f) -> vec2f { return (px + vec2f(core_globals.origin)) / (core_globals.scale * core_globals.long_edge); }
fn core_pos_to_px(pos: vec2f) -> vec2f { return pos * core_globals.scale * core_globals.long_edge - vec2f(core_globals.origin); }
fn core_source_px(v: f32) -> f32 { return v * core_globals.source_scale; }
fn core_frame_size() -> vec2f { return core_globals.frame; }
fn core_probe() -> vec4f { return core_globals.probe; }
// The source's as-shot white (kelvin, Lightroom tint, clamped to White Balance's ranges):
// the scene light its develop made neutral.
// (6500, 0), White Balance's neutral, for sources without one (already balanced pixels).
fn core_as_shot() -> vec2f { return core_globals.as_shot; }
// The active tool's `ProbeValue::data`: `core_probe_len()` floats (0 without data).
fn core_probe_len() -> u32 { return core_globals.probe_len; }
fn core_probe_data(i: u32) -> f32 {
    return textureLoad(core_probe_tex, vec2i(i32(i % 4096u), i32(i / 4096u)), 0).r;
}

fn core_ctx(px: vec2i, frame: vec2f) -> PixelCtx {
    return PixelCtx(core_px_to_pos(vec2f(px) + 0.5), px, core_globals.scale, frame);
}

// ── color (working space aware) ─────────────────────────────────────
fn core_to_xyz(rgb: vec3f) -> vec3f { return core_globals.to_xyz * rgb; }
fn core_from_xyz(xyz: vec3f) -> vec3f { return core_globals.from_xyz * xyz; }
fn core_luminance(rgb: vec3f) -> f32 { return core_to_xyz(rgb).y; }

// Working space ↔ linear sRGB / Rec.709 (D65), for tools with sRGB conventions (.cube LUTs).
fn core_to_srgb_linear(rgb: vec3f) -> vec3f {
    return core_to_xyz(rgb) * mat3x3f(
        vec3f(3.2404542, -1.5371385, -0.4985314),
        vec3f(-0.9692660, 1.8760108, 0.0415560),
        vec3f(0.0556434, -0.2040259, 1.0572252));
}
fn core_from_srgb_linear(rgb: vec3f) -> vec3f {
    return core_from_xyz(rgb * mat3x3f(
        vec3f(0.4124564, 0.3575761, 0.1804375),
        vec3f(0.2126729, 0.7151522, 0.0721750),
        vec3f(0.0193339, 0.1191920, 0.9503041)));
}

// Oklab via XYZ (D65).
fn core_to_oklab(rgb: vec3f) -> vec3f {
    let xyz = core_to_xyz(rgb);
    let lms = xyz * mat3x3f(
        vec3f(0.8189330101, 0.3618667424, -0.1288597137),
        vec3f(0.0329845436, 0.9293118715, 0.0361456387),
        vec3f(0.0482003018, 0.2643662691, 0.6338517070));
    let l = sign(lms) * pow(abs(lms), vec3f(1.0 / 3.0));
    return l * mat3x3f(
        vec3f(0.2104542553, 0.7936177850, -0.0040720468),
        vec3f(1.9779984951, -2.4285922050, 0.4505937099),
        vec3f(0.0259040371, 0.7827717662, -0.8086757660));
}

fn core_from_oklab(lab: vec3f) -> vec3f {
    let l = lab * mat3x3f(
        vec3f(1.0, 0.3963377774, 0.2158037573),
        vec3f(1.0, -0.1055613458, -0.0638541728),
        vec3f(1.0, -0.0894841775, -1.2914855480));
    let lms = l * l * l;
    let xyz = lms * mat3x3f(
        vec3f(1.2270138511, -0.5577999807, 0.2812561490),
        vec3f(-0.0405801784, 1.1122568696, -0.0716766787),
        vec3f(-0.0763812845, -0.4214819784, 1.5861632204));
    return core_from_xyz(xyz);
}

// LCh: L, chroma, hue in degrees 0..360.
fn core_to_oklch(rgb: vec3f) -> vec3f {
    let lab = core_to_oklab(rgb);
    let c = length(lab.yz);
    // atan2(0, 0) is undefined (and NaN on some mobile Vulkan drivers): a neutral has no
    // hue, so pin it to 0 instead of letting NaN propagate through the hue curves.
    var h = 0.0;
    if (c > 1e-8) {
        h = degrees(atan2(lab.z, lab.y));
        if (h < 0.0) { h += 360.0; }
    }
    return vec3f(lab.x, c, h);
}

fn core_from_oklch(lch: vec3f) -> vec3f {
    let h = radians(lch.z);
    return core_from_oklab(vec3f(lch.x, lch.y * cos(h), lch.y * sin(h)));
}

fn core_to_hsv(c: vec3f) -> vec3f {
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    let d = mx - mn;
    var h = 0.0;
    if (d > 1e-8) {
        if (mx == c.r) { h = (c.g - c.b) / d; }
        else if (mx == c.g) { h = 2.0 + (c.b - c.r) / d; }
        else { h = 4.0 + (c.r - c.g) / d; }
        h = fract(h / 6.0 + 1.0);
    }
    var s = 0.0;
    if (mx > 1e-8) { s = d / mx; }
    return vec3f(h, s, mx);
}

fn core_from_hsv(c: vec3f) -> vec3f {
    let k = vec3f(1.0, 2.0 / 3.0, 1.0 / 3.0);
    let p = abs(fract(vec3f(c.x) + k) * 6.0 - 3.0);
    return c.z * mix(vec3f(1.0), clamp(p - 1.0, vec3f(0.0), vec3f(1.0)), c.y);
}

// Planckian locus (Kim et al.) + tint (±150 ≈ ±0.015 Δuv, positive = magenta).
fn core_planck_xy(t_in: f32) -> vec2f {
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

fn core_xy_to_uv(p: vec2f) -> vec2f { let d = -2.0 * p.x + 12.0 * p.y + 3.0; return vec2f(4.0 * p.x, 6.0 * p.y) / d; }
fn core_uv_to_xy(p: vec2f) -> vec2f { let d = 2.0 * p.x - 8.0 * p.y + 4.0; return vec2f(3.0 * p.x, 2.0 * p.y) / d; }

// `cct_to_xy`: `tint` in 1e-4 Δuv toward magenta. White Balance's (Lightroom) tint `t` is
// `-t / 0.3` here.
fn core_cct_to_xy(kelvin: f32, tint: f32) -> vec2f {
    let k = clamp(kelvin, 1667.0, 50000.0); // `cct_to_xy`'s domain, extrapolated past 25000 K
    let uv = core_xy_to_uv(core_planck_xy(k));
    let uv2 = core_xy_to_uv(core_planck_xy(k * 1.002)); // relative: f32 at 50000 K
    let tangent = normalize(uv2 - uv);
    let normal = vec2f(-tangent.y, tangent.x);
    return core_uv_to_xy(uv + normal * (tint * 1e-4)); // normal points to the magenta side
}

fn core_xy_to_xyz(p: vec2f) -> vec3f { return vec3f(p.x / p.y, 1.0, (1.0 - p.x - p.y) / p.y); }

// Bradford adaptation of a working-space color between two white chromaticities.
fn core_adapt(rgb: vec3f, from_white: vec2f, to_white: vec2f) -> vec3f {
    let b = mat3x3f(vec3f(0.8951, -0.7502, 0.0389), vec3f(0.2664, 1.7135, -0.0685), vec3f(-0.1614, 0.0367, 1.0296));
    let bi = mat3x3f(vec3f(0.9869929, 0.4323053, -0.0085287), vec3f(-0.1470543, 0.5183603, 0.0400428), vec3f(0.1599627, 0.0492912, 0.9684867));
    let s = b * core_xy_to_xyz(from_white);
    let d = b * core_xy_to_xyz(to_white);
    let lms = (b * core_to_xyz(rgb)) * (d / s);
    return core_from_xyz(bi * lms);
}

fn core_encode_srgb(x: vec3f) -> vec3f {
    return select(1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055, x * 12.92, x <= vec3f(0.0031308));
}
fn core_decode_srgb(x: vec3f) -> vec3f {
    return select(pow((max(x, vec3f(0.0)) + 0.055) / 1.055, vec3f(2.4)), x / 12.92, x <= vec3f(0.04045));
}
fn core_encode_pq(x: vec3f) -> vec3f {
    let p = pow(max(x, vec3f(0.0)), vec3f(0.1593017578125));
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), vec3f(78.84375));
}
fn core_decode_pq(x: vec3f) -> vec3f {
    let p = pow(max(x, vec3f(0.0)), vec3f(1.0 / 78.84375));
    return pow(max(p - 0.8359375, vec3f(0.0)) / (18.8515625 - 18.6875 * p), vec3f(1.0 / 0.1593017578125));
}
fn core_log2_safe(x: vec3f) -> vec3f { return log2(max(x, vec3f(1e-10))); }

// ── sampling ────────────────────────────────────────────────────────
fn core_load(t: texture_2d<f32>, px: vec2i) -> vec4f {
    let d = vec2i(textureDimensions(t));
    return textureLoad(t, clamp(px, vec2i(0), d - 1), 0);
}

// Bilinear sample at `pos` (Pt units) of a texture covering a whole frame of size `frame`
// (blobs: baked masks, displacement fields).
fn core_sample_frame(t: texture_2d<f32>, pos: vec2f, frame: vec2f) -> vec4f {
    let d = vec2f(textureDimensions(t));
    let p = pos / frame * d - 0.5;
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let a = mix(core_load(t, i), core_load(t, i + vec2i(1, 0)), f.x);
    let b = mix(core_load(t, i + vec2i(0, 1)), core_load(t, i + vec2i(1, 1)), f.x);
    return mix(a, b, f.y);
}

// Bilinear sample of a tile texture (full scale or a scaled intermediate) at absolute `pos`.
fn core_sample(t: texture_2d<f32>, pos: vec2f) -> vec4f {
    let u = core_pos_to_px(pos) / vec2f(core_globals.region_size);
    let p = u * vec2f(textureDimensions(t)) - 0.5;
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let a = mix(core_load(t, i), core_load(t, i + vec2i(1, 0)), f.x);
    let b = mix(core_load(t, i + vec2i(0, 1)), core_load(t, i + vec2i(1, 1)), f.x);
    return mix(a, b, f.y);
}

fn core_cubic_w(t: f32) -> vec4f {
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4f(-0.5 * t3 + t2 - 0.5 * t, 1.5 * t3 - 2.5 * t2 + 1.0, -1.5 * t3 + 2.0 * t2 + 0.5 * t, 0.5 * t3 - 0.5 * t2);
}

// Catmull-Rom sample at texel coordinate `p` (texel centers are integers).
fn core_sample_bicubic_texel(t: texture_2d<f32>, p: vec2f) -> vec4f {
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let wx = core_cubic_w(f.x);
    let wy = core_cubic_w(f.y);
    var acc = vec4f(0.0);
    for (var y = 0; y < 4; y++) {
        var row = vec4f(0.0);
        for (var x = 0; x < 4; x++) {
            row += core_load(t, i + vec2i(x - 1, y - 1)) * wx[x];
        }
        acc += row * wy[y];
    }
    return acc;
}

// Catmull-Rom sample of a whole-frame texture (blobs).
fn core_sample_bicubic_frame(t: texture_2d<f32>, pos: vec2f, frame: vec2f) -> vec4f {
    return core_sample_bicubic_texel(t, pos / frame * vec2f(textureDimensions(t)) - 0.5);
}

// Catmull-Rom sample of a full-scale tile texture at absolute `pos`.
fn core_sample_bicubic(t: texture_2d<f32>, pos: vec2f) -> vec4f {
    return core_sample_bicubic_texel(t, core_pos_to_px(pos) - 0.5);
}

fn core_atlas_row(row: u32, x: f32) -> vec4f {
    let p = clamp(x, 0.0, 1.0) * 4095.0;
    let i = i32(floor(p));
    let a = textureLoad(core_atlas, vec2i(i, i32(row)), 0);
    let b = textureLoad(core_atlas, vec2i(min(i + 1, 4095), i32(row)), 0);
    return mix(a, b, p - floor(p));
}

fn core_curve(c: CoreCurve, x: f32) -> f32 {
    var v = x;
    if (c.periodic != 0u) { v = fract(x); }
    return core_atlas_row(c.row, v).r;
}

fn core_gradient(g: CoreGradient, t: f32) -> vec3f { return core_atlas_row(g.row, t).rgb; }

fn core_lut3d(l: CoreLut3d, rgb: vec3f) -> vec3f {
    if (l.present == 0u) { return rgb; }
    let n = f32(l.size - 1u);
    let p = clamp(rgb, vec3f(0.0), vec3f(1.0)) * n;
    let i = vec3i(floor(p));
    let f = p - floor(p);
    let z0 = i32(l.slot * l.size);
    let m = i32(l.size) - 1;
    var acc = vec3f(0.0);
    for (var k = 0; k < 8; k++) {
        let o = vec3i(k & 1, (k >> 1) & 1, (k >> 2) & 1);
        let q = min(i + o, vec3i(m));
        let w = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1) * select(1.0 - f.z, f.z, o.z == 1);
        acc += textureLoad(core_luts, vec3i(q.x, q.y, z0 + q.z), 0).rgb * w;
    }
    return acc;
}

fn core_data_at(i: u32) -> f32 { return core_data[i]; }

fn core_dab(r: CoreDataRef, i: u32) -> CoreDab {
    let b = r.offset + i * r.stride;
    return CoreDab(vec2f(core_data[b], core_data[b + 1u]), core_data[b + 2u], core_data[b + 3u], core_data[b + 4u], core_data[b + 5u]);
}

// Internal: the mask value to start folding dabs from. A Pixel mask tool with one Strokes
// param that reads this promises that its result is its dabs applied in order, starting from this
// value, that a dab only changes pixels closer than its radius, and that nothing else in
// the image affects it (`px` is 0). The core may then hand it only some of the dabs at a
// time, with the result of the earlier ones here. 0 without earlier dabs.
var<private> core_internal_dab_base_value: f32;
fn core_internal_dab_base() -> f32 { return core_internal_dab_base_value; }

fn core_path_point(r: CoreDataRef, i: u32) -> vec2f {
    let b = r.offset + i * r.stride;
    return vec2f(core_data[b], core_data[b + 1u]);
}

// ── misc ────────────────────────────────────────────────────────────
// Position-stable noise in [0,1): keyed on source pixels, so grain matches at any zoom.
fn core_hash(pos: vec2f, seed: u32) -> f32 {
    let q = vec2u(vec2i(floor(pos * core_globals.long_edge)) + vec2i(1 << 20));
    var h = q.x * 1664525u + q.y * 22695477u + seed * 2654435761u;
    h ^= h >> 16u; h *= 2246822519u; h ^= h >> 13u; h *= 3266489917u; h ^= h >> 16u;
    return f32(h) / 4294967296.0;
}

fn core_smoothstep_range(x: f32, r: CoreRange) -> f32 {
    let f = max(r.feather, 1e-6);
    return smoothstep(r.lo - f, r.lo, x) * (1.0 - smoothstep(r.hi, r.hi + f, x));
}

// CFA color (0 R, 1 G, 2 B) of the photosite at tile-local `px`.
fn core_cfa(px: vec2i) -> u32 {
    let q = px + core_globals.origin;
    let s = vec2i(core_globals.cfa_size);
    let c = ((q % s) + s) % s;
    let i = u32(c.y * s.x + c.x);
    return core_globals.cfa[i / 4u][i % 4u];
}

// Blend modes: 0 normal, 1 luminosity, 2 color, 3 multiply.
fn core_blend(a: vec4f, b: vec4f, opacity: f32, mode: u32) -> vec4f {
    var r = b;
    if (mode == 1u) {
        let la = max(core_luminance(a.rgb), 1e-8);
        r = vec4f(a.rgb * (core_luminance(b.rgb) / la), b.a);
    } else if (mode == 2u) {
        let lb = max(core_luminance(b.rgb), 1e-8);
        r = vec4f(b.rgb * (core_luminance(a.rgb) / lb), b.a);
    } else if (mode == 3u) {
        r = vec4f(a.rgb * b.rgb, b.a);
    }
    return mix(a, r, opacity);
}
