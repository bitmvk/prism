use crate::color::{Primaries, WorkingSpace};
use crate::edit::{EditRecord, SourceId};
use crate::geom::Size;
use crate::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use crate::noise::NoiseModel;
use crate::util::{hash_bytes, mix};
use crate::{Engine, GpuContext, Source};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) mod dng;

pub use dng::synthetic_dng;

pub fn gpu() -> GpuContext {
    static GPU: OnceLock<GpuContext> = OnceLock::new();
    GPU.get_or_init(|| {
        GpuContext::headless()
            .expect("tests need a GPU adapter (lavapipe is fine)")
            .shared_by_every_test_of_the_process()
    })
    .clone()
}

pub fn gpu_whose_driver_never_swaps_a_running_shader() -> GpuContext {
    static GPU: OnceLock<GpuContext> = OnceLock::new();
    GPU.get_or_init(|| {
        GpuContext::headless_on_the_cpu()
            .map_or_else(gpu, GpuContext::shared_by_every_test_of_the_process)
    })
    .clone()
}

#[derive(Clone, Debug)]
#[must_use = "the photo's source closes when it drops"]
pub struct Photo {
    pub handle: Source,
    pub rec: EditRecord,
}

impl std::ops::Deref for Photo {
    type Target = EditRecord;
    fn deref(&self) -> &EditRecord {
        &self.rec
    }
}

impl std::ops::DerefMut for Photo {
    fn deref_mut(&mut self) -> &mut EditRecord {
        &mut self.rec
    }
}

pub fn add_photo(eng: &Engine, img: SourceImage) -> Photo {
    let (handle, rec) = eng.add_source(img).expect("a test source opens");
    Photo { handle, rec }
}

fn row_major<T>(size: Size, px: impl Fn(u32, u32) -> T) -> Vec<T> {
    (0..size.h)
        .flat_map(|y| (0..size.w).map(move |x| (x, y)))
        .map(|(x, y)| px(x, y))
        .collect()
}

fn content_hash_of(name: &str, texels: &[u8]) -> u64 {
    mix(hash_bytes(name.as_bytes()), hash_bytes(texels))
}

pub fn rgb_source(name: &str, size: Size, px: impl Fn(u32, u32) -> [f32; 3]) -> SourceImage {
    let texels = row_major(size, |x, y| {
        let [r, g, b] = px(x, y);
        [r, g, b, 1.0]
    });
    rgba_texels_source(name, size, texels)
}

pub fn rgba_texels_source(name: &str, size: Size, texels: Vec<[f32; 4]>) -> SourceImage {
    assert_eq!(
        texels.len(),
        size.w as usize * size.h as usize,
        "one texel per pixel of {size:?}, row by row"
    );
    let hash = content_hash_of(name, bytemuck::cast_slice(&texels));
    SourceImage::new(
        SourceId(name.into()),
        hash,
        size,
        Primaries::REC709,
        SourcePixels::Rgb(texels),
    )
}

pub fn in_the_working_space(mut img: SourceImage) -> SourceImage {
    img.primaries = WorkingSpace::default().primaries;
    img
}

pub fn flat_source(name: &str, size: Size, rgb: [f32; 3]) -> SourceImage {
    rgb_source(name, size, |_, _| rgb)
}

pub fn mosaic_source(
    name: &str,
    size: Size,
    cfa: Cfa,
    sensor: impl Fn(u32, u32) -> f32,
) -> SourceImage {
    mosaic_texels_source(name, size, cfa, row_major(size, sensor))
}

pub fn mosaic_texels_source(name: &str, size: Size, cfa: Cfa, data: Vec<f32>) -> SourceImage {
    assert_eq!(
        data.len(),
        size.w as usize * size.h as usize,
        "one sample per pixel of {size:?}, row by row"
    );
    let hash = content_hash_of(name, bytemuck::cast_slice(&data));
    let mosaic = Mosaic {
        cfa,
        data,
        wb: [1.0; 3],
        cam_to_xyz: Primaries::REC709.to_xyz(),
        noise: NoiseModel::of_a_typical_sensor_at_base_iso(),
    };
    SourceImage::new(
        SourceId(name.into()),
        hash,
        size,
        Primaries::REC709,
        SourcePixels::Mosaic(mosaic),
    )
}

pub fn with_camera_white_balance(mut img: SourceImage, wb: [f32; 3]) -> SourceImage {
    let SourcePixels::Mosaic(mosaic) = &mut img.pixels else {
        panic!("only a mosaic carries the camera's white balance");
    };
    mosaic.wb = wb;
    img
}

pub fn with_sensor_noise(mut img: SourceImage, noise: NoiseModel) -> SourceImage {
    let SourcePixels::Mosaic(mosaic) = &mut img.pixels else {
        panic!("only a mosaic carries the noise of its sensor");
    };
    mosaic.noise = noise;
    img
}

pub fn mosaic_of_rgb(
    name: &str,
    size: Size,
    cfa: Cfa,
    scene: impl Fn(u32, u32) -> [f32; 3],
) -> SourceImage {
    let colors = cfa.clone();
    mosaic_source(name, size, cfa, move |x, y| {
        scene(x, y)[colors.color_at(x, y) as usize]
    })
}

pub struct Gaussian {
    state: u64,
}

impl Gaussian {
    pub fn seeded(seed: u64) -> Self {
        Self { state: seed }
    }

    fn uniform(&mut self) -> f64 {
        self.state = self.state.wrapping_add(1);
        let bits = crate::util::mix(self.state, 0) >> 11;
        (bits as f64 + 0.5) / (1u64 << 53) as f64
    }

    pub fn draw(&mut self) -> f32 {
        let radius = (-2.0 * self.uniform().ln()).sqrt();
        (radius * (std::f64::consts::TAU * self.uniform()).cos()) as f32
    }
}

pub fn temp_dir(test: &str) -> PathBuf {
    static DIRS_MADE: AtomicUsize = AtomicUsize::new(0);
    let nth = DIRS_MADE.fetch_add(1, Ordering::Relaxed);
    let process = std::process::id();
    let dir = std::env::temp_dir().join(format!("prism-test-{process}-{nth}-{test}"));
    match std::fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            panic!("can't empty {}: {e}", dir.display())
        }
        _ => {}
    }
    std::fs::create_dir_all(&dir).expect("the temp dir is writable");
    dir
}

pub const RAW_SAMPLES_DIR: &str = "PRISM_RAW_SAMPLES";

pub fn raw_samples() -> Vec<PathBuf> {
    let dir = std::env::var_os(RAW_SAMPLES_DIR)
        .unwrap_or_else(|| panic!("set {RAW_SAMPLES_DIR} to a folder of raw photos"));
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.expect("the folder lists its files").path())
        .filter(|path| path.is_file())
        .collect();
    assert!(!files.is_empty(), "no files in {}", dir.display());
    files.sort();
    files
}
