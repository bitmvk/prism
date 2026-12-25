use prism_core::Engine;
use prism_core::host::{LensProfile, LensProfiles};
use prism_core::io::LensInfo;
use prism_core::poison;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

const DATA: &[u8] = include_bytes!("../data/lensfun/vignetting.lf.z");

#[derive(Clone, Debug, PartialEq)]
pub struct Camera {
    pub maker: String,
    pub model: String,
    pub mount: String,
    pub crop: f32,
    pub fixed: bool,
    words: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub focal: f32,
    pub aperture: f32,
    pub distance: f32,
    pub k_r1_at_calibration_crop_corners: [f32; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lens {
    pub maker: String,
    pub model: String,
    pub mounts: Vec<String>,
    pub crop: f32,
    pub min_focal: f32,
    pub max_focal: f32,
    pub entries: Vec<Entry>,
    words: Vec<String>,
}

impl Lens {
    pub fn name(&self) -> String {
        if self
            .model
            .to_lowercase()
            .starts_with(&self.maker.to_lowercase())
        {
            self.model.clone()
        } else {
            format!("{} {}", self.maker, self.model)
        }
    }

    pub fn interpolate(&self, focal: f32, aperture: f32, distance: f32) -> Option<[f32; 3]> {
        const IDW_POWER: f64 = 3.5;
        const APERTURE_TERM: f32 = 4.0;
        const DISTANCE_TERM: f32 = 0.1;
        const MAX_NEAREST: f32 = 1.0;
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
                + (APERTURE_TERM / e.aperture - APERTURE_TERM / aperture).powi(2)
                + (DISTANCE_TERM / e.distance - DISTANCE_TERM / distance).powi(2))
            .sqrt();
            if d < 1e-4 {
                return Some(e.k_r1_at_calibration_crop_corners);
            }
            nearest = nearest.min(d);
            let w = 1.0 / (d as f64).powf(IDW_POWER);
            for (s, k) in sum.iter_mut().zip(e.k_r1_at_calibration_crop_corners) {
                *s += w * k as f64;
            }
            total += w;
        }
        (nearest <= MAX_NEAREST && total > 0.0).then(|| sum.map(|s| (s / total) as f32))
    }
}

fn zigzag_varint_delta_column<'a>(
    bytes: &mut impl Iterator<Item = &'a u8>,
    n: usize,
) -> Result<Vec<i64>, String> {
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
    Ok(col)
}

#[derive(Clone, Debug, Default)]
pub struct Db {
    pub cameras: Vec<Camera>,
    pub lenses: Vec<Lens>,
}

pub fn db() -> &'static Db {
    builtin_index().db()
}

fn builtin_index() -> &'static IndexedDb {
    static INDEXED: OnceLock<IndexedDb> = OnceLock::new();
    INDEXED
        .get_or_init(|| IndexedDb::of(Db::parse(DATA).expect("embedded lensfun extract is valid")))
}

#[derive(Debug)]
pub struct IndexedDb {
    db: Db,
    cameras_with_word: HashMap<String, Vec<usize>>,
    lenses_with_word: HashMap<String, Vec<usize>>,
    lenses_on_mount: HashMap<String, Vec<usize>>,
}

impl IndexedDb {
    pub fn from_xml(xml: &str) -> Result<Self, String> {
        Db::from_xml(xml).map(Self::of)
    }

    pub fn of(db: Db) -> Self {
        let mut cameras_with_word: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, camera) in db.cameras.iter().enumerate() {
            for w in distinct(&camera.words) {
                cameras_with_word.entry(w.clone()).or_default().push(i);
            }
        }
        let (mut lenses_with_word, mut lenses_on_mount): (
            HashMap<String, Vec<usize>>,
            HashMap<String, Vec<usize>>,
        ) = Default::default();
        for (i, lens) in db.lenses.iter().enumerate() {
            for w in distinct(&lens.words) {
                lenses_with_word.entry(w.clone()).or_default().push(i);
            }
            for mount in distinct(&lens.mounts) {
                lenses_on_mount.entry(mount.clone()).or_default().push(i);
            }
        }
        Self {
            db,
            cameras_with_word,
            lenses_with_word,
            lenses_on_mount,
        }
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    fn cameras_holding_every(&self, want: &[String]) -> impl Iterator<Item = &Camera> {
        rarest_posting(&self.cameras_with_word, want)
            .iter()
            .map(|&i| &self.db.cameras[i])
    }

    fn lenses_holding_every(&self, want: &[String]) -> impl Iterator<Item = &Lens> {
        rarest_posting(&self.lenses_with_word, want)
            .iter()
            .map(|&i| &self.db.lenses[i])
    }

    fn lenses_on(&self, mount: &str) -> impl Iterator<Item = &Lens> {
        self.lenses_on_mount
            .get(mount)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|&i| &self.db.lenses[i])
    }
}

