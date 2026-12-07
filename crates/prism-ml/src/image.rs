//! Image preparation for models: working space → sRGB, resampling, tensor layout.

use crate::manifest::{Aspect, InputSpec, Layout};
use prism_core::color::{Primaries, WorkingSpace, rgb_matrix};
use prism_core::geom::Size;
use prism_core::tool::CpuImage;

/// The model input size for an image of `size` at long edge `edge`.
pub fn input_size(spec: &InputSpec, size: Size, edge: u32) -> Size {
    match spec.aspect {
        Aspect::Stretch => Size::new(edge, edge),
        Aspect::Keep { multiple } => {
            let long = size.w.max(size.h).max(1) as f32;
            let round = |v: f32| (((v / multiple as f32).round() as u32).max(1)) * multiple;
            let s = edge as f32 / long;
            Size::new(round(size.w as f32 * s), round(size.h as f32 * s))
        }
    }
}

/// `image` (linear, in `working`) as the model's input tensor data at `to`.
pub fn tensor(image: &CpuImage, working: &WorkingSpace, spec: &InputSpec, to: Size) -> Vec<f32> {
    let m = rgb_matrix(&working.primaries, &Primaries::REC709);
    let srgb: Vec<[f32; 3]> = image
        .data
        .iter()
        .map(|p| {
            let l = m.apply([p[0] as f64, p[1] as f64, p[2] as f64]);
            l.map(|v| encode_srgb(v.clamp(0.0, 1.0) as f32))
        })
        .collect();
    srgb_tensor(&srgb, image.size, spec, to)
}

/// sRGB pixels (0..1) of `size` as the model's input tensor data at `to`.
pub fn srgb_tensor(srgb: &[[f32; 3]], size: Size, spec: &InputSpec, to: Size) -> Vec<f32> {
    let px = resample(srgb, size, to);
    let n = (to.w * to.h) as usize;
    let mut out = vec![0.0f32; 3 * n];
    for (i, p) in px.iter().enumerate() {
        for c in 0..3 {
            let v = (p[c] * spec.scale - spec.mean[c]) / spec.std[c];
            match spec.layout {
                Layout::Nchw => out[c * n + i] = v,
                Layout::Nhwc => out[i * 3 + c] = v,
            }
        }
    }
    out
}

fn encode_srgb(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// Resamples `src` (`from` px) to `to`: an area average when shrinking, bilinear when
/// growing, pixel centers aligned (so a mask resampled back lines up with the photo).
pub fn resample<const C: usize>(src: &[[f32; C]], from: Size, to: Size) -> Vec<[f32; C]> {
    let axis = |n_from: u32, n_to: u32| -> Vec<Vec<(usize, f32)>> {
        let s = n_from as f32 / n_to as f32;
        (0..n_to)
            .map(|o| {
                if s > 1.0 {
                    // Box filter over the source span of this output pixel.
                    let (a, b) = (o as f32 * s, (o + 1) as f32 * s);
                    let mut taps = Vec::new();
                    let mut i = a.floor() as u32;
                    while (i as f32) < b && i < n_from {
                        let w = (b.min(i as f32 + 1.0) - a.max(i as f32)).max(0.0);
                        taps.push((i as usize, w / s));
                        i += 1;
                    }
                    taps
                } else {
                    let p = ((o as f32 + 0.5) * s - 0.5).clamp(0.0, (n_from - 1) as f32);
                    let i = p.floor() as usize;
                    let f = p - i as f32;
                    let j = (i + 1).min(n_from as usize - 1);
                    vec![(i, 1.0 - f), (j, f)]
                }
            })
            .collect()
    };
    let (xs, ys) = (axis(from.w, to.w), axis(from.h, to.h));
    let mut out = Vec::with_capacity((to.w * to.h) as usize);
    for ty in &ys {
        for tx in &xs {
            let mut acc = [0.0f32; C];
            for &(y, wy) in ty {
                for &(x, wx) in tx {
                    let p = &src[y * from.w as usize + x];
                    (0..C).for_each(|c| acc[c] += p[c] * wx * wy);
                }
            }
            out.push(acc);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_keeps_flat_images_flat_and_shrinks_by_area() {
        let flat = vec![[0.25f32]; 12 * 8];
        assert!(
            resample(&flat, Size::new(12, 8), Size::new(5, 3))
                .iter()
                .all(|p| (p[0] - 0.25).abs() < 1e-6)
        );
        assert!(
            resample(&flat, Size::new(12, 8), Size::new(31, 17))
                .iter()
                .all(|p| (p[0] - 0.25).abs() < 1e-6)
        );
        // A 4 px wide stripe pattern halves to its 2 px means.
        let src: Vec<[f32; 1]> = (0..4).map(|x| [x as f32]).collect();
        let got = resample(&src, Size::new(4, 1), Size::new(2, 1));
        assert_eq!(got, vec![[0.5], [2.5]]);
    }

    #[test]
    fn keep_aspect_rounds_to_the_multiple() {
        let spec: InputSpec =
            serde_json::from_str(r#"{"sizes":[1024],"aspect":{"type":"keep","multiple":32}}"#)
                .unwrap();
        assert_eq!(
            input_size(&spec, Size::new(6000, 4000), 1024),
            Size::new(1024, 672)
        );
    }
}
