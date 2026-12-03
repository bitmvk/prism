//! The embedded lensfun vignetting extract (`data/lensfun`, CC BY-SA 3.0; format in
//! `scripts/gen-lensfun.py`) and the lookups the vignette correction needs: camera crop
//! factors, a conservative lens matcher and lensfun's vignetting interpolation.

use prism_core::io::LensInfo;
use std::sync::OnceLock;

const DATA: &[u8] = include_bytes!("../data/lensfun/vignetting.lf.z");

#[derive(Clone, Debug, PartialEq)]
pub struct Camera {
    pub maker: String,
    pub model: String,
    pub mount: String,
    pub crop: f32,
    /// A fixed-lens camera (its mount is camera-specific).
    pub fixed: bool,
    /// [`tokens`] of maker and model without the maker's words, computed once.
    words: Vec<String>,
}

/// One `pa` vignetting calibration: the falloff `1 + k1 r² + k2 r⁴ + k3 r⁶`, `r = 1` at the
/// corners of a frame of the calibration's crop factor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub focal: f32,
    pub aperture: f32,
    pub distance: f32,
    pub k: [f32; 3],
}

/// One calibration set of a lens.
#[derive(Clone, Debug, PartialEq)]
pub struct Lens {
    pub maker: String,
    pub model: String,
    pub mounts: Vec<String>,
    pub crop: f32,
    /// lensfun's `MinFocal` / `MaxFocal` (the declared range, else guessed from the name
    /// and every calibration), which focal interpolation normalizes over.
    pub min_focal: f32,
    pub max_focal: f32,
    pub entries: Vec<Entry>,
    /// [`tokens`] of maker and model without the maker's words, computed once.
    words: Vec<String>,
}

impl Lens {
    /// The display name: the model, prefixed with the maker unless it already starts with it.
    pub fn name(&self) -> String {
        if self.model.to_lowercase().starts_with(&self.maker.to_lowercase()) {
            self.model.clone()
        } else {
            format!("{} {}", self.maker, self.model)
        }
    }

    /// lensfun's `lfLens::InterpolateVignetting` for the `pa` model: inverse distance
    /// weighting (power 3.5) over focal, `4 / aperture` and `0.1 / distance`, focal
    /// normalized to `min_focal..max_focal` (in mm when that range is a single focal).
    /// `None` when the nearest calibration is too far (> 1).
    pub fn interpolate(&self, focal: f32, aperture: f32, distance: f32) -> Option<[f32; 3]> {
        let (lo, hi) = (self.min_focal, self.max_focal);
        let norm = |f: f32| {
            if hi != lo {
                (f - lo) / (hi - lo)
            } else {
                f - lo
            }
        };
        let mut sum = [0.0f64; 3];
        let mut total = 0.0f64;
        let mut nearest = f32::MAX;
        for e in &self.entries {
            let d = ((norm(e.focal) - norm(focal)).powi(2)
                + (4.0 / e.aperture - 4.0 / aperture).powi(2)
                + (0.1 / e.distance - 0.1 / distance).powi(2))
            .sqrt();
            if d < 1e-4 {
                return Some(e.k);
            }
            nearest = nearest.min(d);
            let w = 1.0 / (d as f64).powf(3.5);
            for (s, k) in sum.iter_mut().zip(e.k) {
                *s += w * k as f64;
            }
            total += w;
        }
        (nearest <= 1.0 && total > 0.0).then(|| sum.map(|s| (s / total) as f32))
    }
}

#[derive(Debug, Default)]
pub struct Db {
    pub cameras: Vec<Camera>,
    pub lenses: Vec<Lens>,
}

/// The embedded database, decoded on first use.
pub fn db() -> &'static Db {
    static DB: OnceLock<Db> = OnceLock::new();
    DB.get_or_init(|| Db::parse(DATA).expect("embedded lensfun extract is valid"))
}