fn distinct(words: &[String]) -> impl Iterator<Item = &String> {
    words
        .iter()
        .enumerate()
        .filter(|(i, w)| !words[..*i].contains(w))
        .map(|(_, w)| w)
}

fn rarest_posting<'a>(index: &'a HashMap<String, Vec<usize>>, want: &[String]) -> &'a [usize] {
    (want.iter())
        .map(|w| index.get(w).map_or(&[][..], Vec::as_slice))
        .min_by_key(|posting| posting.len())
        .unwrap_or(&[])
}

fn camera_in<'a>(layers: &[&'a IndexedDb], make: &str, model: &str) -> Option<&'a Camera> {
    let want = tokens(&format!("{make} {model}"), &[make]);
    if want.is_empty() {
        return None;
    }
    let drop = words(make);
    let mut found = (layers.iter())
        .flat_map(|layer| layer.cameras_holding_every(&want))
        .filter(|c| same_words(&c.words, &drop, &want));
    let first = found.next()?;
    let one_camera = found.all(|c| c.crop == first.crop && c.mount == first.mount);
    one_camera.then_some(first)
}

fn lens_sets_in<'a>(
    layers: &[&'a IndexedDb],
    info: &LensInfo,
    camera: Option<&Camera>,
) -> Vec<&'a Lens> {
    if let Some(cam) = camera.filter(|c| c.fixed) {
        return layers
            .iter()
            .flat_map(|layer| layer.lenses_on(&cam.mount))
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
    let mut sets: Vec<&Lens> = (layers.iter())
        .flat_map(|layer| layer.lenses_holding_every(&want))
        .filter(|l| same_words(&l.words, &drop, &want))
        .collect();
    let one_lens = |sets: &[&Lens]| {
        sets.iter()
            .all(|l| l.maker == sets[0].maker && l.model == sets[0].model)
    };
    let ambiguous = !one_lens(&sets);
    if sets.len() > 1 && ambiguous {
        if let Some(cam) = camera {
            sets.retain(|l| l.mounts.contains(&cam.mount));
        }
        if sets.is_empty() || !one_lens(&sets) {
            return Vec::new();
        }
    }
    sets
}

