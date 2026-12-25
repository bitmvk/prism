use super::*;

const QUALITIES: [u8; 8] = [0, 1, 10, 49, 50, 75, 92, 100];

fn seeded_bytes(seed: u64) -> impl FnMut() -> u8 {
    let mut state = seed;
    move || {
        state = crate::util::mix(state, 1);
        state as u8
    }
}

fn noise(size: Size) -> Vec<u8> {
    let mut next = seeded_bytes(u64::from(size.w) << 32 | u64::from(size.h));
    (0..size.w * size.h * 3).map(|_| next()).collect()
}

fn saturated_blocks(size: Size) -> Vec<u8> {
    let mut next = seeded_bytes(u64::from(size.h) << 32 | u64::from(size.w));
    (0..size.h)
        .flat_map(|y| (0..size.w).flat_map(move |x| [x, y, x + y]))
        .map(|v| {
            let extreme = if (v / 3) % 2 == 0 { 0 } else { 255 };
            if next() < 8 { next() } else { extreme }
        })
        .collect()
}

fn smooth_with_detail_patches(size: Size) -> Vec<u8> {
    let mut next = seeded_bytes(7);
    (0..size.h)
        .flat_map(|y| (0..size.w).flat_map(move |x| [(x, y, 0), (x, y, 1), (x, y, 2)]))
        .map(|(x, y, channel)| {
            let ramp = (x / 5 + y / 7 + channel * 40) as u8;
            if (x / 64 + y / 64) % 5 == 0 {
                ramp.wrapping_add(next() / 8)
            } else {
                ramp
            }
        })
        .collect()
}

fn assert_same_file(rgb: &[u8], size: Size, quality: u8, icc: Option<&[u8]>, exif: Option<&[u8]>) {
    let ours = encode(rgb, size, quality, icc, exif).expect("our encoder");
    let theirs = image_crate_jpeg(rgb, size, quality, icc, exif).expect("the image crate");
    let first_difference = ours.iter().zip(&theirs).position(|(a, b)| a != b);
    assert!(
        ours == theirs,
        "{size:?} at quality {quality}: {} bytes against {}, first difference at {first_difference:?}",
        ours.len(),
        theirs.len()
    );
}

#[test]
fn tiny_and_odd_sizes_give_the_image_crate_bytes() {
    const SIDES: [u32; 9] = [1, 2, 7, 8, 9, 15, 16, 17, 33];
    for w in SIDES {
        for h in SIDES {
            let size = Size::new(w, h);
            for quality in QUALITIES {
                assert_same_file(&noise(size), size, quality, None, None);
                assert_same_file(&saturated_blocks(size), size, quality, None, None);
            }
        }
    }
}

#[test]
fn images_coded_on_several_threads_give_the_image_crate_bytes() {
    type Picture = fn(Size) -> Vec<u8>;
    const PICTURES: [Picture; 3] = [noise, saturated_blocks, smooth_with_detail_patches];
    std::thread::scope(|threads| {
        for size in [
            Size::new(1021, 763),
            Size::new(1600, 1067),
            Size::new(9, 30_001),
            Size::new(30_001, 9),
        ] {
            for picture in PICTURES {
                threads.spawn(move || {
                    let rgb = picture(size);
                    for quality in QUALITIES {
                        assert_same_file(&rgb, size, quality, None, None);
                    }
                });
            }
        }
    });
}

#[test]
fn metadata_segments_give_the_image_crate_bytes() {
    let icc_over_two_segments: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let small_icc = crate::icc::write(&crate::export::ExportSpace::DisplayP3.color_space());
    let exif = b"II*\0\x08\0\0\0\0\0\0\0\0\0";
    let size = Size::new(41, 23);
    let rgb = noise(size);
    for icc in [None, Some(&small_icc[..]), Some(&icc_over_two_segments[..])] {
        for exif in [None, Some(&exif[..]), Some(&[][..])] {
            assert_same_file(&rgb, size, 92, icc, exif);
        }
    }
}

#[test]
fn quantising_rounds_every_coefficient_to_the_nearest_step_and_halves_away_from_zero() {
    const LARGEST_COEFFICIENT: i32 = 8 * BLOCK_LEN as i32 * 255;
    for step in 1..=u8::MAX {
        for coefficient in -LARGEST_COEFFICIENT..=LARGEST_COEFFICIENT {
            let nearest = ((coefficient / 8) as f32 / f32::from(step)).round() as i32;
            assert_eq!(
                quantise(coefficient, step),
                nearest,
                "{coefficient} by {step}"
            );
        }
    }
}

#[test]
fn a_side_past_the_jpeg_limit_is_refused_as_the_image_crate_refuses_it() {
    let size = Size::new(u32::from(u16::MAX) + 1, 1);
    let rgb = noise(size);
    let ours = encode(&rgb, size, 90, None, None).expect_err("too wide for a jpeg");
    let theirs = image_crate_jpeg(&rgb, size, 90, None, None).expect_err("too wide for a jpeg");
    assert_eq!(ours.to_string(), theirs.to_string());
}
