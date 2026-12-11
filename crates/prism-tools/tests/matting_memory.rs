use prism_core::geom::Size;
use prism_tools::matting::{self, MaskRows, Tile};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct PeakCounting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for PeakCounting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: PeakCounting = PeakCounting;

const PHOTO: Size = Size::new(3000, 2000);
const COARSE: Size = Size::new(1024, 683);
const TILE: u32 = 512;
const BANDED_PEAK_BYTES_PER_PHOTO_PIXEL_MAX: f64 = 11.0;

struct Upsampled {
    coarse: Vec<f32>,
}

impl Upsampled {
    fn portrait() -> Self {
        let (cx, cy) = (COARSE.w as f32 * 0.5, COARSE.h as f32 * 0.55);
        let coarse = (0..COARSE.h)
            .flat_map(|y| (0..COARSE.w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let (dx, dy) = ((x as f32 - cx) / 170.0, (y as f32 - cy) / 260.0);
                ((1.0 - (dx * dx + dy * dy).sqrt()) * 40.0 + 0.5).clamp(0.0, 1.0)
            })
            .collect();
        Self { coarse }
    }

    fn at(&self, x: f32, y: f32) -> f32 {
        let (w, h) = (COARSE.w as i64, COARSE.h as i64);
        let (x, y) = (x - 0.5, y - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |i: i64, j: i64| self.coarse[(j.clamp(0, h - 1) * w + i.clamp(0, w - 1)) as usize];
        let (i, j) = (x0 as i64, y0 as i64);
        let top = at(i, j) + (at(i + 1, j) - at(i, j)) * fx;
        let bottom = at(i, j + 1) + (at(i + 1, j + 1) - at(i, j + 1)) * fx;
        top + (bottom - top) * fy
    }
}

impl MaskRows for Upsampled {
    fn size(&self) -> Size {
        PHOTO
    }

    fn span(&self, x: u32, y: u32, out: &mut [f32]) {
        let (fx, fy) = (COARSE.w as f32 / PHOTO.w as f32, COARSE.h as f32 / PHOTO.h as f32);
        for (i, o) in out.iter_mut().enumerate() {
            *o = self.at(((x + i as u32) as f32 + 0.5) * fx, (y as f32 + 0.5) * fy);
        }
    }
}

fn model_stand_in(t: Tile<'_>) -> Result<Vec<f32>, String> {
    let n = (t.size * t.size) as usize;
    Ok((0..n).map(|k| t.dist[k] / (t.dist[k] + t.dist[n + k] + 1.0)).collect())
}

fn peak_and_time_of<T>(f: impl FnOnce() -> T) -> (usize, Duration, T) {
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let start = Instant::now();
    let out = f();
    let took = start.elapsed();
    (PEAK.load(Ordering::Relaxed) - before, took, out)
}

fn full_frame(mask: &Upsampled) -> Vec<f32> {
    let n = PHOTO.w as usize * PHOTO.h as usize;
    let mut up = vec![0.0f32; n];
    for y in 0..PHOTO.h {
        let row = y as usize * PHOTO.w as usize;
        mask.span(0, y, &mut up[row..row + PHOTO.w as usize]);
    }
    let tri = matting::trimap(&up, PHOTO, matting::band_radius(PHOTO));
    let dist = matting::distances(&tri, PHOTO);
    matting::matte_with(&tri, &dist, &up, PHOTO, TILE, &mut model_stand_in).unwrap()
}

#[test]
fn the_banded_matte_peaks_below_its_bytes_per_photo_pixel_and_matches_the_full_frame_one() {
    let mask = Upsampled::portrait();
    let pixels = (PHOTO.w * PHOTO.h) as f64;
    let (whole_peak, whole_time, whole) = peak_and_time_of(|| full_frame(&mask));
    let (banded_peak, banded_time, banded) = peak_and_time_of(|| matting::matte(&mask, TILE, model_stand_in).unwrap());
    println!(
        "full frame: peak {:.1} MB ({:.1} B/px), {whole_time:?}; banded: peak {:.1} MB ({:.1} B/px), {banded_time:?}",
        whole_peak as f64 / 1e6,
        whole_peak as f64 / pixels,
        banded_peak as f64 / 1e6,
        banded_peak as f64 / pixels
    );
    assert!(banded == whole, "the banded matte equals the full-frame one");
    assert!(2 * banded_peak <= whole_peak, "the banded matte needs at most half the full-frame peak");
    assert!(
        banded_peak as f64 / pixels <= BANDED_PEAK_BYTES_PER_PHOTO_PIXEL_MAX,
        "banded peak {banded_peak} B is over {BANDED_PEAK_BYTES_PER_PHOTO_PIXEL_MAX} B per photo pixel"
    );
}
