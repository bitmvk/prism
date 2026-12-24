use super::super::{DevData, DevKind, ReadRaw, read};
use super::*;
use crate::color::Primaries;
use crate::geom::Mat3;
use crate::oklab::OklabLms;
use rawler::RawImageData;
use std::path::PathBuf;

const RAW_SAMPLES_DIR: &str = "PRISM_RAW_SAMPLES";

fn raw_samples() -> Vec<PathBuf> {
    let Ok(dir) = std::env::var(RAW_SAMPLES_DIR) else {
        eprintln!("{RAW_SAMPLES_DIR} not set; skipping");
        return Vec::new();
    };
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files
}

fn opened(path: &PathBuf) -> Option<ReadRaw> {
    const NO_CAP: u32 = 0;
    let bytes = Arc::new(std::fs::read(path).unwrap());
    read(bytes, NO_CAP).ok().flatten()
}

#[test]
fn report_the_limits_of_real_raws() {
    for path in raw_samples() {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let Some(raw) = opened(&path) else {
            eprintln!("{name:<44} unreadable");
            continue;
        };
        let limits = raw
            .dev
            .highlights_of(DevData::from(&raw.data))
            .map(|h| h.clipped_from);
        eprintln!("{name:<44} white {:>6} {limits:.3?}", raw.dev.whitelevel[1]);
    }
}

struct Overexposed {
    frame: SensorFrame,
    truth: Vec<f32>,
    unusable: Vec<bool>,
    to_rec2020: Mat3,
}

const CELL: [[usize; 2]; 2] = [[2, 2], [3, 3]];

impl Overexposed {
    fn cell(&self) -> [usize; 2] {
        CELL[usize::from(self.frame.layout.period() > 2)]
    }

    fn of(raw: &ReadRaw) -> Option<Self> {
        const NEAR_THE_LIMIT: f32 = 0.95;
        const LARGEST_CLIPPED_SHARE: f64 = 0.002;
        let (dev, RawImageData::Integer(data)) = (&raw.dev, &raw.data) else {
            return None;
        };
        if dev.kind != DevKind::Cfa {
            return None;
        }
        let mut frame = dev.sensor_frame::<u16>()?;
        frame.shading = [None, None, None];
        frame.converter_ceiling = Some(1.0);
        let limit = dev
            .highlights_of(DevData::from(&raw.data))
            .map_or([1.0; COLOURS], |h| h.clipped_from.map(|v| v.min(1.4)));
        let levels = dev.level_table();
        let (w, h) = (frame.size.w as usize, frame.size.h as usize);
        let mut truth = vec![0.0; w * h];
        fill_rows_in_parallel(&mut truth, w, |y, row| {
            dev.sensor_row(data, &levels, 0, y, row)
        });
        let unusable: Vec<bool> = truth
            .iter()
            .enumerate()
            .map(|(i, v)| *v >= limit[frame.layout.colour(i % w, i / w, 0)] * NEAR_THE_LIMIT)
            .collect();
        let clipped = unusable.iter().filter(|u| **u).count();
        (clipped as f64 <= LARGEST_CLIPPED_SHARE * truth.len() as f64).then(|| Self {
            frame,
            truth,
            unusable,
            to_rec2020: dev.cam_to_rec2020(),
        })
    }

    fn clipped_by(&self, stops: i32) -> Vec<f32> {
        let gain = 2f32.powi(stops);
        self.truth.iter().map(|v| (v * gain).min(1.0)).collect()
    }

    fn cell_light(&self, mosaic: &[f32], cx: usize, cy: usize, gain: f32) -> [f32; COLOURS] {
        let ([cw, ch], w) = (self.cell(), self.frame.size.w as usize);
        let (mut sums, mut counts) = ([0.0; COLOURS], [0.0; COLOURS]);
        for y in cy * ch..(cy + 1) * ch {
            for x in cx * cw..(cx + 1) * cw {
                let c = self.frame.layout.colour(x, y, 0);
                sums[c] += mosaic[y * w + x] * gain * self.frame.balance[c];
                counts[c] += 1.0;
            }
        }
        std::array::from_fn(|c| sums[c] / counts[c])
    }

    fn cells(&self) -> [usize; 2] {
        let [cw, ch] = self.cell();
        [
            self.frame.size.w as usize / cw,
            self.frame.size.h as usize / ch,
        ]
    }