impl Db {
    pub fn parse(zlib: &[u8]) -> Result<Db, String> {
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(zlib)
            .map_err(|e| format!("inflate: {e:?}"))?;
        let split = raw.iter().position(|&b| b == 0).ok_or("no column section")?;
        let head = std::str::from_utf8(&raw[..split]).map_err(|e| e.to_string())?;
        let mut lines = head.lines();
        if lines.next() != Some("PRISMLF1") {
            return Err("not a PRISMLF1 extract".into());
        }
        let num = |s: &str| s.parse::<f32>().map_err(|e| format!("{s}: {e}"));
        let mut db = Db::default();
        let mut counts = Vec::new();
        for line in lines {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["C", maker, model, mount, crop, fixed] => db.cameras.push(Camera {
                    maker: maker.to_string(),
                    model: model.to_string(),
                    mount: mount.to_string(),
                    crop: num(crop)?,
                    fixed: *fixed == "1",
                    words: tokens(&format!("{maker} {model}"), &[maker]),
                }),
                ["L", maker, model, mounts, crop, min_f, max_f, count] => {
                    db.lenses.push(Lens {
                        maker: maker.to_string(),
                        model: model.to_string(),
                        mounts: mounts.split('|').map(str::to_string).collect(),
                        crop: num(crop)?,
                        min_focal: num(min_f)?,
                        max_focal: num(max_f)?,
                        entries: Vec::new(),
                        words: tokens(&format!("{maker} {model}"), &[maker]),
                    });
                    counts.push(count.parse::<usize>().map_err(|e| e.to_string())?);
                }
                _ => return Err(format!("bad line `{line}`")),
            }
        }
        let n: usize = counts.iter().sum();
        let mut bytes = raw[split + 1..].iter();
        let mut columns: Vec<Vec<i64>> = Vec::with_capacity(6);
        for _ in 0..6 {
            let mut prev = 0i64;
            let mut col = Vec::with_capacity(n);
            for _ in 0..n {
                let (mut v, mut shift) = (0u64, 0);
                loop {
                    let b = *bytes.next().ok_or("truncated columns")?;
                    v |= ((b & 0x7f) as u64) << shift;
                    shift += 7;
                    if b & 0x80 == 0 {
                        break;
                    }
                }
                prev += ((v >> 1) as i64) ^ -((v & 1) as i64);
                col.push(prev);
            }
            columns.push(col);
        }
        let mut i = 0;
        for (lens, count) in db.lenses.iter_mut().zip(counts) {
            for _ in 0..count {
                let c = |j: usize, s: f32| columns[j][i] as f32 / s;
                lens.entries.push(Entry {
                    focal: c(0, 1000.0),
                    aperture: c(1, 1000.0),
                    distance: c(2, 1000.0),
                    k: [c(3, 1e4), c(4, 1e4), c(5, 1e4)],
                });
                i += 1;
            }
        }
        Ok(db)
    }

    /// The camera whose maker and model match `make`/`model` (word for word, ignoring case,
    /// punctuation and a repeated maker name).
    pub fn camera(&self, make: &str, model: &str) -> Option<&Camera> {
        let want = tokens(&format!("{make} {model}"), &[make]);
        if want.is_empty() {
            return None;
        }
        let drop = words(make);
        let mut found = self
            .cameras
            .iter()
            .filter(|c| same_words(&c.words, &drop, &want));
        let first = found.next()?;
        // Two different cameras with the same name: no guess.
        found.all(|c| c.crop == first.crop && c.mount == first.mount).then_some(first)
    }

    /// The calibration sets of the lens `info` names, or of a fixed-lens `camera`'s lens.
    /// Conservative: the names must match word for word, and a name matching more than one
    /// lens (after preferring lenses for the camera's mount) matches none.
    pub fn lens_sets(&self, info: &LensInfo, camera: Option<&Camera>) -> Vec<&Lens> {
        if let Some(cam) = camera.filter(|c| c.fixed) {
            return self
                .lenses
                .iter()
                .filter(|l| l.mounts.contains(&cam.mount))
                .collect();
        }
        let want = tokens(
            &format!("{} {}", info.lens_make, info.lens_model),
            &[&info.lens_make, &info.camera_make],
        );
        if want.is_empty() {
            return Vec::new();
        }
        let drop: Vec<String> = [&info.lens_make, &info.camera_make]
            .iter()
            .flat_map(|m| words(m))
            .collect();
        let mut sets: Vec<&Lens> = self
            .lenses
            .iter()
            .filter(|l| same_words(&l.words, &drop, &want))
            .collect();
        let one_lens = |sets: &[&Lens]| {
            sets.iter()
                .all(|l| l.maker == sets[0].maker && l.model == sets[0].model)
        };
        if sets.len() > 1 && !one_lens(&sets) {
            if let Some(cam) = camera {
                sets.retain(|l| l.mounts.contains(&cam.mount));
            }
            if sets.is_empty() || !one_lens(&sets) {
                return Vec::new();
            }
        }
        sets
    }
}

