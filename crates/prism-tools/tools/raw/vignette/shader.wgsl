// Frame probe (see prism-tools `vignette_correction.rs`): `core_probe().w` is the mode.
//   1: radial falloff 1 + k1 r² + k2 r⁴ + k3 r⁶ in `core_probe().xyz`, r = 1 at the frame
//      corners; each photosite is divided by it.
//   2: the file's gain grids in `core_probe_data`: [period w, h], one 7-float header per
//      pattern position (columns, rows, origin u v, spacing u v, gains offset), the gains.
//      Each photosite is multiplied by its position's bilinear gain.
//   0: no correction.

fn grid_gain(cell: u32, uv: vec2f) -> f32 {
    let b = 2u + cell * 7u;
    let n = vec2u(u32(core_probe_data(b)), u32(core_probe_data(b + 1u)));
    let origin = vec2f(core_probe_data(b + 2u), core_probe_data(b + 3u));
    let spacing = vec2f(core_probe_data(b + 4u), core_probe_data(b + 5u));
    let gains = u32(core_probe_data(b + 6u));
    let t = clamp((uv - origin) / spacing, vec2f(0.0), vec2f(n - 1u));
    let i0 = min(vec2u(floor(t)), max(n, vec2u(2u)) - 2u);
    let i1 = min(i0 + 1u, n - 1u);
    let f = t - vec2f(i0);
    let g00 = core_probe_data(gains + i0.y * n.x + i0.x);
    let g10 = core_probe_data(gains + i0.y * n.x + i1.x);
    let g01 = core_probe_data(gains + i1.y * n.x + i0.x);
    let g11 = core_probe_data(gains + i1.y * n.x + i1.x);
    return mix(mix(g00, g10, f.x), mix(g01, g11, f.x), f.y);
}

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let k = core_probe();
    var gain = 1.0;
    if (k.w == 1.0) {
        let half = ctx.frame * 0.5;
        let d = (ctx.pos - half) / length(half);
        let r2 = dot(d, d);
        gain = 1.0 / (1.0 + r2 * (k.x + r2 * (k.y + r2 * k.z)));
    } else if (k.w == 2.0) {
        let period = vec2u(u32(core_probe_data(0u)), u32(core_probe_data(1u)));
        let site = vec2u(ctx.px + core_globals.origin) % period;
        gain = grid_gain(site.y * period.x + site.x, ctx.pos / ctx.frame);
    }
    // No clamp: the CPU side only sends gains within `GAIN_RANGE`.
    return vec4f(px.r * gain, 0.0, 0.0, 1.0);
}
