//! Images in Luau (`docs/formats/tool-luau.md`, "bake" and "probe"): the image userdata, the
//! bulk helpers (`prism.blob`, `prism.blur`, `prism.resize`, `prism.histogram`,
//! `prism.min_filter`) and `prism.ml`.
//!
//! Pixels stay in Rust: an [`Image`] is userdata holding `w × h × channels` f32 samples, so a
//! photo doesn't land in the VM's heap. What a bake allocates is counted against
//! [`crate::BAKE_BUFFERS`] instead ([`Budget`]). The helpers and `prism.ml` run in Rust with
//! the bake's clock paused ([`crate::Clock::pause`]): only Luau time counts toward
//! [`crate::BAKE_TIME`].
//!
//! The helpers work while a `probe` or a bake runs ([`Pixels`] is set), `prism.ml` only in a
//! bake ([`BakeState`]; `models` and `input_size` in `bake_size` too). Elsewhere they raise
//! "prism.blob is only available in probe and bake". Methods of an image work whenever.

use crate::Clock;
use mlua::{AnyUserData, Lua, Table, UserData, UserDataMethods, UserDataRef, Value, Variadic};
use prism_core::color::WorkingSpace;
use prism_core::geom::Size;
use prism_core::params::{ParamKind, ParamSpec};
use prism_core::tool::{Blob, BlobData, CpuImage, Ctx};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// Longest side of an image a script makes (`prism.blob`, `prism.resize`).
pub const MAX_SIDE: u32 = 16384;
/// Most bins `prism.histogram` counts into.
const MAX_BINS: usize = 4096;

// ── ML ──────────────────────────────────────────────────────────────

/// What `prism.ml` runs on: the app's installed mask models (`prism-tools` implements it
/// over its `MaskRunner`). Errors become `nil, message` in Luau.
pub trait Ml: Send + Sync {
    /// The installed ids of `kind` this device runs.
    fn models(&self, kind: MlKind) -> Vec<String>;

    /// The subject of `image` (linear RGBA in `working`): one alpha in 0..=1 per pixel,
    /// row-major. Runs `model`, else the model chosen in the app's settings. Fails with
    /// "no subject model installed" when there is none, or when `model` isn't installed.
    fn subject(
        &self,
        image: &CpuImage,
        working: &WorkingSpace,
        quality: MlQuality,
        model: Option<&str>,
    ) -> Result<Vec<f32>, String>;

    /// `coarse` (`coarse_size` alphas) refined along its edge by matting at `image`'s
    /// resolution: one alpha per pixel of `image`. Runs `model`, else the matting file
    /// chosen in the app's settings. Fails with "no matting model installed" when there is
    /// none, or when `model` isn't installed.
    fn matting(
        &self,
        image: &CpuImage,
        working: &WorkingSpace,
        coarse_size: Size,
        coarse: &[f32],
        model: Option<&str>,
    ) -> Result<Vec<f32>, String>;

    /// The subject of `image` as the app's AI mask layers make it: `model` (else the chosen
    /// one) at `quality`, then the refinement set in the app's settings (a second pass over
    /// the subject, matting along its edge). The mask comes at the size that leaves it (the
    /// model's output, the two-pass grid, or `image`'s after matting), as `(size, alphas)`.
    fn refined(
        &self,
        image: &CpuImage,
        working: &WorkingSpace,
        quality: MlQuality,
        model: Option<&str>,
    ) -> Result<(Size, Vec<f32>), String>;

    /// The long edge, in px, of the input `model` (else the chosen one) takes at `quality`,
    /// with `refine` the larger input the app's refinement asks for; `None` when the model
    /// isn't installed.
    fn input_size(&self, quality: MlQuality, model: Option<&str>, refine: bool) -> Option<u32>;
}

/// A kind of model `prism.ml.models` lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MlKind {
    Subject,
    Matting,
}

/// `prism.ml.subject`'s `quality`: which of a model's input sizes it runs at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MlQuality {
    Fast,
    Balanced,
    Best,
}

/// Finds a bake's [`Ml`] in its context (the app's mask models in its tool data); `None`
/// where there are none, and `prism.ml` then has no models.
pub type MlFor = Arc<dyn Fn(&Ctx) -> Option<Arc<dyn Ml>> + Send + Sync>;

// ── memory ──────────────────────────────────────────────────────────

/// Bytes of image data a VM's live images may hold.
pub(crate) struct Budget {
    live: AtomicUsize,
    cap: usize,
}

impl Budget {
    pub(crate) fn new(cap: usize) -> Arc<Self> {
        Arc::new(Self {
            live: AtomicUsize::new(0),
            cap,
        })
    }

