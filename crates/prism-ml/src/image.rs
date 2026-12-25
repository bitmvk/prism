use crate::manifest::{Aspect, InputSpec, Layout};
use prism_core::color::{Primaries, WorkingSpace, rgb_matrix, srgb_encode};
use prism_core::geom::Size;
use prism_core::parallel::{for_each_row_band, for_each_row_in_parallel};
use prism_core::tool::CpuImage;

pub struct Tensor {
    #[cfg(not(target_os = "android"))]
    pub shape: [usize; 4],
    pub values: Vec<f32>,
}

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

pub fn tensor(image: &CpuImage, working: &WorkingSpace, spec: &InputSpec, to: Size) -> Tensor {
    let m = rgb_matrix(&working.primaries, &Primaries::REC709);
    let encoded = |p: &[f32; 4]| -> [f32; 3] {
        let l = m.apply([p[0] as f64, p[1] as f64, p[2] as f64]);
        l.map(|v| srgb_encode(v.clamp(0.0, 1.0) as f32))
    };
    if image.size == to {
        return normalized_tensor(to, spec, |i| encoded(&image.data[i]));
    }
    let mut srgb = vec![[0.0f32; 3]; image.data.len()];
    for_each_row_band(&mut srgb, image.size.w as usize, |first_row, band| {
        let start = first_row * image.size.w as usize;
        for (out, p) in band.iter_mut().zip(&image.data[start..]) {
            *out = encoded(p);
        }
    });
    srgb_tensor(&srgb, image.size, spec, to)
}

pub fn srgb_tensor(srgb: &[[f32; 3]], size: Size, spec: &InputSpec, to: Size) -> Tensor {
    if size == to {
        return normalized_tensor(to, spec, |i| srgb[i]);
    }
    let px = resample(srgb, size, to);
    normalized_tensor(to, spec, |i| px[i])
}

fn normalized_tensor(
    size: Size,
    spec: &InputSpec,
    srgb_at: impl Fn(usize) -> [f32; 3] + Sync,
) -> Tensor {
    let (w, n) = (size.w as usize, (size.w * size.h) as usize);
    let normalized = |p: [f32; 3]| -> [f32; 3] {
        std::array::from_fn(|c| (p[c] * spec.scale - spec.mean[c]) / spec.std[c])
    };
    let mut out = vec![0.0f32; 3 * n];
    match spec.layout {
        Layout::Nhwc => for_each_row_band(&mut out, 3 * w, |first_row, band| {
            let start = first_row * w;
            for (i, rgb) in band.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                rgb.copy_from_slice(&normalized(srgb_at(start + i)));
            }
        }),
        Layout::Nchw => {
            let (r, gb) = out.split_at_mut(n);
            let (g, b) = gb.split_at_mut(n);
            let rows = (r.chunks_mut(w).zip(g.chunks_mut(w)).zip(b.chunks_mut(w))).collect();
            for_each_row_in_parallel(rows, 3 * w, |y, ((r, g), b)| {
                for (i, ((r, g), b)) in r.iter_mut().zip(g).zip(b).enumerate() {
                    [*r, *g, *b] = normalized(srgb_at(y * w + i));
                }
            });
        }
    }
    Tensor {
        #[cfg(not(target_os = "android"))]
        shape: spec.layout.shape(size),
        values: out,
    }
}

fn area_average_taps_when_shrinking(
    o: u32,
    n_from: u32,
    src_px_per_dst_px: f32,
) -> Vec<(usize, f32)> {
    let (a, b) = (
        o as f32 * src_px_per_dst_px,
        (o + 1) as f32 * src_px_per_dst_px,
    );
    let mut taps = Vec::new();
    let mut i = a.floor() as u32;
    while (i as f32) < b && i < n_from {
        let w = (b.min(i as f32 + 1.0) - a.max(i as f32)).max(0.0);
        taps.push((i as usize, w / src_px_per_dst_px));
        i += 1;
    }
    taps
}

