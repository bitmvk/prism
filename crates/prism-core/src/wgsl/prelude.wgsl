struct PixelCtx {
    pos: vec2f,
    px: vec2i,
    scale: f32,
    frame: vec2f,
}

struct PassCtx {
    px: vec2i,
    size: vec2u,
}

struct CoreDab { pos: vec2f, radius: f32, hardness: f32, flow: f32, erase: f32 }

fn core_px_to_pos(px: vec2f) -> vec2f { return (px + vec2f(core_globals.origin)) / (core_globals.scale * core_globals.long_edge); }
fn core_pos_to_px(pos: vec2f) -> vec2f { return pos * core_globals.scale * core_globals.long_edge - vec2f(core_globals.origin); }
fn core_source_px(v: f32) -> f32 { return v * core_globals.source_scale; }
fn core_frame_size() -> vec2f { return core_globals.frame; }
fn core_px_per_pt() -> f32 { return core_globals.scale * core_globals.long_edge; }
fn core_long_edge() -> f32 { return core_globals.long_edge; }
fn core_origin() -> vec2i { return core_globals.origin; }
fn core_cfa_size() -> vec2u { return core_globals.cfa_size; }
fn core_lens_focal() -> f32 { return core_globals.lens_focal; }
fn core_probe() -> vec4f { return core_globals.probe; }
fn core_as_shot() -> vec2f { return core_globals.as_shot; }
fn core_probe_len() -> u32 { return core_globals.probe_len; }
fn core_probe_data(i: u32) -> f32 {
    return textureLoad(core_probe_tex, vec2i(i32(i % core_internal_probe_row_floats), i32(i / core_internal_probe_row_floats)), 0).r;
}

fn core_internal_ctx(px: vec2i, frame: vec2f) -> PixelCtx {
    return PixelCtx(core_px_to_pos(vec2f(px) + 0.5), px, core_globals.scale, frame);
}

fn core_to_xyz(rgb: vec3f) -> vec3f { return core_globals.to_xyz * rgb; }
fn core_from_xyz(xyz: vec3f) -> vec3f { return core_globals.from_xyz * xyz; }
fn core_luminance(rgb: vec3f) -> f32 { return core_to_xyz(rgb).y; }

fn core_load(t: texture_2d<f32>, px: vec2i) -> vec4f {
    let d = vec2i(textureDimensions(t));
    return textureLoad(t, clamp(px, vec2i(0), d - 1), 0);
}

fn core_internal_blob_texel(t: texture_2d<f32>, value_of_each_code: texture_2d<f32>, px: vec2i, texels: u32) -> vec4f {
    let v = core_load(t, px);
    if (texels != core_internal_blob_codes) { return v; }
    let code = vec4i(round(v * core_internal_largest_code));
    return vec4f(
        textureLoad(value_of_each_code, vec2i(code.x, 0), 0).r,
        textureLoad(value_of_each_code, vec2i(code.y, 0), 0).r,
        textureLoad(value_of_each_code, vec2i(code.z, 0), 0).r,
        textureLoad(value_of_each_code, vec2i(code.w, 0), 0).r,
    );
}

fn core_sample_frame(t: texture_2d<f32>, pos: vec2f, frame: vec2f) -> vec4f {
    let d = vec2f(textureDimensions(t));
    let p = pos / frame * d - 0.5;
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let a = mix(core_load(t, i), core_load(t, i + vec2i(1, 0)), f.x);
    let b = mix(core_load(t, i + vec2i(0, 1)), core_load(t, i + vec2i(1, 1)), f.x);
    return mix(a, b, f.y);
}

fn core_internal_outside_frame() -> vec4f {
    return vec4f(1.0);
}

fn core_internal_is_outside_frame(c: vec4f) -> bool {
    return c.g > 0.5;
}

fn core_internal_cubic_w(t: f32) -> vec4f {
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4f(-0.5 * t3 + t2 - 0.5 * t, 1.5 * t3 - 2.5 * t2 + 1.0, -1.5 * t3 + 2.0 * t2 + 0.5 * t, 0.5 * t3 - 0.5 * t2);
}

fn core_internal_bicubic_row(t: texture_2d<f32>, i: vec2i, dy: i32, wx: vec4f) -> vec4f {
    var row = core_load(t, i + vec2i(-1, dy)) * wx.x;
    row += core_load(t, i + vec2i(0, dy)) * wx.y;
    row += core_load(t, i + vec2i(1, dy)) * wx.z;
    row += core_load(t, i + vec2i(2, dy)) * wx.w;
    return row;
}