    /// Reserves `bytes`, or fails when that would pass the cap.
    fn lease(self: &Arc<Self>, bytes: usize) -> mlua::Result<Lease> {
        let ok = self.live.try_update(Ordering::Relaxed, Ordering::Relaxed, |live| {
            live.checked_add(bytes).filter(|n| *n <= self.cap)
        });
        match ok {
            Ok(_) => Ok(Lease {
                budget: self.clone(),
                bytes,
            }),
            Err(_) => Err(mlua::Error::runtime(format!(
                "images would use more than {} MB",
                self.cap >> 20
            ))),
        }
    }
}

/// An image's share of its VM's [`Budget`], given back when the image is collected.
struct Lease {
    budget: Arc<Budget>,
    bytes: usize,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.budget.live.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

// ── the image ───────────────────────────────────────────────────────

/// How an image is stored when a bake returns it as a blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    /// Values in 0..=1, quantised to 1/255 (masks); a quarter of the size.
    U8,
    /// Any value.
    F32,
}

/// `w × h × channels` f32 samples, row-major with channels interleaved: the bake's input
/// (working-space linear RGBA, [`Format::F32`]), and every image a script makes.
pub(crate) struct Image {
    size: Size,
    channels: usize,
    format: Format,
    data: Vec<f32>,
    /// `None` for the input, which the engine made.
    _lease: Option<Lease>,
}

impl Image {
    /// The bake's input, without a copy.
    pub(crate) fn input(img: CpuImage) -> Self {
        Self {
            size: img.size,
            channels: 4,
            format: Format::F32,
            data: img.data.into_flattened(),
            _lease: None,
        }
    }

    /// A new image of `size × channels` samples made by `fill` (given the zeroed data),
    /// leased from the bake's budget before anything is allocated.
    fn make(
        lua: &Lua,
        size: Size,
        channels: usize,
        format: Format,
        fill: impl FnOnce(&mut Vec<f32>),
    ) -> mlua::Result<Self> {
        let n = size.w as usize * size.h as usize * channels;
        let budget = budget(lua)?;
        // Luau's collector doesn't see the images' data: when the budget runs out, collect the
        // images the script dropped and try again.
        let lease = match budget.lease(n * 4) {
            Ok(l) => l,
            Err(_) => {
                lua.gc_collect()?;
                budget.lease(n * 4)?
            }
        };
        let mut data = vec![0.0; n];
        fill(&mut data);
        Ok(Self {
            size,
            channels,
            format,
            data,
            _lease: Some(lease),
        })
    }

    /// Index of pixel (`x`, `y`)'s first sample; fails outside the image.
    fn at(&self, x: f64, y: f64) -> mlua::Result<usize> {
        let (w, h) = (self.size.w as f64, self.size.h as f64);
        if !(x.fract() == 0.0 && y.fract() == 0.0 && (0.0..w).contains(&x) && (0.0..h).contains(&y)) {
            return Err(mlua::Error::runtime(format!(
                "pixel ({x}, {y}) is outside the {}×{} image",
                self.size.w, self.size.h
            )));
        }
        Ok((y as usize * self.size.w as usize + x as usize) * self.channels)
    }

    fn row_len(&self) -> usize {
        self.size.w as usize * self.channels
    }

    /// A row index, checked.
    fn row(&self, y: f64) -> mlua::Result<usize> {
        self.at(0.0, y).map(|i| i / self.row_len().max(1))
    }

    /// The image as RGBA for the models; it must have 4 channels.
    fn cpu(&self, what: &str) -> mlua::Result<CpuImage> {
        if self.channels != 4 {
            return Err(mlua::Error::runtime(format!(
                "{what}: the image must have 4 channels, not {}",
                self.channels
            )));
        }
        Ok(CpuImage {
            size: self.size,
            data: self.data.as_chunks::<4>().0.to_vec(),
        })
    }

    /// The image as a blob for the edit record.
    pub(crate) fn to_blob(&self) -> Blob {
        Blob {
            width: self.size.w,
            height: self.size.h,
            channels: self.channels as u8,
            data: match self.format {
                Format::U8 => BlobData::u8_from(&self.data),
                Format::F32 => BlobData::F32(self.data.clone()),
            },
        }
    }
}

