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

const PROBE_MODE_RADIAL_K_IN_XYZ: f32 = 1.0;
const PROBE_MODE_GAIN_GRIDS_IN_DATA: f32 = 2.0;

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let k = core_probe();
    var gain = 1.0;
    if (k.w == PROBE_MODE_RADIAL_K_IN_XYZ) {
        let half = ctx.frame * 0.5;
        let d = (ctx.pos - half) / length(half);
        let r2_one_at_corners = dot(d, d);
        let r2 = r2_one_at_corners;
        gain = 1.0 / (1.0 + r2 * (k.x + r2 * (k.y + r2 * k.z)));
    } else if (k.w == PROBE_MODE_GAIN_GRIDS_IN_DATA) {
        let period = vec2u(u32(core_probe_data(0u)), u32(core_probe_data(1u)));
        let site = vec2u(ctx.px + core_globals.origin) % period;
        gain = grid_gain(site.y * period.x + site.x, ctx.pos / ctx.frame);
    }
    let unclamped_as_the_cpu_sends_only_gains_within_gain_range = px.r * gain;
    return vec4f(unclamped_as_the_cpu_sends_only_gains_within_gain_range, 0.0, 0.0, 1.0);
}
