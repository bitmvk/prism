//! Prism's own encode-only binding to libjxl (JPEG XL), vendored in `libjxl/` and built by
//! `build.rs`. One call, [`encode`]: an 8- or 16-bit RGB(A) image, lossy or lossless, tagged
//! with an enum colour encoding or an ICC profile, optionally with an Exif box.
//!
//! The libjxl calls live in a small C shim (`shim/shim.c`) so the compiler checks them against
//! libjxl's own headers; this file only mirrors the shim's flat parameter struct.

#![allow(unsafe_code)]

use std::ffi::{c_char, c_int, c_void};

/// Pixel samples, interleaved RGB or RGBA (see [`Image::alpha`]).
#[derive(Clone, Copy, Debug)]
pub enum Samples<'a> {
    U8(&'a [u8]),
    /// Native-endian 16-bit samples.
    U16(&'a [u16]),
}

/// An image to encode.
#[derive(Clone, Copy, Debug)]
pub struct Image<'a> {
    pub width: u32,
    pub height: u32,
    /// RGBA when true, else RGB.
    pub alpha: bool,
    pub samples: Samples<'a>,
}

/// Colour primaries of an enum colour encoding (D65 white).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primaries {
    Srgb,
    DisplayP3,
    Rec2020,
}

/// Transfer function of an enum colour encoding.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transfer {
    Srgb,
    /// ITU-R BT.709 / BT.2020 (they share the curve).
    Bt709,
    Linear,
    /// A pure power curve: linear = encoded^decode_exponent.
    Gamma { decode_exponent: f64 },
}

/// How the file describes its colours.
#[derive(Clone, Copy, Debug)]
pub enum Colour<'a> {
    Enum(Primaries, Transfer),
    Icc(&'a [u8]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Quality {
    Lossless,
    /// 0..100, mapped as libjxl's `JxlEncoderDistanceFromQuality` (90 ≈ distance 1).
    Lossy(f32),
}

#[derive(Clone, Copy, Debug)]
pub struct Options<'a> {
    pub quality: Quality,
    /// libjxl effort, 1 (fastest) to 10.
    pub effort: u8,
    pub colour: Colour<'a>,
    /// An EXIF TIFF block (no `Exif\0\0` header) for the file's Exif box.
    pub exif: Option<&'a [u8]>,
}

/// Mirrors `PrismJxlParams` in `shim/shim.c`.
#[repr(C)]
struct Params {
    width: u32,
    height: u32,
    channels: u32,
    bits: u32,
    lossless: i32,
    quality: f32,
    effort: i32,
    primaries: i32,
    transfer: i32,
    gamma: f64,
    icc: *const u8,
    icc_len: usize,
    exif: *const u8,
    exif_len: usize,
}

unsafe extern "C" {
    fn prism_jxl_encode(
        p: *const Params,
        pixels: *const c_void,
        pixels_len: usize,
        out: *mut *mut u8,
        out_len: *mut usize,
        err: *mut c_char,
        err_len: usize,
    ) -> c_int;
    fn prism_jxl_free(out: *mut u8);
}