impl UserData for Image {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("size", |_, img, ()| Ok((img.size.w, img.size.h)));
        m.add_method("channels", |_, img, ()| Ok(img.channels));
        m.add_method("get", |_, img, (x, y): (f64, f64)| {
            let i = img.at(x, y)?;
            Ok(Variadic::from_iter(img.data[i..i + img.channels].iter().map(|v| *v as f64)))
        });
        m.add_method_mut("set", |_, img, (x, y, v): (f64, f64, Variadic<f64>)| {
            let i = img.at(x, y)?;
            if v.len() != img.channels {
                return Err(mlua::Error::runtime(format!(
                    "set: expected {} values, got {}",
                    img.channels,
                    v.len()
                )));
            }
            for (d, s) in img.data[i..i + img.channels].iter_mut().zip(v.iter()) {
                *d = *s as f32;
            }
            Ok(())
        });
        // `for y, row in img:rows()`: each row as a buffer of little-endian f32 samples,
        // channels interleaved (`buffer.readf32(row, (x * channels + c) * 4)`). A copy.
        m.add_function("rows", |lua, ud: AnyUserData| {
            let h = ud.borrow::<Image>()?.size.h;
            let next = AtomicU32::new(0);
            lua.create_function(move |lua, ()| {
                let y = next.fetch_add(1, Ordering::Relaxed);
                if y >= h {
                    return Ok((Value::Nil, Value::Nil));
                }
                let img = ud.borrow::<Image>()?;
                let n = img.row_len();
                let row = &img.data[y as usize * n..(y as usize + 1) * n];
                let bytes: Vec<u8> = row.iter().flat_map(|v| v.to_le_bytes()).collect();
                Ok((Value::Number(y as f64), Value::Buffer(lua.create_buffer(bytes)?)))
            })
        });
        // `img:set_row(y, row)`: row `y` from a buffer laid out as `rows` gives it.
        m.add_method_mut("set_row", |_, img, (y, buf): (f64, mlua::Buffer)| {
            let y = img.row(y)?;
            let n = img.row_len();
            if buf.len() != n * 4 {
                return Err(mlua::Error::runtime(format!(
                    "set_row: the buffer must be {} bytes, not {}",
                    n * 4,
                    buf.len()
                )));
            }
            let bytes = buf.to_vec();
            let row = &mut img.data[y * n..(y + 1) * n];
            for (d, b) in row.iter_mut().zip(bytes.as_chunks::<4>().0) {
                *d = f32::from_le_bytes(*b);
            }
            Ok(())
        });
        m.add_meta_method(mlua::MetaMethod::ToString, |_, img, ()| {
            Ok(format!("image {}×{}×{}", img.size.w, img.size.h, img.channels))
        });
    }
}

// ── the call's state ────────────────────────────────────────────────

/// Set in the VM's app data while a `probe` or `bake` runs: the image helpers work then.
pub(crate) struct Pixels {
    pub working: WorkingSpace,
}

/// What `prism.ml` needs, set in the VM's app data while a bake (or `bake_size`) runs.
pub(crate) struct BakeState {
    pub ml: Option<Arc<dyn Ml>>,
    /// The caller's [`prism_core::tool::BakeCtx::cancel`]: the VM's interrupt stops the
    /// bake once it is set.
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
}

/// The working space of the running `probe` or `bake`; an error elsewhere.
fn pixels(lua: &Lua, what: &str) -> mlua::Result<WorkingSpace> {
    (lua.app_data_ref::<Pixels>())
        .map(|p| p.working)
        .ok_or_else(|| mlua::Error::runtime(format!("{what} is only available in probe and bake")))
}

/// The running bake's models; an error elsewhere.
fn ml_state(lua: &Lua, what: &str) -> mlua::Result<Option<Arc<dyn Ml>>> {
    (lua.app_data_ref::<BakeState>())
        .map(|s| s.ml.clone())
        .ok_or_else(|| mlua::Error::runtime(format!("{what} is only available in bake")))
}

fn budget(lua: &Lua) -> mlua::Result<Arc<Budget>> {
    (lua.app_data_ref::<Arc<Budget>>())
        .map(|b| b.clone())
        .ok_or_else(|| mlua::Error::runtime("no image budget"))
}

/// Runs host work `f` with the VM's clock paused (any hook's, not only a bake's).
pub(crate) fn paused<R>(lua: &Lua, f: impl FnOnce() -> R) -> R {
    match lua.app_data_ref::<Clock>().map(|c| c.clone()) {
        Some(clock) => clock.pause(f),
        None => f(),
    }
}

/// Argument `n` of `what` as an image.
fn image_arg(v: &Value, what: &str, n: usize) -> mlua::Result<UserDataRef<Image>> {
    match v {
        Value::UserData(ud) if ud.is::<Image>() => ud.borrow::<Image>(),
        v => Err(mlua::Error::runtime(format!(
            "{what}: argument {n} must be an image, not {}",
            crate::values::type_of(v)
        ))),
    }
}

/// A whole number in `lo..=hi`, for sizes and counts.
fn count(v: f64, lo: u32, hi: u32, what: &str) -> mlua::Result<u32> {
    if v.fract() != 0.0 || !(lo as f64..=hi as f64).contains(&v) {
        return Err(mlua::Error::runtime(format!("{what} must be a whole number in {lo}..={hi}, not {v}")));
    }
    Ok(v as u32)
}

