#![allow(unsafe_code)]

use std::ffi::{c_char, c_int, c_void};

#[derive(Clone, Copy, Debug)]
pub enum Samples<'a> {
    U8(&'a [u8]),
    U16NativeEndian(&'a [u16]),
}

#[derive(Clone, Copy, Debug)]
pub struct Image<'a> {
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
    pub samples: Samples<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primaries {
    Srgb,
    DisplayP3,
    Rec2020,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transfer {
    Srgb,
    Bt709,
    Linear,
    Gamma { decode_exponent: f64 },
    Pq { brightest_nits: f32 },
    Hlg { brightest_nits: f32 },
}

#[derive(Clone, Copy, Debug)]
pub enum Colour<'a> {
    Enum(Primaries, Transfer),
    Icc(&'a [u8]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Quality {
    Lossless,
    Lossy(f32),
}

#[derive(Clone, Copy, Debug)]
pub struct Options<'a> {
    pub quality: Quality,
    pub effort: u8,
    pub colour: Colour<'a>,
    pub exif_tiff: Option<&'a [u8]>,
}

#[repr(C)]
struct PrismJxlParams {
    width: u32,
    height: u32,
    channels: u32,
    bits: u32,
    lossless: i32,
    quality: f32,
    effort: i32,
    primaries: i32,
    transfer: i32,
    encoding_gamma: f64,
    brightest_nits_or_0_for_sdr: f32,
    icc: *const u8,
    icc_len: usize,
    exif_box: *const u8,
    exif_box_len: usize,
}

unsafe extern "C" {
    fn prism_jxl_runner_create() -> *mut c_void;
    fn prism_jxl_encode(
        p: *const PrismJxlParams,
        runner: *mut c_void,
        pixels: *const c_void,
        pixels_len: usize,
        out: *mut *mut u8,
        out_len: *mut usize,
        err: *mut c_char,
        err_len: usize,
    ) -> c_int;
    fn prism_jxl_free(out: *mut u8);
}

struct ParallelRunner(std::ptr::NonNull<c_void>);

unsafe impl Send for ParallelRunner {}

static IDLE_PARALLEL_RUNNERS: std::sync::Mutex<Vec<ParallelRunner>> =
    std::sync::Mutex::new(Vec::new());

struct BorrowedRunner(Option<ParallelRunner>);

impl BorrowedRunner {
    fn take() -> Result<Self, String> {
        let idle = IDLE_PARALLEL_RUNNERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop();
        let runner = match idle {
            Some(runner) => runner,
            None => std::ptr::NonNull::new(unsafe { prism_jxl_runner_create() })
                .map(ParallelRunner)
                .ok_or_else(|| "JPEG XL: out of memory for the thread pool".to_string())?,
        };
        Ok(Self(Some(runner)))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
            .as_ref()
            .expect("a borrowed runner is held until it is dropped")
            .0
            .as_ptr()
    }
}

impl Drop for BorrowedRunner {
    fn drop(&mut self) {
        if let Some(runner) = self.0.take() {
            IDLE_PARALLEL_RUNNERS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(runner);
        }
    }
}

pub fn encode(img: &Image, opts: &Options) -> Result<Vec<u8>, String> {
    let channels = if img.has_alpha { 4 } else { 3 };
    let (bits, ptr, len, count) = match img.samples {
        Samples::U8(s) => (8, s.as_ptr() as *const c_void, s.len(), s.len()),
        Samples::U16NativeEndian(s) => (16, s.as_ptr() as *const c_void, size_of_val(s), s.len()),
    };
    let expected = img.width as usize * img.height as usize * channels as usize;
    if count != expected || expected == 0 {
        return Err(format!(
            "{count} samples for a {}×{} image",
            img.width, img.height
        ));
    }
    const SDR: f32 = 0.0;
    let (primaries, transfer, gamma, brightest_nits, icc) = match opts.colour {
        Colour::Enum(p, t) => {
            let p = match p {
                Primaries::Srgb => jxl_enum::PRIMARIES_SRGB,
                Primaries::Rec2020 => jxl_enum::PRIMARIES_2100,
                Primaries::DisplayP3 => jxl_enum::PRIMARIES_P3,
            };
            let (t, g, nits) = match t {
                Transfer::Bt709 => (jxl_enum::TRANSFER_709, 0.0, SDR),
                Transfer::Linear => (jxl_enum::TRANSFER_LINEAR, 0.0, SDR),
                Transfer::Srgb => (jxl_enum::TRANSFER_SRGB, 0.0, SDR),
                Transfer::Gamma { decode_exponent } => {
                    (jxl_enum::TRANSFER_GAMMA, 1.0 / decode_exponent, SDR)
                }
                Transfer::Pq { brightest_nits } => (jxl_enum::TRANSFER_PQ, 0.0, brightest_nits),
                Transfer::Hlg { brightest_nits } => (jxl_enum::TRANSFER_HLG, 0.0, brightest_nits),
            };
            (p, t, g, nits, &[][..])
        }
        Colour::Icc(icc) => (0, 0, 0.0, SDR, icc),
    };
    let exif_box = opts.exif_tiff.map(exif_box_contents);
    let p = PrismJxlParams {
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
        encoding_gamma: gamma,
        brightest_nits_or_0_for_sdr: brightest_nits,
        icc: icc.as_ptr(),
        icc_len: icc.len(),
        exif_box: exif_box.as_ref().map_or(std::ptr::null(), |b| b.as_ptr()),
        exif_box_len: exif_box.as_ref().map_or(0, |b| b.len()),
    };
    let mut out: *mut u8 = std::ptr::null_mut();
    let mut out_len = 0usize;
    let mut err = [0 as c_char; ERROR_MESSAGE_CAPACITY];
    let runner = BorrowedRunner::take()?;
    let ok = unsafe {
        prism_jxl_encode(
            &p,
            runner.as_ptr(),
            ptr,
            len,
            &mut out,
            &mut out_len,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    drop(runner);
    if ok == 0 || out.is_null() {
        let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
        return Err(format!("JPEG XL: {}", msg.to_string_lossy()));
    }
    let bytes = unsafe { std::slice::from_raw_parts(out, out_len) }.to_vec();
    unsafe { prism_jxl_free(out) };
    Ok(bytes)
}

const ERROR_MESSAGE_CAPACITY: usize = 256;

mod jxl_enum {
    pub const PRIMARIES_SRGB: i32 = 1;
    pub const PRIMARIES_2100: i32 = 9;
    pub const PRIMARIES_P3: i32 = 11;
    pub const TRANSFER_709: i32 = 1;
    pub const TRANSFER_LINEAR: i32 = 8;
    pub const TRANSFER_SRGB: i32 = 13;
    pub const TRANSFER_PQ: i32 = 16;
    pub const TRANSFER_HLG: i32 = 18;
    pub const TRANSFER_GAMMA: i32 = 65535;
}

const EXIF_TIFF_HEADER_OFFSET: [u8; 4] = 0u32.to_be_bytes();

fn exif_box_contents(tiff: &[u8]) -> Vec<u8> {
    [&EXIF_TIFF_HEADER_OFFSET[..], tiff].concat()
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
            has_alpha: false,
            samples: Samples::U16NativeEndian(&px),
        };
        let exif = b"II*\0\x08\0\0\0\0\0\0\0\0\0";
        let jxl = encode(
            &img,
            &Options {
                quality: Quality::Lossless,
                effort: 3,
                colour: Colour::Enum(Primaries::Rec2020, Transfer::Bt709),
                exif_tiff: Some(exif),
            },
        )
        .unwrap();
        assert_eq!(
            &jxl[4..8],
            b"JXL ",
            "an Exif box needs the container format around the codestream"
        );
        let at = jxl
            .windows(4)
            .position(|w| w == b"Exif")
            .expect("an Exif box");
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
                exif_tiff: None,
            },
        )
        .unwrap();
        assert_eq!(
            &lossy[..2],
            &[0xFF, 0x0A],
            "without Exif the file is a bare codestream"
        );
    }

    #[test]
    fn encodes_running_at_once_each_borrow_their_own_thread_pool() {
        let px = gradient(16, 8);
        let img = Image {
            width: 16,
            height: 8,
            has_alpha: false,
            samples: Samples::U16NativeEndian(&px),
        };
        let opts = Options {
            quality: Quality::Lossless,
            effort: 1,
            colour: Colour::Enum(Primaries::Srgb, Transfer::Srgb),
            exif_tiff: None,
        };
        let alone = encode(&img, &opts).unwrap();
        let together: Vec<Vec<u8>> = std::thread::scope(|s| {
            let encodes: Vec<_> = (0..4).map(|_| s.spawn(|| encode(&img, &opts))).collect();
            encodes
                .into_iter()
                .map(|e| e.join().unwrap().unwrap())
                .collect()
        });
        assert!(together.iter().all(|jxl| *jxl == alone));
    }

    #[test]
    fn a_wrong_sample_count_is_an_error() {
        let img = Image {
            width: 4,
            height: 4,
            has_alpha: true,
            samples: Samples::U8(&[0; 3]),
        };
        let opts = Options {
            quality: Quality::Lossless,
            effort: 1,
            colour: Colour::Enum(Primaries::Srgb, Transfer::Srgb),
            exif_tiff: None,
        };
        assert!(encode(&img, &opts).is_err());
    }
}