    fn clipped_colours_of_usable_cell(&self, seen: &[f32], cx: usize, cy: usize) -> Option<usize> {
        let ([cw, ch], w) = (self.cell(), self.frame.size.w as usize);
        let mut clipped = [false; COLOURS];
        for y in cy * ch..(cy + 1) * ch {
            for x in cx * cw..(cx + 1) * cw {
                if self.unusable[y * w + x] {
                    return None;
                }
                clipped[self.frame.layout.colour(x, y, 0)] |= seen[y * w + x] >= 1.0;
            }
        }
        Some(clipped.iter().filter(|c| **c).count())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Method {
    Clip,
    Rebuilt,
}

const METHODS: [Method; 2] = [Method::Clip, Method::Rebuilt];

impl Method {
    fn run(self, case: &Overexposed, seen: &[f32]) -> Vec<f32> {
        let w = case.frame.size.w as usize;
        match self {
            Method::Clip => {
                let lowest = case.frame.balance.iter().copied().fold(f32::MAX, f32::min);
                let whitest = |(i, v): (usize, &f32)| {
                    let balance = case.frame.balance[case.frame.layout.colour(i % w, i / w, 0)];
                    v.min(lowest / balance)
                };
                seen.iter().enumerate().map(whitest).collect()
            }
            Method::Rebuilt => {
                let read_row = |y: usize, row: &mut [f32]| row.copy_from_slice(&seen[y * w..][..w]);
                let Some(found) = Highlights::found_in(case.frame.clone(), &read_row) else {
                    return seen.to_vec();
                };
                let mut out = seen.to_vec();
                fill_rows_in_parallel(&mut out, w, |y, row| {
                    found.rebuild_mosaic_row(0, y, row, |first_x, y, levels| {
                        levels.copy_from_slice(&seen[y * w + first_x..][..levels.len()])
                    });
                });
                out
            }
        }
    }
}

#[derive(Clone, Default)]
struct Errors {
    stops: Vec<f32>,
    colour: Vec<f32>,
    texture: Vec<f32>,
}

impl Errors {
    fn add(&mut self, other: &Errors) {
        self.stops.extend(&other.stops);
        self.colour.extend(&other.colour);
        self.texture.extend(&other.texture);
    }

    fn quantile(values: &[f32], share: f32) -> f32 {
        let mut sorted = values.to_vec();
        sorted.sort_unstable_by(f32::total_cmp);
        let last = sorted.len().saturating_sub(1) as f32;
        sorted
            .get((last * share) as usize)
            .copied()
            .unwrap_or(f32::NAN)
    }

    fn summary(&self) -> String {
        let q = Self::quantile;
        let bias = q(&self.stops, 0.5);
        let sizes: Vec<f32> = self.stops.iter().map(|s| s.abs()).collect();
        format!(
            "colour {:.4} p90 {:.4} | stops {:.3} p90 {:.3} bias {bias:+.3} | texture {:.3}",
            q(&self.colour, 0.5),
            q(&self.colour, 0.9),
            q(&sizes, 0.5),
            q(&sizes, 0.9),
            q(&self.texture, 0.5),
        )
    }
}

fn scored(case: &Overexposed, seen: &[f32], out: &[f32], gain: f32) -> [Errors; COLOURS] {
    const MOST_CELLS_PER_CASE: usize = 20_000;
    let oklab = OklabLms::of(&Primaries::REC2020);
    let [across, down] = case.cells();
    let mut regimes = vec![None; across * down];
    fill_rows_in_parallel(&mut regimes, across, |y, row| {
        for (x, regime) in row.iter_mut().enumerate() {
            *regime = case.clipped_colours_of_usable_cell(seen, x, y);
        }
    });
    std::array::from_fn(|regime| {
        let wanted = |i: &usize| regimes[*i] == Some(regime + 1);
        let count = (0..regimes.len()).filter(wanted).count();
        let step = count.div_ceil(MOST_CELLS_PER_CASE).max(1);
        let mut errors = Errors::default();
        let working = |mosaic: &[f32], i: usize, gain: f32| {
            let light = case.cell_light(mosaic, i % across, i / across, gain);
            case.to_rec2020
                .apply(light.map(f64::from))
                .map(|v| v.max(1e-6))
        };
        let luminance = |rgb: [f64; 3]| 0.2627 * rgb[0] + 0.678 * rgb[1] + 0.0593 * rgb[2];
        for i in (0..regimes.len()).filter(wanted).step_by(step) {
            let (truth, got) = (working(&case.truth, i, gain), working(out, i, 1.0));
            let (truth_y, got_y) = (luminance(truth), luminance(got));
            let of_equal_light = |rgb: [f64; 3], y: f64| oklab.oklab_of(rgb.map(|v| v / y));
            let (a, b) = (of_equal_light(truth, truth_y), of_equal_light(got, got_y));
            errors.colour.push((a[1] - b[1]).hypot(a[2] - b[2]) as f32);
            errors.stops.push((got_y / truth_y).log2() as f32);
            if (i % across) + 1 < across && wanted(&(i + 1)) {
                let step_of = |here: f64, next: [f64; 3]| (luminance(next) / here).log2();
                let expected = step_of(truth_y, working(&case.truth, i + 1, gain));
                let drawn = step_of(got_y, working(out, i + 1, 1.0));
                errors.texture.push((expected - drawn).abs() as f32);
            }
        }
        errors
    })
}

#[test]
fn compare_rebuilt_highlights_with_the_light_that_was_clipped() {
    const FEWEST_CELLS: usize = 200;
    let mut totals = vec![<[Errors; COLOURS]>::default(); METHODS.len()];
    let verbose = std::env::var("PRISM_BENCHMARK_CASES").is_ok();
    let (mut photos, mut cases) = (0, 0);
    for path in raw_samples() {
        let Some(case) = opened(&path).as_ref().and_then(Overexposed::of) else {
            continue;
        };
        photos += 1;
        for stops in 1..=3 {
            let seen = case.clipped_by(stops);
            let clipped = seen.iter().filter(|v| **v >= 1.0).count() as f64 / seen.len() as f64;
            if !(0.0005..0.4).contains(&clipped) {
                continue;
            }
            cases += 1;
            for (method, total) in METHODS.into_iter().zip(&mut totals) {
                let out = method.run(&case, &seen);
                let errors = scored(&case, &seen, &out, 2f32.powi(stops));
                for (regime, (sum, errors)) in total.iter_mut().zip(&errors).enumerate() {
                    if errors.stops.len() < FEWEST_CELLS {
                        continue;
                    }
                    sum.add(errors);
                    if verbose {
                        let name = path.file_name().unwrap().to_string_lossy();
                        let line = errors.summary();
                        eprintln!("{name} +{stops} {} {method:?} {line}", regime + 1);
                    }
                }
            }
        }
    }
    eprintln!("{photos} photos, {cases} cases");
    for regime in 0..COLOURS {
        for (method, total) in METHODS.iter().zip(&totals) {
            let name = format!("{method:?}");
            let line = total[regime].summary();
            eprintln!("{} clipped {name:<12} {line}", regime + 1);
        }
    }
}
