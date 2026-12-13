use prism_core::tool::ProbeCtx;

pub fn dark_channel_airlight(probe: &ProbeCtx) -> [f32; 4] {
    let w = probe.input.size.w as usize;
    let h = probe.input.size.h as usize;
    let n = w * h;
    if n == 0 || probe.input.data.len() < n {
        return [1.0, 1.0, 1.0, 1.0];
    }

    let rgb_img: Vec<[f32; 3]> = probe.input.data[..n]
        .iter()
        .map(|px| [px[0], px[1], px[2]])
        .collect();
    let dark_channel_before_patch_min: Vec<f32> = rgb_img
        .iter()
        .map(|c| c[0].min(c[1]).min(c[2]).max(0.0))
        .collect();

    let r = ((w.max(h) as f32 * 0.015).round() as isize).clamp(1, 3);
    let within = |at: usize, len: usize| {
        (at as isize - r).max(0) as usize..=(at as isize + r).min(len as isize - 1) as usize
    };
    let mut dark = vec![0.0f32; n];
    for y in 0..h {
        for x in 0..w {
            let window = within(y, h).flat_map(|yi| within(x, w).map(move |xi| yi * w + xi));
            dark[y * w + x] = window
                .map(|i| dark_channel_before_patch_min[i])
                .fold(f32::INFINITY, f32::min);
        }
    }

    const BRIGHTEST_DARK_CHANNEL_SHARE: f32 = 0.001;
    let k = ((n as f32 * BRIGHTEST_DARK_CHANNEL_SHARE).ceil() as usize).clamp(1, n);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| dark[b].total_cmp(&dark[a]).then_with(|| a.cmp(&b)));

    let mut sum = [0.0f64; 3];
    for &idx in &order[..k] {
        for c in 0..3 {
            sum[c] += rgb_img[idx][c].max(0.0) as f64;
        }
    }
    let inv = 1.0 / k as f64;
    const MIN_AIRLIGHT: f64 = 0.02;
    [
        (sum[0] * inv).max(MIN_AIRLIGHT) as f32,
        (sum[1] * inv).max(MIN_AIRLIGHT) as f32,
        (sum[2] * inv).max(MIN_AIRLIGHT) as f32,
        1.0,
    ]
}