/// A lens vignetting profile for one photo.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// The lens' display name.
    pub lens: String,
    /// The falloff `1 + k1 r² + k2 r⁴ + k3 r⁶` with `r = 1` at this photo's frame corners.
    pub k: [f32; 3],
}

/// Subject distance assumed when the file has none (lensfun's "infinity").
const UNKNOWN_DISTANCE: f32 = 1000.0;

/// The lensfun profile for `info`, or `None` without a confident match: unknown camera crop
/// factor, focal length or aperture, no matching lens, or no calibration close enough.
pub fn profile(info: &LensInfo) -> Option<Profile> {
    let db = db();
    let camera = db.camera(&info.camera_make, &info.camera_model);
    let crop = camera.map(|c| c.crop).or(info.crop_factor)?;
    let focal = info.focal_length?;
    let aperture = info.f_number?;
    let sets = db.lens_sets(info, camera);
    // lensfun: the calibration set with the smallest crop ratio that is still >= 0.96.
    let set = sets
        .into_iter()
        .filter(|l| crop / l.crop >= 0.96)
        .min_by(|a, b| (crop / a.crop).total_cmp(&(crop / b.crop)))?;
    let k = set.interpolate(focal, aperture, UNKNOWN_DISTANCE)?;
    // The calibration's r = 1 is its own frame's corner; a smaller sensor (larger crop
    // factor) sees only the inner part: r_cal = r · crop_cal / crop.
    let s = set.crop / crop;
    Some(Profile {
        lens: set.name(),
        k: [k[0] * s.powi(2), k[1] * s.powi(4), k[2] * s.powi(6)],
    })
}

/// Whether the sorted `words` without any of `drop` equal the sorted `want`.
fn same_words(words: &[String], drop: &[String], want: &[String]) -> bool {
    let mut kept = words.iter().filter(|w| !drop.contains(w));
    want.iter().all(|w| kept.next() == Some(w)) && kept.next().is_none()
}

/// Words of a camera or lens name for matching: lower case, split at punctuation and at
/// letter/digit boundaries (`EF24-105mm f/4L` → `ef 24-105 4 l`), without filler words
/// (`mm`, `f`, `lens`) and without the words of any name in `makers`.
pub fn tokens(s: &str, makers: &[&str]) -> Vec<String> {
    let mut out = words(s);
    let drop: Vec<String> = makers.iter().flat_map(|m| words(m)).collect();
    out.retain(|w| !drop.contains(w));
    out.sort();
    out
}

