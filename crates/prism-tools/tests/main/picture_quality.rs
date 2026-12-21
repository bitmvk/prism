use prism_core::Size;
use prism_core::io::Cfa;
use prism_core::testing::Gaussian;

pub fn detailed_scene(size: Size) -> impl Fn(u32, u32) -> [f32; 3] {
    move |x, y| {
        let (u, v) = (x as f32 / size.w as f32, y as f32 / size.h as f32);
        let rings = ((u - 0.5).powi(2) + (v - 0.5).powi(2)) * 260.0;
        let slanted_edge = if u * 0.8 + v * 0.3 > 0.55 { 1.0 } else { 0.35 };
        let luma = (0.45 + 0.3 * rings.cos()) * slanted_edge;
        let hue = (u * 5.0 + v * 3.0).sin();
        [
            luma * (1.0 + 0.35 * hue),
            luma,
            luma * (1.0 - 0.3 * hue) * 0.9,
        ]
    }
}

pub fn edges_and_gradients_scene(size: Size) -> impl Fn(u32, u32) -> [f32; 3] {
    move |x, y| {
        let (u, v) = (x as f32 / size.w as f32, y as f32 / size.h as f32);
        let hue = (u * 5.0 + v * 3.0).sin();
        let slanted_edge = if u * 0.8 + v * 0.3 > 0.55 { 0.7 } else { 0.25 };
        let luma = slanted_edge * (0.6 + 0.4 * v);
        [
            luma * (1.0 + 0.35 * hue),
            luma,
            luma * (1.0 - 0.3 * hue) * 0.9,
        ]
    }
}

pub fn noisy_mosaic(
    scene: impl Fn(u32, u32) -> [f32; 3],
    size: Size,
    cfa: &Cfa,
    (shot, read): (f32, f32),
) -> Vec<f32> {
    let mut random = Gaussian::seeded(3);
    (0..size.h)
        .flat_map(|y| (0..size.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let light = scene(x, y)[cfa.color_at(x, y) as usize];
            light + random.draw() * (shot * light + read * read).sqrt()
        })
        .collect()
}

pub fn psnr_db(got: &[[f32; 3]], truth: &[[f32; 3]]) -> f32 {
    let perceptual = |v: f32| v.max(0.0).sqrt();
    let squares: f64 = got
        .iter()
        .zip(truth)
        .flat_map(|(a, b)| (0..3).map(move |c| perceptual(a[c]) - perceptual(b[c])))
        .map(|d| f64::from(d * d))
        .sum();
    -10.0 * (squares / (got.len() * 3) as f64).log10() as f32
}