/// Encodes `img` as a JPEG XL file.
pub fn encode(img: &Image, opts: &Options) -> Result<Vec<u8>, String> {
    let channels = if img.alpha { 4 } else { 3 };
    let (bits, ptr, len, count) = match img.samples {
        Samples::U8(s) => (8, s.as_ptr() as *const c_void, s.len(), s.len()),
        Samples::U16(s) => (16, s.as_ptr() as *const c_void, size_of_val(s), s.len()),
    };
    let expected = img.width as usize * img.height as usize * channels as usize;
    if count != expected || expected == 0 {
        return Err(format!(
            "{count} samples for a {}×{} image",
            img.width, img.height
        ));
    }
    // JXL enum values (color_encoding.h).
    let (primaries, transfer, gamma, icc) = match opts.colour {
        Colour::Enum(p, t) => {
            let p = match p {
                Primaries::Srgb => 1,
                Primaries::Rec2020 => 9,
                Primaries::DisplayP3 => 11,
            };
            let (t, g) = match t {
                Transfer::Bt709 => (1, 0.0),
                Transfer::Linear => (8, 0.0),
                Transfer::Srgb => (13, 0.0),
                // libjxl's gamma is the encoding exponent.
                Transfer::Gamma { decode_exponent } => (65535, 1.0 / decode_exponent),
            };
            (p, t, g, &[][..])
        }
        Colour::Icc(icc) => (0, 0, 0.0, icc),
    };
    // The Exif box starts with the TIFF header's offset after these 4 bytes: 0.
    let exif_box = opts.exif.map(|t| [&[0u8; 4][..], t].concat());
    let p = Params {
        width: img.width,
        height: img.height,
        channels,
        bits,
        lossless: matches!(opts.quality, Quality::Lossless) as i32,
        quality: match opts.quality {
            Quality::Lossy(q) => q.clamp(0.0, 100.0),
            Quality::Lossless => 100.0,
        },
        effort: opts.effort.clamp(1, 10) as i32,
        primaries,
        transfer,
        gamma,
        icc: icc.as_ptr(),
        icc_len: icc.len(),
        exif: exif_box.as_ref().map_or(std::ptr::null(), |b| b.as_ptr()),
        exif_len: exif_box.as_ref().map_or(0, |b| b.len()),
    };
    let mut out: *mut u8 = std::ptr::null_mut();
    let mut out_len = 0usize;
    let mut err = [0 as c_char; 256];
    // SAFETY: `p`'s pointers and `ptr` stay valid for the call (borrowed above); the shim
    // writes at most `err.len()` bytes to `err` and hands back a malloc'ed buffer on success.
    let ok = unsafe {
        prism_jxl_encode(
            &p,
            ptr,
            len,
            &mut out,
            &mut out_len,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    if ok == 0 || out.is_null() {
        // SAFETY: snprintf always NUL-terminates within the buffer.
        let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
        return Err(format!("JPEG XL: {}", msg.to_string_lossy()));
    }
    // SAFETY: the shim returned `out_len` initialized bytes at `out`, freed right after the copy.
    let bytes = unsafe { std::slice::from_raw_parts(out, out_len) }.to_vec();
    unsafe { prism_jxl_free(out) };
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32) -> Vec<u16> {
        (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| [x * 1000, y * 1000, 30000].map(|v| v as u16)))
            .collect()
    }

    #[test]
    fn encodes_lossless_16_bit_with_exif_and_lossy_8_bit() {
        let px = gradient(16, 8);
        let img = Image {
            width: 16,
            height: 8,
            alpha: false,
            samples: Samples::U16(&px),
        };
        let exif = b"II*\0\x08\0\0\0\0\0\0\0\0\0";
        let jxl = encode(
            &img,
            &Options {
                quality: Quality::Lossless,
                effort: 3,
                colour: Colour::Enum(Primaries::Rec2020, Transfer::Bt709),
                exif: Some(exif),
            },
        )
        .unwrap();
        // A container (for the Exif box) holding the codestream and the box.
        assert_eq!(&jxl[4..8], b"JXL ");
        let at = jxl.windows(4).position(|w| w == b"Exif").expect("an Exif box");
        assert_eq!(&jxl[at + 8..at + 8 + exif.len()], exif);

        let px8: Vec<u8> = px.iter().map(|v| (v >> 8) as u8).collect();
        let lossy = encode(
            &Image {
                samples: Samples::U8(&px8),
                ..img
            },
            &Options {
                quality: Quality::Lossy(80.0),
                effort: 3,
                colour: Colour::Enum(Primaries::Srgb, Transfer::Srgb),
                exif: None,
            },
        )
        .unwrap();
        // A bare codestream.
        assert_eq!(&lossy[..2], &[0xFF, 0x0A]);
    }

    #[test]
    fn a_wrong_sample_count_is_an_error() {
        let img = Image {
            width: 4,
            height: 4,
            alpha: true,
            samples: Samples::U8(&[0; 3]),
        };
        let opts = Options {
            quality: Quality::Lossless,
            effort: 1,
            colour: Colour::Enum(Primaries::Srgb, Transfer::Srgb),
            exif: None,
        };
        assert!(encode(&img, &opts).is_err());
    }
}
