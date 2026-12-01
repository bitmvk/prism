// Box-average `src` into a downscaled texture of size `dst_dims` at `id`.
fn clarity_downsample(src: texture_2d<f32>, dst_dims: vec2u, id: vec2u) -> vec4f {
    let ratio = vec2f(textureDimensions(src)) / vec2f(dst_dims);
    let x0 = vec2i(floor(vec2f(id) * ratio));
    let x1 = max(vec2i(ceil((vec2f(id) + 1.0) * ratio)), x0 + 1);
    var acc = vec4f(0.0);
    var n = 0.0;
    for (var y = x0.y; y < x1.y; y++) {
        for (var x = x0.x; x < x1.x; x++) {
            acc += core_load(src, vec2i(x, y));
            n += 1.0;
        }
    }
    return acc / n;
}

// 1D Gaussian blur at quarter resolution along `dir` (`(1, 0)` or `(0, 1)`).
// `radius` is in render pixels; the texture is 1/4 size.
fn clarity_blur_1d(src: texture_2d<f32>, px: vec2i, dir: vec2i, radius: f32) -> vec4f {
    let sigma = max(radius * 0.25 * 0.5, 0.5);
    let r = min(i32(ceil(sigma * 3.0)), 48);
    var acc = vec4f(0.0);
    var ws = 0.0;
    for (var i = -r; i <= r; i++) {
        let w = exp(-f32(i * i) / (2.0 * sigma * sigma));
        acc += core_load(src, px + dir * i) * w;
        ws += w;
    }
    return acc / ws;
}

// Tile-invariant bilinear sample of the quarter-res blur texture at full-res `px`.
fn clarity_sample_quarter(t: texture_2d<f32>, px: vec2i) -> vec4f {
    let p = (vec2f(px) + 0.5) * 0.25 - 0.5;
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let a = mix(core_load(t, i), core_load(t, i + vec2i(1, 0)), f.x);
    let b = mix(core_load(t, i + vec2i(0, 1)), core_load(t, i + vec2i(1, 1)), f.x);
    return mix(a, b, f.y);
}

// Local contrast in log luminance against the blurred local mean, weighted to midtones.
fn clarity_combine(c: vec4f, blur_tex: texture_2d<f32>, px: vec2i, amount: f32) -> vec4f {
    if (amount == 0.0) { return c; }
    let l = max(core_luminance(c.rgb), 1e-6);
    let lb = max(core_luminance(clarity_sample_quarter(blur_tex, px).rgb), 1e-6);
    let ev = log2(l / 0.18);
    let mid = 1.0 - smoothstep(1.0, 4.0, abs(ev));
    let delta = amount / 100.0 * 0.6 * (log2(l) - log2(lb)) * mid;
    return vec4f(c.rgb * exp2(delta), c.a);
}