impl Db {
    pub fn parse(zlib: &[u8]) -> Result<Db, String> {
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(zlib)
            .map_err(|e| format!("inflate: {e:?}"))?;
        let split = raw
            .iter()
            .position(|&b| b == 0)
            .ok_or("no column section")?;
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
        const FOCAL_APERTURE_DISTANCE_K1_K2_K3_COLUMNS: usize = 6;
        let mut columns: Vec<Vec<i64>> =
            Vec::with_capacity(FOCAL_APERTURE_DISTANCE_K1_K2_K3_COLUMNS);
        for _ in 0..FOCAL_APERTURE_DISTANCE_K1_K2_K3_COLUMNS {
            columns.push(zigzag_varint_delta_column(&mut bytes, n)?);
        }
        const MILLI: f32 = 1000.0;
        const K_SCALE: f32 = 1e4;
        let mut i = 0;
        for (lens, count) in db.lenses.iter_mut().zip(counts) {
            for _ in 0..count {
                let c = |j: usize, s: f32| columns[j][i] as f32 / s;
                lens.entries.push(Entry {
                    focal: c(0, MILLI),
                    aperture: c(1, MILLI),
                    distance: c(2, MILLI),
                    k_r1_at_calibration_crop_corners: [c(3, K_SCALE), c(4, K_SCALE), c(5, K_SCALE)],
                });
                i += 1;
            }
        }
        Ok(db)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub lens: String,
    pub k_r1_at_photo_corners: [f32; 3],
    pub imported: bool,
}

const UNKNOWN_DISTANCE: f32 = 1000.0;

pub fn profile(info: &LensInfo, user_layers: &[Arc<IndexedDb>]) -> Option<Profile> {
    let user: Vec<&IndexedDb> = user_layers.iter().map(Arc::as_ref).collect();
    let builtin = [builtin_index()];
    let camera = camera_in(&user, &info.camera_make, &info.camera_model)
        .or_else(|| camera_in(&builtin, &info.camera_make, &info.camera_model));
    let crop = camera.map(|c| c.crop).or(info.crop_factor)?;
    let focal = info.focal_length?;
    let aperture = info.f_number?;
    let from = |layers: &[&IndexedDb], imported: bool| {
        let sets = lens_sets_in(layers, info, camera);
        const LENSFUN_MIN_CROP_RATIO: f32 = 0.96;
        let set = sets
            .into_iter()
            .filter(|l| crop / l.crop >= LENSFUN_MIN_CROP_RATIO)
            .min_by(|a, b| (crop / a.crop).total_cmp(&(crop / b.crop)))?;
        let k = set.interpolate(focal, aperture, UNKNOWN_DISTANCE)?;
        let calibration_r_per_photo_r = set.crop / crop;
        Some(Profile {
            lens: set.name(),
            k_r1_at_photo_corners: [
                k[0] * calibration_r_per_photo_r.powi(2),
                k[1] * calibration_r_per_photo_r.powi(4),
                k[2] * calibration_r_per_photo_r.powi(6),
            ],
            imported,
        })
    };
    let from_user = if user.is_empty() {
        None
    } else {
        from(&user, true)
    };
    from_user.or_else(|| from(&builtin, false))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ProfileQuery {
    camera_make: String,
    camera_model: String,
    lens_make: String,
    lens_model: String,
    focal_length_bits: Option<u32>,
    f_number_bits: Option<u32>,
    crop_factor_bits: Option<u32>,
}

impl ProfileQuery {
    fn of(info: &LensInfo) -> Self {
        Self {
            camera_make: info.camera_make.clone(),
            camera_model: info.camera_model.clone(),
            lens_make: info.lens_make.clone(),
            lens_model: info.lens_model.clone(),
            focal_length_bits: info.focal_length.map(f32::to_bits),
            f_number_bits: info.f_number.map(f32::to_bits),
            crop_factor_bits: info.crop_factor.map(f32::to_bits),
        }
    }
}

const MEMOISED_QUERIES_MAX: usize = 256;

pub struct LensProfileSource {
    user_layers: Vec<Arc<IndexedDb>>,
    memo: Mutex<HashMap<ProfileQuery, Option<Profile>>>,
}

impl LensProfileSource {
    pub fn over_the_builtin_database(user_layers: Vec<Arc<IndexedDb>>) -> Self {
        Self {
            user_layers,
            memo: Mutex::default(),
        }
    }

    pub fn profile(&self, info: &LensInfo) -> Option<Profile> {
        let query = ProfileQuery::of(info);
        let memo = || poison::lock(&self.memo);
        if let Some(known) = memo().get(&query) {
            return known.clone();
        }
        let found = profile(info, &self.user_layers);
        let mut memo = memo();
        if memo.len() >= MEMOISED_QUERIES_MAX {
            memo.clear();
        }
        memo.insert(query, found.clone());
        found
    }
}

impl LensProfiles for LensProfileSource {
    fn profile(&self, lens: &LensInfo) -> Option<LensProfile> {
        LensProfileSource::profile(self, lens).map(Profile::for_hooks)
    }
}

impl Profile {
    fn for_hooks(self) -> LensProfile {
        LensProfile {
            lens: self.lens,
            k: self.k_r1_at_photo_corners,
            imported: self.imported,
        }
    }
}

pub fn set_lens_profiles(
    engine: &Engine,
    key: &prism_core::engine::HostDataKey,
    user_layers: Vec<Arc<IndexedDb>>,
) {
    engine.set_lens_profiles(
        Some(Arc::new(LensProfileSource::over_the_builtin_database(
            user_layers,
        ))),
        key,
    );
}

fn builtin_only() -> &'static LensProfileSource {
    static BUILTIN_ONLY: OnceLock<LensProfileSource> = OnceLock::new();
    BUILTIN_ONLY.get_or_init(|| LensProfileSource::over_the_builtin_database(Vec::new()))
}

pub fn profile_for(ctx: &prism_core::tool::Ctx) -> Option<LensProfile> {
    let lens = ctx.lens.as_deref()?;
    match ctx.host.lens_profiles() {
        Some(with_user_profiles) => with_user_profiles.profile(lens),
        None => builtin_only().profile(lens).map(Profile::for_hooks),
    }
}

impl Db {
    pub fn from_xml(xml: &str) -> Result<Db, String> {
        if xml.contains("<!ENTITY") {
            return Err("XML entity declarations are not allowed".into());
        }
        let options = roxmltree::ParsingOptions {
            allow_dtd: true,
            nodes_limit: 1 << 20,
            ..Default::default()
        };
        let doc = roxmltree::Document::parse_with_options(xml, options)
            .map_err(|e| format!("not valid XML: {e}"))?;
        let root = doc.root_element();
        if root.tag_name().name() != "lensdatabase" {
            return Err(format!(
                "not a lensfun database: the root element is <{}>, not <lensdatabase>",
                root.tag_name().name()
            ));
        }
        let elements = |tag: &'static str| root.descendants().filter(move |n| n.has_tag_name(tag));
        let declared: Vec<String> = elements("mount").filter_map(|m| text(m, "name")).collect();
        let interchangeable_mounts: HashSet<&str> = (declared.iter().map(String::as_str))
            .chain(
                (db().cameras.iter())
                    .filter(|c| !c.fixed)
                    .map(|c| c.mount.as_str()),
            )
            .collect();
        let interchangeable = |mount: &str| interchangeable_mounts.contains(mount);
        let mut out = Db::default();
        for cam in elements("camera") {
            let (Some(maker), Some(model), Some(mount), Some(crop)) = (
                text(cam, "maker"),
                text(cam, "model"),
                text(cam, "mount"),
                text(cam, "cropfactor"),
            ) else {
                continue;
            };
            let crop = positive(&crop)
                .ok_or(format!("camera {maker} {model}: bad crop factor `{crop}`"))?;
            out.cameras.push(Camera {
                words: tokens(&format!("{maker} {model}"), &[&maker]),
                fixed: !interchangeable(&mount),
                maker,
                model,
                mount,
                crop,
            });
        }
        for lens in elements("lens") {
            let (Some(maker), Some(model), Some(crop)) = (
                text(lens, "maker"),
                text(lens, "model"),
                text(lens, "cropfactor"),
            ) else {
                continue;
            };
            let mounts: Vec<String> = lens
                .children()
                .filter(|c| c.has_tag_name("mount"))
                .filter_map(|m| m.text().map(normalize))
                .filter(|m| !m.is_empty())
                .collect();
            if mounts.is_empty() {
                continue;
            }
            let name = format!("{maker} {model}");
            let crop = positive(&crop).ok_or(format!("lens {name}: bad crop factor `{crop}`"))?;
            let (min_focal, max_focal) = focal_range(lens, &model);
            for cal in lens.children().filter(|c| c.has_tag_name("calibration")) {
                let mut entries = Vec::new();
                for v in cal.children().filter(|c| c.has_tag_name("vignetting")) {
                    if v.attribute("model") != Some("pa") {
                        continue;
                    }
                    let attr = |a: &str| -> Result<f32, String> {
                        let s = v
                            .attribute(a)
                            .ok_or(format!("lens {name}: a vignetting entry has no {a}"))?;
                        positive(s).ok_or(format!("lens {name}: bad vignetting {a} `{s}`"))
                    };
                    let k = |a: &str| -> Result<f32, String> {
                        v.attribute(a).map_or(Ok(0.0), |s| {
                            s.trim()
                                .parse::<f32>()
                                .ok()
                                .filter(|k| k.is_finite())
                                .ok_or(format!("lens {name}: bad vignetting {a} `{s}`"))
                        })
                    };
                    entries.push(Entry {
                        focal: attr("focal")?,
                        aperture: attr("aperture")?,
                        distance: attr("distance")?,
                        k_r1_at_calibration_crop_corners: [k("k1")?, k("k2")?, k("k3")?],
                    });
                }
                if entries.is_empty() {
                    continue;
                }
                let set_crop = match cal.attribute("cropfactor") {
                    Some(c) => positive(c)
                        .ok_or(format!("lens {name}: bad calibration crop factor `{c}`"))?,
                    None => crop,
                };
                out.lenses.push(Lens {
                    maker: maker.clone(),
                    model: model.clone(),
                    mounts: mounts.clone(),
                    crop: set_crop,
                    min_focal,
                    max_focal,
                    entries,
                    words: tokens(&name, &[&maker]),
                });
            }
        }
        if out.cameras.is_empty() && out.lenses.is_empty() {
            return Err(
                "no cameras and no lenses with `pa` vignetting calibrations in this file".into(),
            );
        }
        Ok(out)
    }
}

fn text(el: roxmltree::Node, tag: &str) -> Option<String> {
    el.children()
        .filter(|c| c.has_tag_name(tag) && c.attribute("lang").is_none())
        .find_map(|c| c.text().map(normalize).filter(|t| !t.is_empty()))
}

fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn positive(s: &str) -> Option<f32> {
    s.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn atof(s: &str) -> f32 {
    let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let int = digits(s);
    let end = match s[int..].strip_prefix('.') {
        Some(rest) => int + 1 + digits(rest),
        None => int,
    };
    s[..end].parse().unwrap_or(0.0)
}

fn focal_range(lens: roxmltree::Node, model: &str) -> (f32, f32) {
    struct NamePattern {
        re: Regex,
        min_focal_group: usize,
        max_focal_group: usize,
    }
    struct Patterns {
        name: [NamePattern; 3],
        extender: Regex,
    }
    let np = |re: Regex, min_focal_group, max_focal_group| NamePattern {
        re,
        min_focal_group,
        max_focal_group,
    };
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    let p = PATTERNS.get_or_init(|| {
        let full = |re: &str| Regex::new(&format!("^(?:{re})$")).expect("valid pattern");
        Patterns {
            name: [
                np(
                    full(r"[^:]*?([0-9]+[0-9.]*)[-]?([0-9]+[0-9.]*)?(mm)\s+(f/|f|1/|1:)?([0-9.]+)(-[0-9.]+)?.*"),
                    1,
                    2,
                ),
                np(full(r".*?1:([0-9.]+)[-]?([0-9.]+)?\s+([0-9.]+)[-]?([0-9.]+)?(mm)?.*"), 3, 4),
                np(full(r".*?([0-9.]+)[-]?([0-9.]+)?[\s]*/[\s]*([0-9.]+)[-]?([0-9.]+)?.*"), 3, 4),
            ],
            extender: full(r".*?[0-9](\.[0.9]+)?x.*"),
        }
    });
    const NOT_A_LENS: [&str; 6] = [
        "adapter",
        "reducer",
        "booster",
        "extender",
        "converter",
        "magnifier",
    ];
    const CALIBRATED: [&str; 5] = ["distortion", "tca", "vignetting", "crop", "field_of_view"];
    let child = |tag: &str| lens.children().find(|c| c.has_tag_name(tag));
    let (mut min_f, mut max_f, mut min_a) = (0.0f32, 0.0f32, 0.0f32);
    if let Some(focal) = child("focal") {
        if let Some(v) = focal.attribute("value") {
            (min_f, max_f) = (atof(v), atof(v));
        }
        let or = |a: &str, prev: f32| {
            Some(atof(focal.attribute(a).unwrap_or("")))
                .filter(|v| *v != 0.0)
                .unwrap_or(prev)
        };
        min_f = or("min", min_f);
        max_f = or("max", max_f);
    }
    if let Some(a) = child("aperture") {
        min_a = atof(a.attribute("min").or(a.attribute("value")).unwrap_or(""));
    }
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    let guess = min_a == 0.0 || min_f == 0.0;
    if guess && !NOT_A_LENS.iter().any(|w| model.contains(w)) && !p.extender.is_match(model) {
        for pattern in &p.name {
            if let Some(c) = pattern.re.captures(model) {
                if let Some(m) = c.get(pattern.min_focal_group) {
                    lo = atof(m.as_str());
                }
                if let Some(m) = c.get(pattern.max_focal_group) {
                    hi = atof(m.as_str());
                }
                break;
            }
        }
    }
    if guess {
        for cal in lens.children().filter(|c| c.has_tag_name("calibration")) {
            for c in cal
                .children()
                .filter(|c| CALIBRATED.iter().any(|t| c.has_tag_name(*t)))
            {
                if let Some(f) = c
                    .attribute("focal")
                    .and_then(|f| f.trim().parse::<f32>().ok())
                {
                    (lo, hi) = (lo.min(f), hi.max(f));
                }
            }
        }
    }
    if lo != f32::INFINITY && min_f == 0.0 {
        min_f = lo;
    }
    if hi != f32::NEG_INFINITY && max_f == 0.0 {
        max_f = hi;
    }
    if max_f == 0.0 {
        max_f = min_f;
    }
    (min_f, max_f)
}

fn same_words(words: &[String], drop: &[String], want: &[String]) -> bool {
    let mut kept = words.iter().filter(|w| !drop.contains(w));
    want.iter().all(|w| kept.next() == Some(w)) && kept.next().is_none()
}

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
    let mut previous_class = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let this_class = class(c);
        let next = chars.peek().and_then(|&n| class(n));
        let prev = std::mem::replace(&mut previous_class, this_class);
        let joins = (c == '.' && prev == Some(Class::Digit) && next == Some(Class::Digit))
            || (c == '-' && prev.is_some() && prev == next);
        if joins {
            cur.push(c);
            continue;
        }
        if (this_class.is_none() || this_class != cur_class) && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur_class = this_class;
        if this_class.is_some() {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    let mut peeled = Vec::with_capacity(out.len());
    for w in out {
        let after_number = peeled
            .last()
            .is_some_and(|p: &String| p.starts_with(|c: char| c.is_ascii_digit()));
        let w = match w.strip_prefix("mm") {
            Some(rest) if after_number => rest.to_string(),
            _ => w,
        };
        if !w.is_empty() && !matches!(w.as_str(), "mm" | "f" | "lens") {
            peeled.push(w);
        }
    }
    peeled
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builtin(info: &LensInfo) -> Option<Profile> {
        profile(info, &[])
    }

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

    fn cameras_found_by_scanning_every_entry<'a>(
        db: &'a Db,
        make: &str,
        model: &str,
    ) -> Vec<&'a Camera> {
        let want = tokens(&format!("{make} {model}"), &[make]);
        let drop = words(make);
        db.cameras
            .iter()
            .filter(|c| !want.is_empty() && same_words(&c.words, &drop, &want))
            .collect()
    }