/// The fields of an options table, checked against `keys`.
fn options(t: Option<Table>, keys: &[&str], what: &str) -> mlua::Result<Vec<Value>> {
    let Some(t) = t else {
        return Ok(vec![Value::Nil; keys.len()]);
    };
    for pair in t.pairs::<Value, Value>() {
        let (k, _) = pair?;
        let ok = matches!(&k, Value::String(s) if keys.iter().any(|key| s.to_str().is_ok_and(|s| &*s == *key)));
        if !ok {
            return Err(mlua::Error::runtime(format!("{what}: unknown option {k:?}")));
        }
    }
    keys.iter().map(|k| t.raw_get(*k)).collect()
}

fn opt_string(v: Value, what: &str) -> mlua::Result<Option<String>> {
    match v {
        Value::Nil => Ok(None),
        Value::String(s) => Ok(Some(s.to_str()?.to_string())),
        v => Err(mlua::Error::runtime(format!("{what} must be a string, not {}", crate::values::type_of(&v)))),
    }
}

// ── prism.* ─────────────────────────────────────────────────────────

/// Adds the image functions to `prism`: `blob`, `blur`, `resize`, `histogram`,
/// `min_filter` and the `ml` table.
pub(crate) fn register(lua: &Lua, prism: &Table) -> mlua::Result<()> {
    prism.raw_set("blob", lua.create_function(blob)?)?;
    prism.raw_set("blur", lua.create_function(blur)?)?;
    prism.raw_set("resize", lua.create_function(resize)?)?;
    prism.raw_set("histogram", lua.create_function(histogram)?)?;
    prism.raw_set("min_filter", lua.create_function(min_filter)?)?;
    let ml = lua.create_table()?;
    ml.raw_set("models", lua.create_function(ml_models)?)?;
    ml.raw_set("subject", lua.create_function(ml_subject)?)?;
    ml.raw_set("matting", lua.create_function(ml_matting)?)?;
    ml.raw_set("input_size", lua.create_function(ml_input_size)?)?;
    ml.set_readonly(true);
    prism.raw_set("ml", ml)?;
    Ok(())
}

/// `prism.blob(w, h, channels, format?)`: a new image of zeros; `format` is `"u8"` (the
/// default) or `"f32"`.
fn blob(lua: &Lua, (w, h, channels, format): (f64, f64, f64, Option<String>)) -> mlua::Result<Value> {
    pixels(lua, "prism.blob")?;
    let size = Size::new(count(w, 1, MAX_SIDE, "width")?, count(h, 1, MAX_SIDE, "height")?);
    let channels = count(channels, 1, 4, "channels")? as usize;
    let format = match format.as_deref() {
        None | Some("u8") => Format::U8,
        Some("f32") => Format::F32,
        Some(f) => return Err(mlua::Error::runtime(format!("prism.blob: format must be \"u8\" or \"f32\", not {f:?}"))),
    };
    let img = paused(lua, || Image::make(lua, size, channels, format, |_| {}))?;
    lua.create_userdata(img).map(Value::UserData)
}

/// `prism.blur(img, sigma)`: a Gaussian blur of `sigma` px (three box blurs), edges
/// clamped; a new image like `img`.
fn blur(lua: &Lua, (src, sigma): (Value, f64)) -> mlua::Result<Value> {
    pixels(lua, "prism.blur")?;
    let src = image_arg(&src, "prism.blur", 1)?;
    if !(0.0..=MAX_SIDE as f64).contains(&sigma) {
        return Err(mlua::Error::runtime(format!("prism.blur: sigma must be in 0..={MAX_SIDE}, not {sigma}")));
    }
    let img = paused(lua, || {
        Image::make(lua, src.size, src.channels, src.format, |out| {
            out.copy_from_slice(&src.data);
            gaussian(out, src.size, src.channels, sigma);
        })
    })?;
    lua.create_userdata(img).map(Value::UserData)
}

/// `prism.resize(img, w, h)`: `img` resampled to `w × h` (bilinear when enlarging, a
/// tent filter as wide as the step when shrinking); a new image like `img`.
fn resize(lua: &Lua, (src, w, h): (Value, f64, f64)) -> mlua::Result<Value> {
    pixels(lua, "prism.resize")?;
    let src = image_arg(&src, "prism.resize", 1)?;
    let to = Size::new(count(w, 1, MAX_SIDE, "width")?, count(h, 1, MAX_SIDE, "height")?);
    let img = paused(lua, || {
        Image::make(lua, to, src.channels, src.format, |out| {
            *out = resample(&src.data, src.size, src.channels, to);
        })
    })?;
    lua.create_userdata(img).map(Value::UserData)
}