fn core_internal_sample_bicubic_texel(t: texture_2d<f32>, p: vec2f) -> vec4f {
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let wx = core_internal_cubic_w(f.x);
    let wy = core_internal_cubic_w(f.y);
    var acc = core_internal_bicubic_row(t, i, -1, wx) * wy.x;
    acc += core_internal_bicubic_row(t, i, 0, wx) * wy.y;
    acc += core_internal_bicubic_row(t, i, 1, wx) * wy.z;
    acc += core_internal_bicubic_row(t, i, 2, wx) * wy.w;
    return acc;
}

fn core_internal_atlas_row(row: u32, x: f32) -> vec4f {
    let last = i32(core_internal_atlas_width) - 1;
    let p = clamp(x, 0.0, 1.0) * f32(last);
    let i = i32(floor(p));
    let a = textureLoad(core_atlas, vec2i(i, i32(row)), 0);
    let b = textureLoad(core_atlas, vec2i(min(i + 1, last), i32(row)), 0);
    return mix(a, b, p - floor(p));
}

fn core_curve(c: CoreCurve, x: f32) -> f32 {
    var v = x;
    if (c.periodic != 0u) { v = fract(x); }
    return core_internal_atlas_row(c.row, v).r;
}

fn core_gradient(g: CoreGradient, t: f32) -> vec3f { return core_internal_atlas_row(g.row, t).rgb; }

fn core_internal_lut_corner(l: CoreLut3d, i: vec3i, corner: vec3i) -> vec3f {
    let q = min(i + corner, vec3i(i32(l.size) - 1));
    return textureLoad(core_luts, vec3i(q.x, q.y, i32(l.slot * l.size) + q.z), 0).rgb;
}

fn core_lut3d(l: CoreLut3d, rgb: vec3f) -> vec3f {
    if (l.present == 0u) { return rgb; }
    let n = f32(l.size - 1u);
    let p = clamp(rgb, vec3f(0.0), vec3f(1.0)) * n;
    let i = vec3i(floor(p));
    let f = p - floor(p);
    let g = 1.0 - f;
    var acc = core_internal_lut_corner(l, i, vec3i(0, 0, 0)) * (g.x * g.y * g.z);
    acc += core_internal_lut_corner(l, i, vec3i(1, 0, 0)) * (f.x * g.y * g.z);
    acc += core_internal_lut_corner(l, i, vec3i(0, 1, 0)) * (g.x * f.y * g.z);
    acc += core_internal_lut_corner(l, i, vec3i(1, 1, 0)) * (f.x * f.y * g.z);
    acc += core_internal_lut_corner(l, i, vec3i(0, 0, 1)) * (g.x * g.y * f.z);
    acc += core_internal_lut_corner(l, i, vec3i(1, 0, 1)) * (f.x * g.y * f.z);
    acc += core_internal_lut_corner(l, i, vec3i(0, 1, 1)) * (g.x * f.y * f.z);
    acc += core_internal_lut_corner(l, i, vec3i(1, 1, 1)) * (f.x * f.y * f.z);
    return acc;
}

fn core_data_at(i: u32) -> f32 { return core_data[i]; }

fn core_dab(r: CoreDataRef, i: u32) -> CoreDab {
    let b = r.offset + i * r.stride;
    return CoreDab(vec2f(core_data[b], core_data[b + 1u]), core_data[b + 2u], core_data[b + 3u], core_data[b + 4u], core_data[b + 5u]);
}

var<private> core_internal_dab_base_value: f32;
fn core_dab_base() -> f32 { return core_internal_dab_base_value; }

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

fn core_cfa(px: vec2i) -> u32 {
    let q = px + core_globals.origin;
    let s = vec2i(core_globals.cfa_size);
    let c = ((q % s) + s) % s;
    let i = u32(c.y * s.x + c.x);
    return core_globals.cfa[i / 4u][i % 4u];
}

fn core_internal_blend(a: vec4f, b: vec4f, opacity: f32, mode: u32) -> vec4f {
    var r = b;
    if (mode == core_internal_blend_luminosity) {
        let la = max(core_luminance(a.rgb), 1e-8);
        r = vec4f(a.rgb * (core_luminance(b.rgb) / la), b.a);
    } else if (mode == core_internal_blend_color) {
        let lb = max(core_luminance(b.rgb), 1e-8);
        r = vec4f(b.rgb * (core_luminance(a.rgb) / lb), b.a);
    } else if (mode == core_internal_blend_multiply) {
        r = vec4f(a.rgb * b.rgb, b.a);
    }
    return mix(a, r, opacity);
}