    fn lenses_found_by_scanning_every_entry<'a>(
        db: &'a Db,
        make: &str,
        model: &str,
    ) -> Vec<&'a Lens> {
        let want = tokens(&format!("{make} {model}"), &[make]);
        let drop = words(make);
        db.lenses
            .iter()
            .filter(|l| !want.is_empty() && same_words(&l.words, &drop, &want))
            .collect()
    }

    #[test]
    fn the_index_finds_what_a_scan_of_every_entry_finds() {
        let indexed = builtin_index();
        for c in &db().cameras {
            let found: Vec<&Camera> = indexed
                .cameras_holding_every(&tokens(&format!("{} {}", c.maker, c.model), &[&c.maker]))
                .filter(|x| {
                    same_words(
                        &x.words,
                        &words(&c.maker),
                        &tokens(&format!("{} {}", c.maker, c.model), &[&c.maker]),
                    )
                })
                .collect();
            assert_eq!(
                found,
                cameras_found_by_scanning_every_entry(db(), &c.maker, &c.model),
                "{} {}",
                c.maker,
                c.model
            );
        }
        for l in &db().lenses {
            let want = tokens(&format!("{} {}", l.maker, l.model), &[&l.maker]);
            let found: Vec<&Lens> = indexed
                .lenses_holding_every(&want)
                .filter(|x| same_words(&x.words, &words(&l.maker), &want))
                .collect();
            assert_eq!(
                found,
                lenses_found_by_scanning_every_entry(db(), &l.maker, &l.model),
                "{} {}",
                l.maker,
                l.model
            );
        }
    }

    #[test]
    fn a_memoised_profile_answers_each_query_as_the_uncached_lookup_does() {
        let source = LensProfileSource::over_the_builtin_database(Vec::new());
        let queries = [
            info(("Sony", "NEX-7"), ("Sony", "E 16mm F2.8"), 16.0, 2.8),
            info(("Sony", "NEX-7"), ("Sony", "E 16mm F2.8"), 16.0, 4.0),
            info(("Sony", "NEX-7"), ("Sony", "E 17mm F2.8"), 17.0, 2.8),
        ];
        for _ in 0..2 {
            for q in &queries {
                assert_eq!(source.profile(q), profile(q, &[]), "{q:?}");
            }
        }
    }

    #[test]
    fn embedded_db_decodes() {
        let db = db();
        assert!(db.cameras.len() > 1000, "{}", db.cameras.len());
        assert!(db.lenses.len() > 700, "{}", db.lenses.len());
        assert!(db.lenses.iter().all(|l| !l.entries.is_empty()));
        let e16 = db
            .lenses
            .iter()
            .find(|l| l.model == "E 16mm f/2.8")
            .unwrap();
        assert!(e16.entries.contains(&Entry {
            focal: 16.0,
            aperture: 2.8,
            distance: 1000.0,
            k_r1_at_calibration_crop_corners: [-1.9875, 1.9757, -0.8192],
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
        let l = db()
            .lenses
            .iter()
            .find(|l| l.model == "E 16mm f/2.8")
            .unwrap();
        assert_eq!(
            l.interpolate(16.0, 2.8, 1000.0),
            Some([-1.9875, 1.9757, -0.8192])
        );
    }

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
                    k_r1_at_calibration_crop_corners: [-1.0, 0.0, 0.0],
                },
                Entry {
                    focal: 50.0,
                    aperture: 4.0,
                    distance: 1000.0,
                    k_r1_at_calibration_crop_corners: [-0.2, 0.0, 0.0],
                },
            ],
        };
        let k = lens.interpolate(50.0, 2.5, 1000.0).unwrap()[0];
        assert!(k < -0.6 && k > -1.0, "{k}");
        let mid = lens.interpolate(50.0, 8.0 / 3.0, 1000.0).unwrap()[0];
        assert!((mid - -0.6).abs() < 1e-5, "equidistant in 4/N: {mid}");
        assert_eq!(lens.interpolate(60.0, 2.0, 1000.0), None);
    }

    #[test]
    fn focal_distance_uses_the_lens_focal_range() {
        let entry = |focal: f32, k1: f32| Entry {
            focal,
            aperture: 4.0,
            distance: 1000.0,
            k_r1_at_calibration_crop_corners: [k1, 0.0, 0.0],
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

        let range = |model: &str| {
            let l = db().lenses.iter().find(|l| l.model == model).unwrap();
            (l.min_focal, l.max_focal)
        };
        assert_eq!(range("Nikkor Z 24-120mm f/4 S"), (24.0, 120.0));
        assert_eq!(range("E 16mm f/2.8"), (16.0, 16.0));
    }

    #[test]
    fn profiles_match_lens_and_rescale_for_crop() {
        let p = builtin(&info(("Sony", "NEX-7"), ("Sony", "E 16mm F2.8"), 16.0, 2.8)).unwrap();
        assert_eq!(p.lens, "Sony E 16mm f/2.8");
        assert_eq!(p.k_r1_at_photo_corners, [-1.9875, 1.9757, -0.8192]);

        let ff = db()
            .lenses
            .iter()
            .find(|l| l.crop == 1.0 && l.mounts.iter().any(|m| m == "Canon EF"))
            .unwrap();
        let e = ff.entries[0];
        let aps = camera_in(&[builtin_index()], "Canon", "EOS 80D").unwrap();
        let p = builtin(&LensInfo {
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
        assert!((p.k_r1_at_photo_corners[0] - k[0] * s * s).abs() < 1e-6);
        assert!((p.k_r1_at_photo_corners[2] - k[2] * s.powi(6)).abs() < 1e-6);
    }

    #[test]
    fn uncertain_matches_give_no_profile() {
        assert_eq!(
            builtin(&info(("Sony", "NEX-7"), ("Sony", "E 17mm F2.8"), 17.0, 2.8)),
            None
        );
        assert_eq!(
            builtin(&info(
                ("Sony", "NEX-7"),
                ("Sony", "E 16mm F2.8 II"),
                16.0,
                2.8
            )),
            None
        );
        let mut i = info(("Sony", "NEX-7"), ("Sony", "E 16mm F2.8"), 16.0, 2.8);
        i.f_number = None;
        assert_eq!(builtin(&i), None);
        let i = info(("Nobody", "Cam 1"), ("Sony", "E 16mm F2.8"), 16.0, 2.8);
        assert_eq!(builtin(&i), None);
        assert_eq!(builtin(&info(("Sony", "NEX-7"), ("", ""), 16.0, 2.8)), None);
    }

    #[test]
    fn fixed_lens_cameras_use_their_lens() {
        let cam = db()
            .cameras
            .iter()
            .find(|c| c.fixed && db().lenses.iter().any(|l| l.mounts.contains(&c.mount)))
            .unwrap();
        let lens = db()
            .lenses
            .iter()
            .find(|l| l.mounts.contains(&cam.mount))
            .unwrap();
        let e = lens.entries[0];
        let p = builtin(&info(
            (&cam.maker, &cam.model),
            ("", ""),
            e.focal,
            e.aperture,
        ))
        .expect("fixed lens profile");
        assert_eq!(p.lens, lens.name());
    }

    const USER_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<lensdatabase version="2">
    <mount><name>Test Mount</name></mount>
    <camera>
        <maker>Testmaker</maker>
        <maker lang="de">Testhersteller</maker>
        <model>TC-1</model>
        <mount>Test Mount</mount>
        <cropfactor>1.5</cropfactor>
    </camera>
    <camera>
        <maker>Testmaker</maker>
        <model>Compact 1</model>
        <mount>testCompact1</mount>
        <cropfactor>2</cropfactor>
    </camera>
    <lens>
        <maker>Testmaker</maker>
        <model>TM 10-100mm f/4</model>
        <mount>Test Mount</mount>
        <cropfactor>1.5</cropfactor>
        <calibration>
            <vignetting model="pa" focal="10" aperture="4" distance="1000" k1="-0.5" k2="0.1" k3="-0.02"/>
            <vignetting model="pa" focal="20" aperture="4" distance="1000" k1="-0.3"/>
            <distortion model="ptlens" focal="30" a="0" b="0" c="0"/>
        </calibration>
    </lens>
    <lens>
        <maker>Sony</maker>
        <model>E 16mm f/2.8</model>
        <mount>Sony E</mount>
        <cropfactor>1</cropfactor>
        <calibration cropfactor="1.534">
            <vignetting model="pa" focal="16" aperture="2.8" distance="1000" k1="-0.25" k2="0" k3="0"/>
        </calibration>
    </lens>
</lensdatabase>"#;

    #[test]
    fn user_xml_parses_like_the_embedded_extract() {
        let db = Db::from_xml(USER_XML).unwrap();
        assert_eq!(db.cameras.len(), 2);
        let indexed = IndexedDb::of(db.clone());
        let tc1 = camera_in(&[&indexed], "Testmaker", "TC-1").unwrap();
        assert_eq!(
            (tc1.mount.as_str(), tc1.crop, tc1.fixed),
            ("Test Mount", 1.5, false)
        );
        assert!(
            camera_in(&[&indexed], "Testmaker", "Compact 1")
                .unwrap()
                .fixed
        );
        let zoom = db
            .lenses
            .iter()
            .find(|l| l.model == "TM 10-100mm f/4")
            .unwrap();
        assert_eq!((zoom.min_focal, zoom.max_focal), (10.0, 100.0));
        assert_eq!(zoom.entries.len(), 2);
        assert_eq!(
            zoom.entries[1].k_r1_at_calibration_crop_corners,
            [-0.3, 0.0, 0.0],
            "missing terms are 0"
        );
        let prime = db
            .lenses
            .iter()
            .find(|l| l.model == "E 16mm f/2.8")
            .unwrap();
        assert_eq!(prime.crop, 1.534, "the calibration's crop factor wins");
        assert_eq!((prime.min_focal, prime.max_focal), (16.0, 16.0));

        let nikkor = Db::from_xml(
            r#"<lensdatabase><lens><maker>Nikon</maker><model>Nikkor Z 24-120mm f/4 S</model>
            <mount>Nikon Z</mount><cropfactor>1</cropfactor><calibration>
            <vignetting model="pa" focal="24" aperture="4" distance="10" k1="-0.5"/>
            <vignetting model="pa" focal="50" aperture="4" distance="10" k1="-0.3"/>
            </calibration></lens></lensdatabase>"#,
        )
        .unwrap();
        let embedded = db_lens("Nikkor Z 24-120mm f/4 S");
        assert_eq!(
            (nikkor.lenses[0].min_focal, nikkor.lenses[0].max_focal),
            (embedded.min_focal, embedded.max_focal)
        );
        assert_eq!(nikkor.lenses[0].words, embedded.words);
    }

    fn db_lens(model: &str) -> &'static Lens {
        db().lenses.iter().find(|l| l.model == model).unwrap()
    }

    #[test]
    fn user_profiles_take_priority_over_the_embedded_ones() {
        let user = [Arc::new(IndexedDb::from_xml(USER_XML).unwrap())];
        let sony = info(("Sony", "NEX-7"), ("Sony", "E 16mm F2.8"), 16.0, 2.8);
        let p = profile(&sony, &user).unwrap();
        assert_eq!(p.k_r1_at_photo_corners, [-0.25, 0.0, 0.0]);
        assert!(p.imported);
        assert_eq!(p.lens, "Sony E 16mm f/2.8");
        let p = profile(&sony, &[]).unwrap();
        assert_eq!(p.k_r1_at_photo_corners, [-1.9875, 1.9757, -0.8192]);
        assert!(!p.imported);
        let p = profile(
            &info(
                ("Testmaker", "TC-1"),
                ("Testmaker", "TM 10-100mm f/4"),
                10.0,
                4.0,
            ),
            &user,
        )
        .unwrap();
        assert_eq!(
            (p.k_r1_at_photo_corners, p.imported),
            ([-0.5, 0.1, -0.02], true)
        );
        let p = profile(
            &info(("Sony", "NEX-7"), ("Sony", "E 16mm F2.8"), 16.0, 2.8),
            &[Arc::new(
                IndexedDb::from_xml(
                    r#"<lensdatabase><camera><maker>A</maker><model>B</model>
                <mount>Sony E</mount><cropfactor>1.5</cropfactor></camera></lensdatabase>"#,
                )
                .unwrap(),
            )],
        )
        .unwrap();
        assert!(!p.imported);
    }

    #[test]
    fn invalid_files_are_rejected_with_a_reason() {
        let err = |xml: &str| Db::from_xml(xml).unwrap_err();
        assert!(err("not xml at all").contains("not valid XML"));
        assert!(err("\u{0}\u{1}garbage<<").contains("not valid XML"));
        assert!(err("<lensdatabase><lens>").contains("not valid XML"));
        assert!(err("<svg></svg>").contains("not a lensfun database"));
        assert!(err("<lensdatabase/>").contains("no cameras and no lenses"));
        let bad = |attr: &str| {
            format!(
                r#"<lensdatabase><lens><maker>M</maker><model>L 50mm</model><mount>X</mount>
                <cropfactor>1</cropfactor><calibration><vignetting model="pa" {attr}/>
                </calibration></lens></lensdatabase>"#
            )
        };
        let e = err(&bad(r#"focal="abc" aperture="2" distance="10""#));
        assert!(e.contains("M L 50mm") && e.contains("focal `abc`"), "{e}");
        assert!(err(&bad(r#"focal="50" aperture="0" distance="10""#)).contains("aperture"));
        assert!(err(&bad(r#"focal="50" aperture="2""#)).contains("no distance"));
        assert!(err(&bad(r#"focal="50" aperture="2" distance="10" k1="NaN""#)).contains("k1"));
        assert!(Db::from_xml(&bad(r#"focal="50" aperture="2" distance="10" k1="-0.1""#)).is_ok());

        let with_entity = r#"<!DOCTYPE lensdatabase [<!ENTITY x "boom">]>
            <lensdatabase><camera><maker>&x;</maker><model>M</model><mount>X</mount>
            <cropfactor>1</cropfactor></camera></lensdatabase>"#;
        assert!(
            err(with_entity).contains("entity"),
            "expected entity rejection"
        );
        let with_doctype = r#"<!DOCTYPE lensdatabase SYSTEM "lensfun-database.dtd">
            <lensdatabase><camera><maker>A</maker><model>B</model><mount>X</mount>
            <cropfactor>1</cropfactor></camera></lensdatabase>"#;
        assert!(Db::from_xml(with_doctype).is_ok());
    }
}