/// `prism.histogram(img, channel, bins?)`: counts of channel `channel` (1-based, or
/// `"luma"`: working-space luminance of a 3- or 4-channel image) in `bins` (default 256)
/// equal bins over 0..=1; values outside land in the end bins, NaN in none.
fn histogram(lua: &Lua, (src, channel, bins): (Value, Value, Option<f64>)) -> mlua::Result<Table> {
    let working = pixels(lua, "prism.histogram")?;
    let src = image_arg(&src, "prism.histogram", 1)?;
    let bins = count(bins.unwrap_or(256.0), 1, MAX_BINS as u32, "bins")? as usize;
    let ch = src.channels;
    let weights: [f64; 4] = match &channel {
        Value::String(s) if s.to_str().is_ok_and(|s| &*s == "luma") && ch >= 3 => {
            let y = working.to_xyz().0[1];
            [y[0], y[1], y[2], 0.0]
        }
        Value::Number(c) if c.fract() == 0.0 && (1.0..=ch as f64).contains(c) => {
            std::array::from_fn(|i| (i + 1 == *c as usize) as u32 as f64)
        }
        Value::Integer(c) if (1..=ch as i64).contains(c) => {
            std::array::from_fn(|i| (i as i64 + 1 == *c) as u32 as f64)
        }
        v => {
            return Err(mlua::Error::runtime(format!(
                "prism.histogram: channel must be 1..={ch}{}, not {v:?}",
                if ch >= 3 { " or \"luma\"" } else { "" }
            )));
        }
    };
    let counts = paused(lua, || {
        let mut counts = vec![0u64; bins];
        for px in src.data.chunks_exact(ch) {
            let v: f64 = px.iter().zip(weights).map(|(s, w)| *s as f64 * w).sum();
            if !v.is_nan() {
                counts[((v.clamp(0.0, 1.0) * bins as f64) as usize).min(bins - 1)] += 1;
            }
        }
        counts
    });
    lua.create_sequence_from(counts.into_iter().map(|n| n as f64))
}

/// `prism.min_filter(img, radius)`: each channel's minimum over the `(2 radius + 1)²` square
/// around each pixel, the square cut at the image's edges; NaN samples count as +infinity.
/// A new image like `img`.
fn min_filter(lua: &Lua, (src, radius): (Value, f64)) -> mlua::Result<Value> {
    pixels(lua, "prism.min_filter")?;
    let src = image_arg(&src, "prism.min_filter", 1)?;
    let r = count(radius, 0, MAX_SIDE, "radius")? as usize;
    let img = paused(lua, || {
        Image::make(lua, src.size, src.channels, src.format, |out| {
            out.copy_from_slice(&src.data);
            let (w, h, ch) = (src.size.w as usize, src.size.h as usize, src.channels);
            min_lines(out, h, w, ch, w * ch, ch, r);
            min_lines(out, w, h, w * ch, ch, ch, r);
        })
    })?;
    lua.create_userdata(img).map(Value::UserData)
}

/// `prism.ml.models(kind)`: the installed ids of `"subject"` or `"matting"` models.
fn ml_models(lua: &Lua, kind: String) -> mlua::Result<Table> {
    let ml = ml_state(lua, "prism.ml.models")?;
    let kind = match kind.as_str() {
        "subject" => MlKind::Subject,
        "matting" => MlKind::Matting,
        k => return Err(mlua::Error::runtime(format!("prism.ml.models: kind must be \"subject\" or \"matting\", not {k:?}"))),
    };
    let ids = ml.map(|ml| paused(lua, || ml.models(kind))).unwrap_or_default();
    lua.create_sequence_from(ids)
}

/// An ML call's result: a 1-channel u8 image at `size`, else `nil, message`.
fn ml_result(lua: &Lua, size: Size, r: Result<Vec<f32>, String>) -> mlua::Result<(Value, Option<String>)> {
    let values = match r {
        Ok(v) if v.len() == size.w as usize * size.h as usize => v,
        Ok(v) => return Ok((Value::Nil, Some(format!("the model returned {} values for a {}×{} image", v.len(), size.w, size.h)))),
        Err(e) => return Ok((Value::Nil, Some(e))),
    };
    let img = Image::make(lua, size, 1, Format::U8, |out| *out = values)?;
    Ok((Value::UserData(lua.create_userdata(img)?), None))
}

/// `prism.ml.subject`'s and `prism.ml.input_size`'s options: `{quality = "fast" |
/// "balanced" | "best", model = id, refine = boolean}`.
fn subject_options(opts: Option<Table>, what: &str) -> mlua::Result<(MlQuality, Option<String>, bool)> {
    let [quality, model, refine]: [Value; 3] =
        options(opts, &["quality", "model", "refine"], what)?.try_into().unwrap();
    let quality = match opt_string(quality, "quality")?.as_deref() {
        None | Some("best") => MlQuality::Best,
        Some("balanced") => MlQuality::Balanced,
        Some("fast") => MlQuality::Fast,
        Some(q) => {
            return Err(mlua::Error::runtime(format!(
                "{what}: quality must be \"fast\", \"balanced\" or \"best\", not {q:?}"
            )));
        }
    };
    let refine = match refine {
        Value::Nil => false,
        Value::Boolean(b) => b,
        v => return Err(mlua::Error::runtime(format!("{what}: refine must be a boolean, not {}", crate::values::type_of(&v)))),
    };
    Ok((quality, opt_string(model, "model")?, refine))
}

