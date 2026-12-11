pub(crate) fn warped_bounds(w: &crate::io::LensWarp, size: [f32; 2], r: [f32; 4]) -> [f32; 4] {
    const N: usize = 64;
    let r = [
        r[0].clamp(0.0, size[0]),
        r[1].clamp(0.0, size[1]),
        r[2].clamp(0.0, size[0]),
        r[3].clamp(0.0, size[1]),
    ];
    let c = [w.centre[0] * size[0], w.centre[1] * size[1]];
    let radius = w.max_radius(size);
    let knots: Vec<f32> = (0..crate::warp::SAMPLES)
        .map(|j| j as f32 / (crate::warp::SAMPLES - 1) as f32 * radius)
        .collect();
    let corners = [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]];
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    let mut slack = 0.0f32;
    for e in 0..4 {
        let (a, z) = (corners[e], corners[(e + 1) % 4]);
        let d = [z[0] - a[0], z[1] - a[1]];
        let len2 = d[0] * d[0] + d[1] * d[1];
        let mut edge_ts: Vec<f32> = (0..=N).map(|i| i as f32 / N as f32).collect();
        if len2 > 0.0 {
            let t0 = ((c[0] - a[0]) * d[0] + (c[1] - a[1]) * d[1]) / len2;
            edge_ts.push(t0.clamp(0.0, 1.0));
            let foot = [a[0] + t0 * d[0] - c[0], a[1] + t0 * d[1] - c[1]];
            let h2 = foot[0] * foot[0] + foot[1] * foot[1];
            for k in &knots {
                let along = k * k - h2;
                if along >= 0.0 {
                    let dt = along.sqrt() / len2.sqrt();
                    edge_ts.extend(
                        [t0 - dt, t0 + dt]
                            .into_iter()
                            .filter(|t| (0.0..=1.0).contains(t)),
                    );
                }
            }
        }
        edge_ts.sort_by(f32::total_cmp);
        for plane in 0..3 {
            let mut prev: Option<[f32; 2]> = None;
            for &t in &edge_ts {
                let q = w.source(plane, size, [a[0] + t * d[0], a[1] + t * d[1]]);
                b = [
                    b[0].min(q[0]),
                    b[1].min(q[1]),
                    b[2].max(q[0]),
                    b[3].max(q[1]),
                ];
                if let Some(p) = prev {
                    slack = slack.max((q[0] - p[0]).abs()).max((q[1] - p[1]).abs());
                }
                prev = Some(q);
            }
        }
    }
    let m = 1.0 + slack;
    [b[0] - m, b[1] - m, b[2] + m, b[3] + m]
}

pub(crate) fn max_footprint_half_extent(w: &crate::io::LensWarp) -> f32 {
    let n = crate::warp::SAMPLES;
    (0..3)
        .flat_map(|p| (1..n).map(move |i| (p, i)))
        .map(|(p, i)| {
            let (r0, r1) = ((i - 1) as f32 / (n - 1) as f32, i as f32 / (n - 1) as f32);
            let (k0, k1) = (w.ratio(p, r0), w.ratio(p, r1));
            k0.max(k1) + r1 * ((k1 - k0) / (r1 - r0)).abs()
        })
        .fold(1.0f32, f32::max)
}
