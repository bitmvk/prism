use super::*;
use crate::export::ExportSpace;

type Picture = fn(usize, usize, usize, u16) -> u16;

fn noise(_x: usize, _y: usize, _channel: usize, random: u16) -> u16 {
    random
}

fn flat(_x: usize, _y: usize, channel: usize, _random: u16) -> u16 {
    [0x1234, 0x8080, 0xFFFF][channel]
}

fn smooth_with_detail_patches(x: usize, y: usize, channel: usize, random: u16) -> u16 {
    let ramp = (x * 97 + y * 61 + channel * 9000) as u16;
    if (x / 64 + y / 64).is_multiple_of(5) {
        ramp.wrapping_add(random / 8)
    } else {
        ramp
    }
}

fn speckled_with_zero_runs_of_every_length(x: usize, y: usize, _channel: usize, r: u16) -> u16 {
    if r.is_multiple_of(11 + (y % 40) as u16 * (x % 7) as u16) {
        r
    } else {
        0
    }
}

const PICTURES: [(&str, Picture); 4] = [
    ("noise", noise),
    ("flat", flat),
    ("smooth with detail patches", smooth_with_detail_patches),
    ("speckled", speckled_with_zero_runs_of_every_length),
];

fn painted(size: Size, picture: impl Fn(usize, usize, usize, u16) -> u16) -> Vec<u16> {
    let (width, height) = (size.w as usize, size.h as usize);
    let mut state = u64::from(size.w) << 32 | u64::from(size.h);
    (0..height)
        .flat_map(|y| (0..width * RGB_CHANNELS).map(move |i| (i, y)))
        .map(|(i, y)| {
            state = crate::util::mix(state, 1);
            picture(i / RGB_CHANNELS, y, i % RGB_CHANNELS, state as u16)
        })
        .collect()
}

fn assert_same_file(samples: Samples, size: Size, icc: Option<&[u8]>, exif: Option<&[u8]>) {
    let ours = encode(samples, size, icc, exif).expect("our encoder");
    let theirs = image_crate_png(samples, size, icc, exif).expect("the image crate");
    let first_difference = ours.iter().zip(&theirs).position(|(a, b)| a != b);
    assert!(
        ours == theirs,
        "{size:?}, {} bytes a sample: {} bytes against {}, first difference at {first_difference:?}",
        samples.bytes_per_sample(),
        ours.len(),
        theirs.len()
    );
}

fn assert_same_files_at_both_depths(sixteen: &[u16], size: Size) {
    let eight: Vec<u8> = sixteen.iter().map(|&v| (v >> 8) as u8).collect();
    assert_same_file(Samples::Eight(&eight), size, None, None);
    assert_same_file(Samples::Sixteen(sixteen), size, None, None);
}

#[test]
fn tiny_and_odd_sizes_give_the_image_crate_bytes() {
    const SIDES: [u32; 9] = [1, 2, 3, 7, 8, 9, 31, 33, 97];
    for w in SIDES {
        for h in SIDES {
            let size = Size::new(w, h);
            for (_, picture) in PICTURES {
                assert_same_files_at_both_depths(&painted(size, picture), size);
            }
        }
    }
}

#[test]
fn images_compressed_in_several_bands_give_the_image_crate_bytes() {
    std::thread::scope(|threads| {
        for size in [
            Size::new(1021, 763),
            Size::new(1600, 1067),
            Size::new(3, 200_001),
            Size::new(400_001, 7),
        ] {
            for (_, picture) in PICTURES {
                threads
                    .spawn(move || assert_same_files_at_both_depths(&painted(size, picture), size));
            }
        }
    });
}

#[test]
fn images_either_side_of_the_stored_fallback_give_the_image_crate_bytes() {
    let size = Size::new(601, 401);
    let mut fallbacks = Vec::new();
    for noisy_in_a_hundred in (0..=100).step_by(4) {
        let sixteen = painted(size, |x, y, channel, random| {
            if usize::from(random % 101) < noisy_in_a_hundred {
                random.wrapping_mul(40503)
            } else {
                smooth_with_detail_patches(x, y, channel, 0)
            }
        });
        let eight: Vec<u8> = sixteen.iter().map(|&v| (v >> 8) as u8).collect();
        assert_same_file(Samples::Eight(&eight), size, None, None);
        let file = encode(Samples::Eight(&eight), size, None, None).expect("a png");
        fallbacks.push(file.len() > eight.len());
    }
    assert!(
        fallbacks.contains(&true) && fallbacks.contains(&false),
        "the sweep crosses the point where storing is shorter: {fallbacks:?}"
    );
}

#[test]
fn metadata_chunks_give_the_image_crate_bytes() {
    let large_icc: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let small_icc = crate::icc::write(&ExportSpace::DisplayP3.color_space());
    let exif = b"II*\0\x08\0\0\0\0\0\0\0\0\0";
    let size = Size::new(41, 23);
    let sixteen = painted(size, noise);
    let eight: Vec<u8> = sixteen.iter().map(|&v| (v >> 8) as u8).collect();
    for icc in [
        None,
        Some(&small_icc[..]),
        Some(&large_icc[..]),
        Some(&[][..]),
    ] {
        for exif in [None, Some(&exif[..]), Some(&[][..])] {
            assert_same_file(Samples::Eight(&eight), size, icc, exif);
            assert_same_file(Samples::Sixteen(&sixteen), size, icc, exif);
        }
    }
}