/// `prism.ml.subject(img, {quality, model, refine})`: the subject's alpha at `img`'s size
/// (with `refine`, at the size the app's refinement leaves it), or `nil, message`.
fn ml_subject(lua: &Lua, (src, opts): (Value, Option<Table>)) -> mlua::Result<(Value, Option<String>)> {
    const WHAT: &str = "prism.ml.subject";
    let ml = ml_state(lua, WHAT)?;
    let working = pixels(lua, WHAT)?;
    let src = image_arg(&src, WHAT, 1)?;
    let (quality, model, refine) = subject_options(opts, WHAT)?;
    let Some(ml) = ml else {
        return Ok((Value::Nil, Some("no subject model installed".into())));
    };
    let image = src.cpu(WHAT)?;
    if refine {
        return match paused(lua, || ml.refined(&image, &working, quality, model.as_deref())) {
            Ok((size, values)) => paused(lua, || ml_result(lua, size, Ok(values))),
            Err(e) => Ok((Value::Nil, Some(e))),
        };
    }
    let r = paused(lua, || ml.subject(&image, &working, quality, model.as_deref()));
    paused(lua, || ml_result(lua, src.size, r))
}

/// `prism.ml.input_size({quality, model, refine})`: the long edge `prism.ml.subject` with
/// these options wants its image at, or nil when the model isn't installed. Works in
/// `bake_size` too.
fn ml_input_size(lua: &Lua, opts: Option<Table>) -> mlua::Result<Option<u32>> {
    const WHAT: &str = "prism.ml.input_size";
    let ml = ml_state(lua, WHAT)?;
    let (quality, model, refine) = subject_options(opts, WHAT)?;
    Ok(ml.and_then(|ml| paused(lua, || ml.input_size(quality, model.as_deref(), refine))))
}

/// `prism.ml.matting(img, coarse, {model = id})`: `coarse` (a 1-channel image) refined
/// along its edge, at `img`'s size, or `nil, message`.
fn ml_matting(lua: &Lua, (src, coarse, opts): (Value, Value, Option<Table>)) -> mlua::Result<(Value, Option<String>)> {
    const WHAT: &str = "prism.ml.matting";
    let ml = ml_state(lua, WHAT)?;
    let working = pixels(lua, WHAT)?;
    let src = image_arg(&src, WHAT, 1)?;
    let coarse = image_arg(&coarse, WHAT, 2)?;
    if coarse.channels != 1 {
        return Err(mlua::Error::runtime(format!("{WHAT}: the coarse mask must have 1 channel, not {}", coarse.channels)));
    }
    let [model]: [Value; 1] = options(opts, &["model"], WHAT)?.try_into().unwrap();
    let model = opt_string(model, "model")?;
    let Some(ml) = ml else {
        return Ok((Value::Nil, Some("no matting model installed".into())));
    };
    let image = src.cpu(WHAT)?;
    let r = paused(lua, || ml.matting(&image, &working, coarse.size, &coarse.data, model.as_deref()));
    paused(lua, || ml_result(lua, src.size, r))
}

// ── what a bake returns ─────────────────────────────────────────────