fn words(s: &str) -> Vec<String> {
    #[derive(PartialEq, Clone, Copy)]
    enum Class {
        Alpha,
        Digit,
    }
    let s = s.to_lowercase().replace("1:", " f");
    let chars: Vec<char> = s.chars().collect();
    let class = |c: char| {
        if c.is_ascii_digit() {
            Some(Class::Digit)
        } else if c.is_alphanumeric() {
            Some(Class::Alpha)
        } else {
            None
        }
    };
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_class = None;
    for (i, &c) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).and_then(|j| class(chars[j]));
        let next = chars.get(i + 1).and_then(|&n| class(n));
        // '.' joins digits (2.8), '-' joins two runs of the same class (24-70, af-s).
        let joiner = (c == '.' && prev == Some(Class::Digit) && next == Some(Class::Digit))
            || (c == '-' && prev.is_some() && prev == next);
        if joiner {
            cur.push(c);
            continue;
        }
        let cl = class(c);
        if (cl.is_none() || cl != cur_class) && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur_class = cl;
        if cl.is_some() {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    // "23mmf1.4" splits into 23, mmf, 1.4: peel the unit off letters after a number.
    let mut fixed = Vec::with_capacity(out.len());
    for w in out {
        let after_number = fixed
            .last()
            .is_some_and(|p: &String| p.starts_with(|c: char| c.is_ascii_digit()));
        let w = match w.strip_prefix("mm") {
            Some(rest) if after_number => rest.to_string(),
            _ => w,
        };
        if !w.is_empty() && !matches!(w.as_str(), "mm" | "f" | "lens") {
            fixed.push(w);
        }
    }
    fixed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(camera: (&str, &str), lens: (&str, &str), focal: f32, f: f32) -> LensInfo {
        LensInfo {
            camera_make: camera.0.into(),
            camera_model: camera.1.into(),
            lens_make: lens.0.into(),
            lens_model: lens.1.into(),
            focal_length: Some(focal),
            f_number: Some(f),
            crop_factor: None,
        }
    }

    #[test]
    fn embedded_db_decodes() {
        let db = db();
        assert!(db.cameras.len() > 1000, "{}", db.cameras.len());
        assert!(db.lenses.len() > 700, "{}", db.lenses.len());
        assert!(db.lenses.iter().all(|l| !l.entries.is_empty()));
        // A value straight from mil-sony.xml.
        let e16 = db
            .lenses
            .iter()
            .find(|l| l.model == "E 16mm f/2.8")
            .unwrap();
        assert!(e16.entries.contains(&Entry {
            focal: 16.0,
            aperture: 2.8,
            distance: 1000.0,
            k: [-1.9875, 1.9757, -0.8192],
        }));
    }

    #[test]
    fn name_words_ignore_spelling_variants() {
        assert_eq!(
            tokens("Canon EF24-105mm f/4L IS USM", &["Canon"]),
            tokens("Canon EF 24-105mm f/4L IS USM", &["Canon"])
        );
        assert_eq!(tokens("XF23mmF1.4 R", &[]), tokens("XF 23mm f/1.4 R", &[]));
        assert_eq!(tokens("E 16mm F2.8", &[]), tokens("E 16mm f/2.8", &[]));
        assert_ne!(
            tokens("FE 24-70mm F2.8 GM II", &[]),
            tokens("FE 24-70mm F2.8 GM", &[])
        );
    }

    #[test]
    fn exact_calibration_points_are_returned_as_is() {
        let l = db().lenses.iter().find(|l| l.model == "E 16mm f/2.8").unwrap();
        assert_eq!(
            l.interpolate(16.0, 2.8, 1000.0),
            Some([-1.9875, 1.9757, -0.8192])
        );
    }

    /// Between two apertures the result lies between their coefficients, nearer the
    /// closer one; far outside the calibrated range there is no result.
    #[test]
    fn interpolation_weights_by_inverse_distance() {
        let lens = Lens {
            maker: "T".into(),
            model: "T 50mm".into(),
            mounts: vec!["M".into()],
            crop: 1.0,
            min_focal: 50.0,
            max_focal: 50.0,
            words: Vec::new(),
            entries: vec![
                Entry {
                    focal: 50.0,
                    aperture: 2.0,
                    distance: 1000.0,
                    k: [-1.0, 0.0, 0.0],
                },
                Entry {
                    focal: 50.0,
                    aperture: 4.0,
                    distance: 1000.0,
                    k: [-0.2, 0.0, 0.0],
                },
            ],
        };
        let k = lens.interpolate(50.0, 2.5, 1000.0).unwrap()[0];
        assert!(k < -0.6 && k > -1.0, "{k}");
        let mid = lens.interpolate(50.0, 8.0 / 3.0, 1000.0).unwrap()[0];
        assert!((mid - -0.6).abs() < 1e-5, "equidistant in 4/N: {mid}");
        // A single-focal lens compares focal lengths in mm: 60 mm is 10 away.
        assert_eq!(lens.interpolate(60.0, 2.0, 1000.0), None);
    }

    /// Focal lengths are normalized over the lens' whole range (lensfun's MinFocal /
    /// MaxFocal), not just the calibrated focals: a 10–100 mm zoom calibrated at 10 and
    /// 20 mm still interpolates at 40 mm (distance 20 / 90), where normalizing over 10–20 mm
    /// would put it 2 away and give up.
    #[test]
    fn focal_distance_uses_the_lens_focal_range() {
        let entry = |focal: f32, k1: f32| Entry {
            focal,
            aperture: 4.0,
            distance: 1000.0,
            k: [k1, 0.0, 0.0],
        };
        let mut lens = Lens {
            maker: "T".into(),
            model: "T 10-100mm".into(),
            mounts: vec!["M".into()],
            crop: 1.0,
            min_focal: 10.0,
            max_focal: 100.0,
            words: Vec::new(),
            entries: vec![entry(10.0, -1.0), entry(20.0, -0.5)],
        };
        let k = lens.interpolate(40.0, 4.0, 1000.0).unwrap()[0];
        assert!(k > -0.75 && k < -0.5, "nearer the 20 mm calibration: {k}");
        lens.max_focal = 20.0;
        assert_eq!(lens.interpolate(40.0, 4.0, 1000.0), None);

        // The extract carries lensfun's ranges: from the name for zooms, the focal for primes.
        let range = |model: &str| {
            let l = db().lenses.iter().find(|l| l.model == model).unwrap();
            (l.min_focal, l.max_focal)
        };
        assert_eq!(range("Nikkor Z 24-120mm f/4 S"), (24.0, 120.0));
        assert_eq!(range("E 16mm f/2.8"), (16.0, 16.0));
    }

    #[test]
    fn profiles_match_lens_and_rescale_for_crop() {
        // Sony E 16mm on a NEX-7 (crop 1.534, the calibration's own crop).
        let p = profile(&info(("Sony", "NEX-7"), ("Sony", "E 16mm F2.8"), 16.0, 2.8)).unwrap();
        assert_eq!(p.lens, "Sony E 16mm f/2.8");
        assert_eq!(p.k, [-1.9875, 1.9757, -0.8192]);

        // A full-frame lens calibrated at crop 1 on an APS-C body: the APS-C frame is the
        // inner part, so each term shrinks by (1 / crop)^(2n).
        let ff = db()
            .lenses
            .iter()
            .find(|l| l.crop == 1.0 && l.mounts.iter().any(|m| m == "Canon EF"))
            .unwrap();
        let e = ff.entries[0];
        let aps = db().camera("Canon", "EOS 80D").unwrap();
        let p = profile(&LensInfo {
            camera_make: "Canon".into(),
            camera_model: "EOS 80D".into(),
            lens_make: ff.maker.clone(),
            lens_model: ff.model.clone(),
            focal_length: Some(e.focal),
            f_number: Some(e.aperture),
            crop_factor: None,
        })
        .unwrap();
        let s = 1.0 / aps.crop;
        let k = ff.interpolate(e.focal, e.aperture, 1000.0).unwrap();
        assert!((p.k[0] - k[0] * s * s).abs() < 1e-6);
        assert!((p.k[2] - k[2] * s.powi(6)).abs() < 1e-6);
    }

    #[test]
    fn uncertain_matches_give_no_profile() {
        // Unknown lens name.
        assert_eq!(
            profile(&info(("Sony", "NEX-7"), ("Sony", "E 17mm F2.8"), 17.0, 2.8)),
            None
        );
        // A different version of a known lens ("II") is not that lens.
        assert_eq!(
            profile(&info(
                ("Sony", "NEX-7"),
                ("Sony", "E 16mm F2.8 II"),
                16.0,
                2.8
            )),
            None
        );
        // No aperture, no camera crop factor.
        let mut i = info(("Sony", "NEX-7"), ("Sony", "E 16mm F2.8"), 16.0, 2.8);
        i.f_number = None;
        assert_eq!(profile(&i), None);
        let i = info(("Nobody", "Cam 1"), ("Sony", "E 16mm F2.8"), 16.0, 2.8);
        assert_eq!(profile(&i), None);
        // Without a lens name on an interchangeable-lens camera there is no guess.
        assert_eq!(profile(&info(("Sony", "NEX-7"), ("", ""), 16.0, 2.8)), None);
    }

    #[test]
    fn fixed_lens_cameras_use_their_lens() {
        let cam = db().cameras.iter().find(|c| c.fixed && db().lenses.iter().any(|l| l.mounts.contains(&c.mount))).unwrap();
        let lens = db().lenses.iter().find(|l| l.mounts.contains(&cam.mount)).unwrap();
        let e = lens.entries[0];
        let p = profile(&info(
            (&cam.maker, &cam.model),
            ("", ""),
            e.focal,
            e.aperture,
        ))
        .expect("fixed lens profile");
        assert_eq!(p.lens, lens.name());
    }
}