fn center_aligned_bilinear_taps(o: u32, n_from: u32, src_px_per_dst_px: f32) -> Vec<(usize, f32)> {
    let p = ((o as f32 + 0.5) * src_px_per_dst_px - 0.5).clamp(0.0, (n_from - 1) as f32);
    let i = p.floor() as usize;
    let f = p - i as f32;
    let j = (i + 1).min(n_from as usize - 1);
    vec![(i, 1.0 - f), (j, f)]
}

type Taps = Vec<(usize, f32)>;

fn axis_taps(n_from: u32, n_to: u32) -> Vec<Taps> {
    let src_px_per_dst_px = n_from as f32 / n_to as f32;
    (0..n_to)
        .map(|o| {
            if src_px_per_dst_px > 1.0 {
                area_average_taps_when_shrinking(o, n_from, src_px_per_dst_px)
            } else {
                center_aligned_bilinear_taps(o, n_from, src_px_per_dst_px)
            }
        })
        .collect()
}

pub fn resample<const C: usize>(src: &[[f32; C]], from: Size, to: Size) -> Vec<[f32; C]> {
    if from == to {
        return src.to_vec();
    }
    let (xs, ys) = (axis_taps(from.w, to.w), axis_taps(from.h, to.h));
    let (from_w, to_w) = (from.w as usize, to.w as usize);
    let mut out = vec![[0.0f32; C]; to_w * to.h as usize];
    for_each_row_band(&mut out, to_w, |first_row, band| {
        let mut down = vec![[0.0f32; C]; from_w];
        for (dy, out_row) in band.chunks_mut(to_w).enumerate() {
            down.fill([0.0; C]);
            for &(y, wy) in &ys[first_row + dy] {
                let src_row = &src[y * from_w..(y + 1) * from_w];
                for (d, p) in down.iter_mut().zip(src_row) {
                    (0..C).for_each(|c| d[c] += p[c] * wy);
                }
            }
            for (o, tx) in out_row.iter_mut().zip(&xs) {
                let mut acc = [0.0f32; C];
                for &(x, wx) in tx {
                    (0..C).for_each(|c| acc[c] += down[x][c] * wx);
                }
                *o = acc;
            }
        }
    });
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
        let src: Vec<[f32; 1]> = (0..4).map(|x| [x as f32]).collect();
        let got = resample(&src, Size::new(4, 1), Size::new(2, 1));
        assert_eq!(
            got,
            vec![[0.5], [2.5]],
            "a 4 px ramp halves to its 2 px means"
        );
    }

    #[test]
    fn a_tensor_at_the_image_size_skips_the_resample_and_matches_one_through_it() {
        let spec: InputSpec = serde_json::from_str(
            r#"{"sizes":[4],"layout":"nchw","mean":[0.1,0.2,0.3],"std":[0.5,0.6,0.7]}"#,
        )
        .unwrap();
        let size = Size::new(4, 3);
        let srgb: Vec<[f32; 3]> = (0..12)
            .map(|i| [i as f32 / 12.0, 1.0 - i as f32 / 12.0, 0.5])
            .collect();
        let direct = srgb_tensor(&srgb, size, &spec, size).values;
        let n = srgb.len();
        for (i, p) in srgb.iter().enumerate() {
            for c in 0..3 {
                let want = (p[c] * spec.scale - spec.mean[c]) / spec.std[c];
                assert_eq!(direct[c * n + i], want, "pixel {i} channel {c}");
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn a_tensor_names_its_height_before_its_width_in_either_layout() {
        for (layout, shape) in [("nchw", [1, 3, 3, 4]), ("nhwc", [1, 3, 4, 3])] {
            let spec: InputSpec =
                serde_json::from_str(&format!(r#"{{"sizes":[4],"layout":"{layout}"}}"#)).unwrap();
            let size = Size::new(4, 3);
            let tensor = srgb_tensor(&[[0.5; 3]; 12], size, &spec, size);
            assert_eq!(tensor.shape, shape, "{layout}");
            assert_eq!(tensor.values.len(), shape.iter().product::<usize>());
        }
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