/// A bake's result, `{name = image}`, as blobs of the tool's `blob` params, sorted by
/// name.
pub(crate) fn blobs_from_lua(specs: &[ParamSpec], v: &Value) -> Result<Vec<(String, Blob)>, String> {
    let Value::Table(t) = v else {
        return Err(format!("bake: expected a table of images, got {}", crate::values::type_of(v)));
    };
    let mut out = Vec::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(|e| e.to_string())?;
        let key = match &k {
            Value::String(s) => s.to_str().map_err(|e| e.to_string())?.to_string(),
            k => return Err(format!("bake: expected param keys, got {}", crate::values::type_of(k))),
        };
        if !specs.iter().any(|s| s.key == key && matches!(s.kind, ParamKind::Blob)) {
            return Err(format!("bake: `{key}` is not a blob param of the tool"));
        }
        let img = image_arg(&v, "bake", 0).map_err(|_| format!("bake: `{key}` must be an image, not {}", crate::values::type_of(&v)))?;
        out.push((key, img.to_blob()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

// ── pixel work ──────────────────────────────────────────────────────

/// Blurs `data` (`size × ch`) in place: three box blurs per axis, which together approach
/// a Gaussian of `sigma` px and cost the same at any `sigma`. Edges are clamped.
fn gaussian(data: &mut [f32], size: Size, ch: usize, sigma: f64) {
    let (w, h) = (size.w as usize, size.h as usize);
    for r in box_radii(sigma) {
        if r == 0 {
            continue;
        }
        // Rows: `h` lines of `w` px, px `ch` apart; then columns.
        box_lines(data, h, w, ch, w * ch, ch, r);
        box_lines(data, w, h, w * ch, ch, ch, r);
    }
}

/// Radii of the three box blurs approaching a Gaussian of `sigma` (widths `2r + 1` whose
/// variances add up to `sigma²`, after W. Wells, "Efficient synthesis of Gaussian filters by
/// cascaded uniform filters", 1986).
fn box_radii(sigma: f64) -> [usize; 3] {
    let n = 3.0;
    let ideal = (12.0 * sigma * sigma / n + 1.0).sqrt();
    let mut lo = ideal.floor() as i64;
    if lo % 2 == 0 {
        lo -= 1;
    }
    let lo = lo.max(1);
    let l = lo as f64;
    let m = ((12.0 * sigma * sigma - n * l * l - 4.0 * n * l - 3.0 * n) / (-4.0 * l - 4.0)).round();
    std::array::from_fn(|i| {
        let width = if (i as f64) < m { lo } else { lo + 2 };
        (width as usize - 1) / 2
    })
}

/// One box blur of radius `r` along `lines` lines of `len` px: line `i`'s px `j`, channel
/// `c`, is at `i * line_step + j * step + c`.
fn box_lines(data: &mut [f32], lines: usize, len: usize, step: usize, line_step: usize, ch: usize, r: usize) {
    let mut line = vec![0.0f32; len];
    let at = |j: i64| j.clamp(0, len as i64 - 1) as usize;
    let k = 1.0 / (2 * r + 1) as f64;
    for i in 0..lines {
        for c in 0..ch {
            let idx = |j: usize| i * line_step + j * step + c;
            for (j, v) in line.iter_mut().enumerate() {
                *v = data[idx(j)];
            }
            let mut acc: f64 = (-(r as i64)..=r as i64).map(|j| line[at(j)] as f64).sum();
            for j in 0..len {
                data[idx(j)] = (acc * k) as f32;
                acc += line[at(j as i64 + r as i64 + 1)] as f64 - line[at(j as i64 - r as i64)] as f64;
            }
        }
    }
}

/// A running minimum of radius `r` along `lines` lines of `len` px, laid out as for
/// [`box_lines`]: each px becomes the least of the px within `r` of it on its line (NaN as
/// +infinity). A monotone queue of candidates, so it costs the same at any `r`.
fn min_lines(data: &mut [f32], lines: usize, len: usize, step: usize, line_step: usize, ch: usize, r: usize) {
    let key = |v: f32| if v.is_nan() { f32::INFINITY } else { v };
    let mut line = vec![0.0f32; len];
    // Indices into `line`, their values increasing from front to back.
    let mut queue = std::collections::VecDeque::with_capacity(len);
    for i in 0..lines {
        for c in 0..ch {
            let idx = |j: usize| i * line_step + j * step + c;
            for (j, v) in line.iter_mut().enumerate() {
                *v = key(data[idx(j)]);
            }
            queue.clear();
            // Px `j` enters when the window of px `j - r` is computed.
            for j in 0..len + r {
                if j < len {
                    while queue.back().is_some_and(|&b: &usize| line[b] >= line[j]) {
                        queue.pop_back();
                    }
                    queue.push_back(j);
                }
                let Some(out) = j.checked_sub(r) else { continue };
                while queue.front().is_some_and(|&f| f + r < out) {
                    queue.pop_front();
                }
                data[idx(out)] = line[queue[0]];
            }
        }
    }
}

/// The source px and weights each of `dst` output px reads along an axis of `src` px: a
/// tent as wide as the step when shrinking (bilinear when enlarging), edges clamped.
fn taps(src: u32, dst: u32) -> Vec<Vec<(usize, f32)>> {
    let scale = src as f64 / dst as f64;
    let s = scale.max(1.0);
    (0..dst)
        .map(|o| {
            let c = (o as f64 + 0.5) * scale - 0.5;
            let lo = (c - s).floor() as i64 + 1;
            let hi = (c + s).ceil() as i64 - 1;
            let mut t: Vec<(usize, f32)> = (lo..=hi)
                .map(|j| (j.clamp(0, src as i64 - 1) as usize, (1.0 - (j as f64 - c).abs() / s) as f32))
                .filter(|(_, w)| *w > 0.0)
                .collect();
            let sum: f32 = t.iter().map(|(_, w)| w).sum();
            t.iter_mut().for_each(|(_, w)| *w /= sum);
            t
        })
        .collect()
}

/// `data` (`size × ch`) resampled to `to`, rows then columns ([`taps`]).
fn resample(data: &[f32], size: Size, ch: usize, to: Size) -> Vec<f32> {
    let (w, h, tw, th) = (size.w as usize, size.h as usize, to.w as usize, to.h as usize);
    let tx = taps(size.w, to.w);
    let mut rows = vec![0.0f32; tw * h * ch];
    for y in 0..h {
        for (x, t) in tx.iter().enumerate() {
            for c in 0..ch {
                rows[(y * tw + x) * ch + c] = t.iter().map(|(j, k)| data[(y * w + j) * ch + c] * k).sum();
            }
        }
    }
    let ty = taps(size.h, to.h);
    let mut out = vec![0.0f32; tw * th * ch];
    for (y, t) in ty.iter().enumerate() {
        for x in 0..tw * ch {
            out[y * tw * ch + x] = t.iter().map(|(j, k)| rows[j * tw * ch + x] * k).sum();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_radii_add_up_to_the_variance() {
        for sigma in [0.0, 0.5, 1.0, 2.5, 10.0, 40.0] {
            let var: f64 = box_radii(sigma).iter().map(|r| ((2 * r + 1).pow(2) - 1) as f64 / 12.0).sum();
            assert!((var - sigma * sigma).abs() <= 1.0 + 0.05 * sigma * sigma, "{sigma}: {var}");
        }
        assert_eq!(box_radii(0.0), [0, 0, 0]);
    }

    #[test]
    fn blur_keeps_the_mean_and_flat_images() {
        let size = Size::new(9, 7);
        let mut flat = vec![0.25; 9 * 7 * 2];
        gaussian(&mut flat, size, 2, 3.0);
        assert!(flat.iter().all(|v| (v - 0.25).abs() < 1e-6));
        // A dot spreads out symmetrically.
        let mut dot = vec![0.0; 9 * 7];
        dot[3 * 9 + 4] = 1.0;
        gaussian(&mut dot, size, 1, 2.0);
        assert!(dot[3 * 9 + 4] < 1.0 && dot[3 * 9 + 4] > dot[3 * 9 + 3]);
        assert!((dot[3 * 9 + 3] - dot[3 * 9 + 5]).abs() < 1e-6);
        assert!((dot[2 * 9 + 4] - dot[4 * 9 + 4]).abs() < 1e-6);
    }

    #[test]
    fn min_lines_matches_a_naive_minimum() {
        let mut seed = 7u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for (w, h, ch, r) in [(1, 1, 1, 0), (1, 1, 1, 3), (7, 5, 2, 1), (9, 4, 1, 4), (5, 6, 3, 20), (16, 3, 1, 2)] {
            let data: Vec<f32> = (0..w * h * ch)
                .map(|_| match next() % 9 {
                    0 => f32::NAN,
                    1 => -0.0,
                    _ => (next() % 100) as f32 / 10.0 - 2.0,
                })
                .collect();
            let mut fast = data.clone();
            min_lines(&mut fast, h, w, ch, w * ch, ch, r);
            min_lines(&mut fast, w, h, w * ch, ch, ch, r);
            let at = |x: usize, y: usize, c: usize| data[(y * w + x) * ch + c];
            for y in 0..h {
                for x in 0..w {
                    for c in 0..ch {
                        let mut m = f32::INFINITY;
                        for yy in y.saturating_sub(r)..(y + r + 1).min(h) {
                            for xx in x.saturating_sub(r)..(x + r + 1).min(w) {
                                let v = at(xx, yy, c);
                                if v < m {
                                    m = v;
                                }
                            }
                        }
                        assert_eq!(fast[(y * w + x) * ch + c], m, "{w}×{h}×{ch} r {r} at {x}, {y}, {c}");
                    }
                }
            }
        }
    }

    #[test]
    fn resample_is_bilinear_up_and_averages_down() {
        // Same size: unchanged.
        let data: Vec<f32> = (0..12).map(|v| v as f32).collect();
        assert_eq!(resample(&data, Size::new(4, 3), 1, Size::new(4, 3)), data);
        // 2 px to 4: bilinear between texel centres, edges clamped.
        let up = resample(&[0.0, 1.0], Size::new(2, 1), 1, Size::new(4, 1));
        assert_eq!(up, vec![0.0, 0.25, 0.75, 1.0]);
        // 4 px to 2: each output is a tent over its pair and their neighbours.
        let down = resample(&[0.0, 0.0, 1.0, 1.0], Size::new(4, 1), 1, Size::new(2, 1));
        assert_eq!(down, vec![0.125, 0.875]);
        // 4 to 1: the mean.
        let one = resample(&[0.0, 1.0, 2.0, 3.0], Size::new(4, 1), 1, Size::new(1, 1));
        assert!((one[0] - 1.5).abs() < 1e-6);
    }
}
