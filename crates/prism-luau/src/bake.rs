use mlua::{AnyUserData, Lua, Table, UserData, UserDataMethods, UserDataRef, Value, Variadic};
use prism_core::color::WorkingSpace;
use prism_core::geom::Size;
use prism_core::host::{
    MattingStage, Ml, MlKind, MlMask, MlQuality, MlRequest, MlRun, MlSetting, MlSettingValue,
    MlSettings, ModelId,
};
use prism_core::params::{ParamKind, ParamSpec};
use prism_core::tool::HostValuesRead;
use prism_core::tool::{Blob, BlobData, CpuImage, Ctx};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

pub const MAX_SIDE: u32 = 16384;
const MAX_BINS: usize = 4096;

pub type MlFor = Arc<dyn Fn(&Ctx) -> Option<Arc<dyn Ml>> + Send + Sync>;

pub(crate) struct Budget {
    live_bytes: AtomicUsize,
    cap_bytes: usize,
}

impl Budget {
    pub(crate) fn new(cap_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            live_bytes: AtomicUsize::new(0),
            cap_bytes,
        })
    }

    fn lease(self: &Arc<Self>, bytes: usize) -> mlua::Result<Lease> {
        let ok = self
            .live_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |live| {
                live.checked_add(bytes).filter(|n| *n <= self.cap_bytes)
            });
        match ok {
            Ok(_) => Ok(Lease {
                budget: self.clone(),
                bytes,
            }),
            Err(_) => Err(mlua::Error::runtime(format!(
                "images would use more than {} MB",
                self.cap_bytes >> 20
            ))),
        }
    }
}

struct Lease {
    budget: Arc<Budget>,
    bytes: usize,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.budget
            .live_bytes
            .fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    U8,
    F32,
}

pub(crate) struct Image {
    size: Size,
    channels: usize,
    format: Format,
    data: Vec<f32>,
    _lease: Option<Lease>,
}

impl Image {
    pub(crate) fn input(img: CpuImage) -> Self {
        Self {
            size: img.size,
            channels: 4,
            format: Format::F32,
            data: img.data.into_flattened(),
            _lease: None,
        }
    }

    fn make(
        lua: &Lua,
        size: Size,
        channels: usize,
        format: Format,
        values: impl FnOnce() -> Vec<f32>,
    ) -> mlua::Result<Self> {
        let n = size.w as usize * size.h as usize * channels;
        let lease = lease_collecting_dropped_images(lua, &budget(lua)?, n * size_of::<f32>())?;
        let data = values();
        assert_eq!(
            data.len(),
            n,
            "an image holds one value per channel of every pixel"
        );
        Ok(Self {
            size,
            channels,
            format,
            data,
            _lease: Some(lease),
        })
    }

    fn at(&self, x: f64, y: f64) -> mlua::Result<usize> {
        let (w, h) = (self.size.w as f64, self.size.h as f64);
        if !(x.fract() == 0.0 && y.fract() == 0.0 && (0.0..w).contains(&x) && (0.0..h).contains(&y))
        {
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

    fn row(&self, y: f64) -> mlua::Result<usize> {
        self.at(0.0, y).map(|i| i / self.row_len().max(1))
    }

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

const _: () = assert!(
    cfg!(target_endian = "little"),
    "a Luau buffer holds little-endian f32s, which are a row's bytes as they lie in memory only on a little-endian target"
);

fn little_endian_bytes(row: &[f32]) -> &[u8] {
    bytemuck::cast_slice(row)
}

impl UserData for Image {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("size", |_, img, ()| Ok((img.size.w, img.size.h)));
        m.add_method("channels", |_, img, ()| Ok(img.channels));
        m.add_method("get", |_, img, (x, y): (f64, f64)| {
            let i = img.at(x, y)?;
            Ok(Variadic::from_iter(
                img.data[i..i + img.channels]
                    .iter()
                    .map(|v| crate::values::luau_number(*v)),
            ))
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
                Ok((
                    Value::Number(y as f64),
                    Value::Buffer(lua.create_buffer(little_endian_bytes(row))?),
                ))
            })
        });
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
            let row = &mut img.data[y * n..(y + 1) * n];
            std::io::Read::read_exact(&mut buf.cursor(), bytemuck::cast_slice_mut(row))
                .map_err(mlua::Error::external)
        });
        m.add_meta_method(mlua::MetaMethod::ToString, |_, img, ()| {
            Ok(format!(
                "image {}×{}×{}",
                img.size.w, img.size.h, img.channels
            ))
        });
    }
}

pub(crate) struct Pixels {
    pub working: WorkingSpace,
}

pub(crate) enum MlAccess {
    Undeclared,
    Declared(Option<Arc<dyn Ml>>),
}

pub(crate) struct BakeState {
    pub ml: MlAccess,
    pub host_reads: HostReadLog,
}

#[derive(Clone, Default)]
pub(crate) struct HostReadLog(Arc<std::sync::Mutex<HostValuesRead>>);

impl HostReadLog {
    fn note(&self, setting: MlSetting, value: MlSettingValue) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note(setting, value);
    }

    fn note_ml_run(&self, run: MlRun) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note_ml_run(run);
    }

    pub(crate) fn reads(&self) -> HostValuesRead {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

fn pixels(lua: &Lua, what: &str) -> mlua::Result<WorkingSpace> {
    (lua.app_data_ref::<Pixels>())
        .map(|p| p.working)
        .ok_or_else(|| mlua::Error::runtime(format!("{what} is only available in probe and bake")))
}

fn ml_state(lua: &Lua, what: &str) -> mlua::Result<Option<Arc<dyn Ml>>> {
    Ok(ml_and_reads(lua, what)?.0)
}

fn ml_and_reads(lua: &Lua, what: &str) -> mlua::Result<(Option<Arc<dyn Ml>>, HostReadLog)> {
    let state = (lua.app_data_ref::<BakeState>())
        .ok_or_else(|| mlua::Error::runtime(format!("{what} is only available in bake")))?;
    match &state.ml {
        MlAccess::Declared(ml) => Ok((ml.clone(), state.host_reads.clone())),
        MlAccess::Undeclared => Err(mlua::Error::runtime(format!(
            "{what}: the tool's [luau] needs does not list `ml`"
        ))),
    }
}

fn read_setting(lua: &Lua, setting: MlSetting, what: &str) -> mlua::Result<MlSettingValue> {
    let (ml, reads) = ml_and_reads(lua, what)?;
    let value = ml
        .map(|ml| ml.settings().value(setting))
        .unwrap_or_else(|| MlSettings::default().value(setting));
    reads.note(setting, value.clone());
    Ok(value)
}

fn budget(lua: &Lua) -> mlua::Result<Arc<Budget>> {
    (lua.app_data_ref::<Arc<Budget>>())
        .map(|b| b.clone())
        .ok_or_else(|| mlua::Error::runtime("no image budget"))
}

fn image_arg(v: &Value, what: &str, n: usize) -> mlua::Result<UserDataRef<Image>> {
    match v {
        Value::UserData(ud) if ud.is::<Image>() => ud.borrow::<Image>(),
        v => Err(mlua::Error::runtime(format!(
            "{what}: argument {n} must be an image, not {}",
            crate::values::type_of(v)
        ))),
    }
}

fn count(v: f64, lo: u32, hi: u32, what: &str) -> mlua::Result<u32> {
    if v.fract() != 0.0 || !(lo as f64..=hi as f64).contains(&v) {
        return Err(mlua::Error::runtime(format!(
            "{what} must be a whole number in {lo}..={hi}, not {v}"
        )));
    }
    Ok(v as u32)
}

fn options(t: Option<Table>, keys: &[&str], what: &str) -> mlua::Result<Vec<Value>> {
    let Some(t) = t else {
        return Ok(vec![Value::Nil; keys.len()]);
    };
    for pair in t.pairs::<Value, Value>() {
        let (k, _) = pair?;
        let ok = matches!(&k, Value::String(s) if keys.iter().any(|key| s.to_str().is_ok_and(|s| &*s == *key)));
        if !ok {
            return Err(mlua::Error::runtime(format!(
                "{what}: unknown option {k:?}"
            )));
        }
    }
    keys.iter().map(|k| t.raw_get(*k)).collect()
}

fn opt_string(v: Value, what: &str) -> mlua::Result<Option<String>> {
    match v {
        Value::Nil => Ok(None),
        Value::String(s) => Ok(Some(s.to_str()?.to_string())),
        v => Err(mlua::Error::runtime(format!(
            "{what} must be a string, not {}",
            crate::values::type_of(&v)
        ))),
    }
}

pub(crate) fn register(lua: &Lua, prism: &Table) -> mlua::Result<()> {
    prism.raw_set("blob", lua.create_function(blob)?)?;
    prism.raw_set("blur", lua.create_function(blur)?)?;
    prism.raw_set("resize", lua.create_function(resize)?)?;
    prism.raw_set("histogram", lua.create_function(histogram)?)?;
    for (name, extreme) in [
        (MIN_FILTER, Extreme::Lowest),
        (MAX_FILTER, Extreme::Highest),
    ] {
        let filter = lua.create_function(move |lua, (src, radius): (Value, f64)| {
            extreme_filter(lua, name, extreme, &src, radius)
        })?;
        prism.raw_set(name, filter)?;
    }
    let ml = lua.create_table()?;
    ml.raw_set("models", lua.create_function(ml_models)?)?;
    ml.raw_set("run", lua.create_function(ml_run)?)?;
    ml.raw_set("input_size", lua.create_function(ml_input_size)?)?;
    ml.raw_set("settings", ml_settings_view(lua)?)?;
    ml.set_readonly(true);
    prism.raw_set("ml", ml)?;
    Ok(())
}

fn blob(
    lua: &Lua,
    (w, h, channels, format): (f64, f64, f64, Option<String>),
) -> mlua::Result<Value> {
    pixels(lua, "prism.blob")?;
    let size = Size::new(
        count(w, 1, MAX_SIDE, "width")?,
        count(h, 1, MAX_SIDE, "height")?,
    );
    let channels = count(channels, 1, 4, "channels")? as usize;
    let format = match format.as_deref() {
        None | Some("u8") => Format::U8,
        Some("f32") => Format::F32,
        Some(f) => {
            return Err(mlua::Error::runtime(format!(
                "prism.blob: format must be \"u8\" or \"f32\", not {f:?}"
            )));
        }
    };
    let n = size.w as usize * size.h as usize * channels;
    let img = Image::make(lua, size, channels, format, || vec![0.0; n])?;
    lua.create_userdata(img).map(Value::UserData)
}

fn blur(lua: &Lua, (src, sigma): (Value, f64)) -> mlua::Result<Value> {
    pixels(lua, "prism.blur")?;
    let src = image_arg(&src, "prism.blur", 1)?;
    if !(0.0..=MAX_SIDE as f64).contains(&sigma) {
        return Err(mlua::Error::runtime(format!(
            "prism.blur: sigma must be in 0..={MAX_SIDE}, not {sigma}"
        )));
    }
    let img = Image::make(lua, src.size, src.channels, src.format, || {
        let mut out = src.data.clone();
        gaussian(&mut out, src.size, src.channels, sigma);
        out
    })?;
    lua.create_userdata(img).map(Value::UserData)
}

fn resize(lua: &Lua, (src, w, h): (Value, f64, f64)) -> mlua::Result<Value> {
    pixels(lua, "prism.resize")?;
    let src = image_arg(&src, "prism.resize", 1)?;
    let to = Size::new(
        count(w, 1, MAX_SIDE, "width")?,
        count(h, 1, MAX_SIDE, "height")?,
    );
    let img = Image::make(lua, to, src.channels, src.format, || {
        resample(&src.data, src.size, src.channels, to)
    })?;
    lua.create_userdata(img).map(Value::UserData)
}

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
    let counts = {
        let mut counts = vec![0u64; bins];
        for px in src.data.chunks_exact(ch) {
            let v: f64 = px.iter().zip(weights).map(|(s, w)| *s as f64 * w).sum();
            if !v.is_nan() {
                counts[((v.clamp(0.0, 1.0) * bins as f64) as usize).min(bins - 1)] += 1;
            }
        }
        counts
    };
    lua.create_sequence_from(counts.into_iter().map(|n| n as f64))
}

const MIN_FILTER: &str = "min_filter";
const MAX_FILTER: &str = "max_filter";

fn extreme_filter(
    lua: &Lua,
    name: &str,
    extreme: Extreme,
    src: &Value,
    radius: f64,
) -> mlua::Result<Value> {
    let name = format!("prism.{name}");
    pixels(lua, &name)?;
    let src = image_arg(src, &name, 1)?;
    let r = count(radius, 0, MAX_SIDE, "radius")? as usize;
    let img = Image::make(lua, src.size, src.channels, src.format, || {
        let mut out = src.data.clone();
        let filter = WindowFilter::Extreme { extreme, radius: r };
        filter_rows_then_columns(&mut out, src.size, src.channels, filter);
        out
    })?;
    lua.create_userdata(img).map(Value::UserData)
}

fn ml_models(lua: &Lua, kind: String) -> mlua::Result<Table> {
    let ml = ml_state(lua, "prism.ml.models")?;
    let kind = match kind.as_str() {
        "subject" => MlKind::Subject,
        "matting" => MlKind::Matting,
        k => {
            return Err(mlua::Error::runtime(format!(
                "prism.ml.models: kind must be \"subject\" or \"matting\", not {k:?}"
            )));
        }
    };
    let ids = ml.map(|ml| ml.models(kind)).unwrap_or_default();
    lua.create_sequence_from(ids.iter().map(ModelId::as_str))
}

fn ml_settings_view(lua: &Lua) -> mlua::Result<Table> {
    const WHAT: &str = "prism.ml.settings";
    let view = lua.create_table()?;
    let mt = lua.create_table()?;
    mt.raw_set(
        "__index",
        lua.create_function(|lua, (_, key): (Table, String)| {
            let setting = (MlSetting::ALL.into_iter().find(|s| s.name() == key))
                .ok_or_else(|| mlua::Error::runtime(format!("{WHAT} has no setting {key:?}")))?;
            match read_setting(lua, setting, WHAT)? {
                MlSettingValue::Flag(on) => Ok(Value::Boolean(on)),
                MlSettingValue::Model(None) => Ok(Value::Nil),
                MlSettingValue::Model(Some(id)) => {
                    Ok(Value::String(lua.create_string(id.as_str())?))
                }
            }
        })?,
    )?;
    mt.raw_set("__metatable", false)?;
    mt.set_readonly(true);
    view.set_metatable(Some(mt))?;
    view.set_readonly(true);
    Ok(view)
}

fn ml_request(lua: &Lua, opts: Option<Table>, what: &str) -> mlua::Result<MlRequest> {
    let [model, quality, second_pass, matting, matting_model]: [Value; 5] =
        options(opts, &crate::host_types::ML_REQUEST.keys(), what)?
            .try_into()
            .unwrap();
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
    let flag = |v: Value, name: &str| match v {
        Value::Nil => Ok(false),
        Value::Boolean(b) => Ok(b),
        v => Err(mlua::Error::runtime(format!(
            "{what}: {name} must be a boolean, not {}",
            crate::values::type_of(&v)
        ))),
    };
    let model = match opt_string(model, "model")? {
        Some(id) => Some(ModelId::new(id)),
        None => {
            read_setting(lua, MlSetting::SubjectModel, what)?;
            None
        }
    };
    let matting_model = opt_string(matting_model, "matting_model")?.map(ModelId::new);
    let matting = flag(matting, "matting")?.then_some(MattingStage {
        preferred: matting_model,
    });
    Ok(MlRequest {
        model,
        quality,
        second_pass: flag(second_pass, "second_pass")?,
        matting,
    })
}

fn ml_run(lua: &Lua, (src, opts): (Value, Option<Table>)) -> mlua::Result<(Value, Option<String>)> {
    const WHAT: &str = "prism.ml.run";
    let (ml, reads) = ml_and_reads(lua, WHAT)?;
    let working = pixels(lua, WHAT)?;
    let src = image_arg(&src, WHAT, 1)?;
    let request = ml_request(lua, opts, WHAT)?;
    let Some(ml) = ml else {
        return Ok((Value::Nil, Some("no subject model installed".into())));
    };
    let image = src.cpu(WHAT)?;
    let chosen = match ml.choose(&request, image.size) {
        Ok(chosen) => chosen,
        Err(e) => return Ok((Value::Nil, Some(e))),
    };
    reads.note_ml_run(MlRun {
        request: request.clone(),
        input: image.size,
        chose: chosen.clone(),
    });
    let mask = match ml.run(&chosen, &request, &image, &working) {
        Ok(mask) => mask,
        Err(e) => return Ok((Value::Nil, Some(e))),
    };
    let MlMask { size, values } = mask;
    if values.len() != size.w as usize * size.h as usize || values.is_empty() {
        let why = format!(
            "the model returned {} values for a {}×{} mask",
            values.len(),
            size.w,
            size.h
        );
        return Ok((Value::Nil, Some(why)));
    }
    let img = Image::make(lua, size, 1, Format::U8, || values)?;
    Ok((Value::UserData(lua.create_userdata(img)?), None))
}

fn ml_input_size(lua: &Lua, opts: Option<Table>) -> mlua::Result<Option<u32>> {
    const WHAT: &str = "prism.ml.input_size";
    let ml = ml_state(lua, WHAT)?;
    let request = ml_request(lua, opts, WHAT)?;
    Ok(ml.and_then(|ml| ml.input_size(&request)))
}

pub(crate) fn blobs_from_lua(
    specs: &[ParamSpec],
    v: &Value,
) -> Result<Vec<(String, Blob)>, String> {
    let Value::Table(t) = v else {
        return Err(format!(
            "bake: expected a table of images, got {}",
            crate::values::type_of(v)
        ));
    };
    let mut out = Vec::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(|e| e.to_string())?;
        let key = match &k {
            Value::String(s) => s.to_str().map_err(|e| e.to_string())?.to_string(),
            k => {
                return Err(format!(
                    "bake: expected param keys, got {}",
                    crate::values::type_of(k)
                ));
            }
        };
        if !specs
            .iter()
            .any(|s| s.key == key && matches!(s.kind, ParamKind::Blob))
        {
            return Err(format!("bake: `{key}` is not a blob param of the tool"));
        }
        let img = image_arg(&v, "bake", 0).map_err(|_| {
            format!(
                "bake: `{key}` must be an image, not {}",
                crate::values::type_of(&v)
            )
        })?;
        out.push((key, img.to_blob()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn lease_collecting_dropped_images(
    lua: &Lua,
    budget: &Arc<Budget>,
    bytes: usize,
) -> mlua::Result<Lease> {
    match budget.lease(bytes) {
        Ok(l) => Ok(l),
        Err(_) => {
            lua.gc_collect()?;
            budget.lease(bytes)
        }
    }
}

fn gaussian(data: &mut [f32], size: Size, ch: usize, sigma: f64) {
    for radius in box_radii(sigma) {
        if radius == 0 {
            continue;
        }
        filter_rows_then_columns(data, size, ch, WindowFilter::Mean { radius });
    }
}

const BOX_BLUR_PASSES: usize = 3;

fn box_radii(sigma: f64) -> [usize; BOX_BLUR_PASSES] {
    let n = BOX_BLUR_PASSES as f64;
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

const VALUES_WORTH_A_THREAD: usize = 1 << 16;

fn workers_for(values: usize, lines: usize) -> usize {
    let workers_with_enough_to_do = (values / VALUES_WORTH_A_THREAD).min(lines);
    if workers_with_enough_to_do <= 1 {
        return 1;
    }
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(workers_with_enough_to_do)
}

fn each_band_on_its_own_thread_unless_there_is_one<T: Send>(
    bands: Vec<T>,
    work: impl Fn(T) + Sync,
) {
    match <[T; 1]>::try_from(bands) {
        Ok([only_band]) => work(only_band),
        Err(bands) => std::thread::scope(|scope| {
            let work = &work;
            for band in bands {
                scope.spawn(move || work(band));
            }
        }),
    }
}

#[derive(Clone, Copy, Debug)]
enum Extreme {
    Lowest,
    Highest,
}

#[derive(Clone, Copy)]
enum WindowFilter {
    Mean { radius: usize },
    Extreme { extreme: Extreme, radius: usize },
}

#[derive(Default)]
struct WindowScratch {
    with_the_ends_repeated: Vec<f32>,
    sums: Vec<f64>,
    extreme_to_block_end: Vec<f32>,
    extreme_from_block_start: Vec<f32>,
}

impl WindowFilter {
    fn along_samples(
        self,
        samples: &[f32],
        lanes: usize,
        scratch: &mut WindowScratch,
        filtered: &mut [f32],
    ) {
        assert_eq!(
            samples.len(),
            filtered.len(),
            "a window filter gives one value for every value it reads"
        );
        assert!(
            lanes > 0 && samples.len().is_multiple_of(lanes),
            "every sample holds one value of each of the {lanes} lanes"
        );
        match self {
            WindowFilter::Mean { radius } => {
                mean_of_each_window(samples, lanes, radius, scratch, filtered)
            }
            WindowFilter::Extreme {
                extreme: Extreme::Lowest,
                radius,
            } => extreme_of_each_window::<Lowest>(samples, lanes, radius, scratch, filtered),
            WindowFilter::Extreme {
                extreme: Extreme::Highest,
                radius,
            } => extreme_of_each_window::<Highest>(samples, lanes, radius, scratch, filtered),
        }
    }
}

fn mean_of_each_window(
    samples: &[f32],
    lanes: usize,
    radius: usize,
    scratch: &mut WindowScratch,
    means: &mut [f32],
) {
    let (first_sample, last_sample) = (&samples[..lanes], &samples[samples.len() - lanes..]);
    let with_the_ends_repeated = &mut scratch.with_the_ends_repeated;
    with_the_ends_repeated.clear();
    (0..radius).for_each(|_| with_the_ends_repeated.extend_from_slice(first_sample));
    with_the_ends_repeated.extend_from_slice(samples);
    (0..=radius).for_each(|_| with_the_ends_repeated.extend_from_slice(last_sample));

    let window = (2 * radius + 1) * lanes;
    let sums = &mut scratch.sums;
    sums.clear();
    sums.extend((0..lanes).map(|lane| {
        (with_the_ends_repeated[lane..window].iter().step_by(lanes))
            .map(|v| *v as f64)
            .sum::<f64>()
    }));
    let share_of_each_sample = 1.0 / (2 * radius + 1) as f64;
    let leaving = with_the_ends_repeated.chunks_exact(lanes);
    let entering = with_the_ends_repeated[window..].chunks_exact(lanes);
    for ((means, entering), leaving) in means.chunks_exact_mut(lanes).zip(entering).zip(leaving) {
        for (((mean, sum), entering), leaving) in (means.iter_mut().zip(sums.iter_mut()))
            .zip(entering)
            .zip(leaving)
        {
            *mean = (*sum * share_of_each_sample) as f32;
            *sum += *entering as f64 - *leaving as f64;
        }
    }
}

trait KeepsOneOfTwo {
    const YIELDS_TO_ANY_VALUE: f32;
    fn of(a: f32, b: f32) -> f32;
}

struct Lowest;

impl KeepsOneOfTwo for Lowest {
    const YIELDS_TO_ANY_VALUE: f32 = f32::INFINITY;

    fn of(a: f32, b: f32) -> f32 {
        if b < a { b } else { a }
    }
}

struct Highest;

impl KeepsOneOfTwo for Highest {
    const YIELDS_TO_ANY_VALUE: f32 = f32::NEG_INFINITY;

    fn of(a: f32, b: f32) -> f32 {
        if b > a { b } else { a }
    }
}

fn extreme_of_each_window<E: KeepsOneOfTwo>(
    samples: &[f32],
    lanes: usize,
    radius: usize,
    scratch: &mut WindowScratch,
    extremes: &mut [f32],
) {
    use std::cell::Cell;
    let nan_yielding = |v: &f32| {
        if v.is_nan() {
            E::YIELDS_TO_ANY_VALUE
        } else {
            *v
        }
    };
    let sample_count = samples.len() / lanes;
    let radius_within_the_line = radius.min(sample_count.saturating_sub(1));
    let outside_the_line = radius_within_the_line * lanes;
    let block = (2 * radius_within_the_line + 1) * lanes;

    let padded = &mut scratch.extreme_from_block_start;
    padded.clear();
    padded.resize(outside_the_line, E::YIELDS_TO_ANY_VALUE);
    padded.extend(samples.iter().map(nan_yielding));
    padded.resize(padded.len() + outside_the_line, E::YIELDS_TO_ANY_VALUE);
    scratch.extreme_to_block_end.clone_from(padded);

    for block in scratch.extreme_to_block_end.chunks_mut(block) {
        let values = Cell::from_mut(block).as_slice_of_cells();
        for (earlier, later) in values.iter().zip(&values[lanes.min(values.len())..]).rev() {
            earlier.set(E::of(earlier.get(), later.get()));
        }
    }
    for block in scratch.extreme_from_block_start.chunks_mut(block) {
        let values = Cell::from_mut(block).as_slice_of_cells();
        for (earlier, later) in values.iter().zip(&values[lanes.min(values.len())..]) {
            later.set(E::of(later.get(), earlier.get()));
        }
    }
    let to_block_end_from_window_start = scratch.extreme_to_block_end.iter();
    let from_block_start_to_window_end = scratch.extreme_from_block_start[block - lanes..].iter();
    for ((extreme, a), b) in (extremes.iter_mut())
        .zip(to_block_end_from_window_start)
        .zip(from_block_start_to_window_end)
    {
        *extreme = E::of(*a, *b);
    }
}

fn filter_rows_then_columns(data: &mut [f32], size: Size, ch: usize, filter: WindowFilter) {
    let (w, h) = (size.w as usize, size.h as usize);
    if w * ch == 0 || h == 0 {
        return;
    }
    filter_along_rows(data, w * ch, ch, filter);
    filter_along_columns(data, w * ch, h, filter);
}

fn filter_along_rows(data: &mut [f32], row_len: usize, ch: usize, filter: WindowFilter) {
    let rows = data.len() / row_len;
    let rows_per_band = rows.div_ceil(workers_for(data.len(), rows));
    let bands = data.chunks_mut(rows_per_band * row_len).collect();
    each_band_on_its_own_thread_unless_there_is_one(bands, |band: &mut [f32]| {
        let mut scratch = WindowScratch::default();
        let mut unfiltered = vec![0.0; row_len];
        for row in band.chunks_mut(row_len) {
            unfiltered.copy_from_slice(row);
            filter.along_samples(&unfiltered, ch, &mut scratch, row);
        }
    });
}

const VALUES_OF_COLUMNS_FILTERED_TOGETHER: usize = 1 << 16;

fn filter_along_columns(data: &mut [f32], row_len: usize, rows: usize, filter: WindowFilter) {
    let columns_per_band = row_len.div_ceil(workers_for(data.len(), row_len));
    let mut bands: Vec<Vec<&mut [f32]>> = Vec::new();
    for row in data.chunks_mut(row_len) {
        for (band, columns_of_the_row) in row.chunks_mut(columns_per_band).enumerate() {
            if bands.len() == band {
                bands.push(Vec::with_capacity(rows));
            }
            bands[band].push(columns_of_the_row);
        }
    }
    each_band_on_its_own_thread_unless_there_is_one(bands, |mut band: Vec<&mut [f32]>| {
        let columns = band
            .first()
            .map_or(0, |columns_of_a_row| columns_of_a_row.len());
        let together = (VALUES_OF_COLUMNS_FILTERED_TOGETHER / rows).clamp(1, columns.max(1));
        let mut scratch = WindowScratch::default();
        let (mut unfiltered, mut filtered) = (Vec::new(), Vec::new());
        for first in (0..columns).step_by(together) {
            let these = first..(first + together).min(columns);
            unfiltered.clear();
            for columns_of_a_row in &band {
                unfiltered.extend_from_slice(&columns_of_a_row[these.clone()]);
            }
            filtered.resize(unfiltered.len(), 0.0);
            filter.along_samples(&unfiltered, these.len(), &mut scratch, &mut filtered);
            for (columns_of_a_row, filtered) in
                band.iter_mut().zip(filtered.chunks_exact(these.len()))
            {
                columns_of_a_row[these.clone()].copy_from_slice(filtered);
            }
        }
    });
}

fn taps(src: u32, dst: u32) -> Vec<Vec<(usize, f32)>> {
    let scale = src as f64 / dst as f64;
    let s = scale.max(1.0);
    (0..dst)
        .map(|o| {
            let c = (o as f64 + 0.5) * scale - 0.5;
            let lo = (c - s).floor() as i64 + 1;
            let hi = (c + s).ceil() as i64 - 1;
            let mut t: Vec<(usize, f32)> = (lo..=hi)
                .map(|j| {
                    (
                        j.clamp(0, src as i64 - 1) as usize,
                        (1.0 - (j as f64 - c).abs() / s) as f32,
                    )
                })
                .filter(|(_, w)| *w > 0.0)
                .collect();
            let sum: f32 = t.iter().map(|(_, w)| w).sum();
            t.iter_mut().for_each(|(_, w)| *w /= sum);
            t
        })
        .collect()
}

fn resample(data: &[f32], size: Size, ch: usize, to: Size) -> Vec<f32> {
    let (w, h, tw, th) = (
        size.w as usize,
        size.h as usize,
        to.w as usize,
        to.h as usize,
    );
    if w == 0 || h == 0 || tw == 0 || th == 0 || ch == 0 {
        return vec![0.0f32; tw * th * ch];
    }
    let tx = taps(size.w, to.w);
    let mut rows = vec![0.0f32; tw * h * ch];
    let band_rows = h.div_ceil(workers_for(rows.len(), h));
    let bands = rows.chunks_mut(band_rows * tw * ch).enumerate().collect();
    each_band_on_its_own_thread_unless_there_is_one(bands, |(band, out): (usize, &mut [f32])| {
        for (dy, out) in out.chunks_mut(tw * ch).enumerate() {
            let y = band * band_rows + dy;
            for (x, t) in tx.iter().enumerate() {
                for c in 0..ch {
                    out[x * ch + c] = t.iter().map(|(j, k)| data[(y * w + j) * ch + c] * k).sum();
                }
            }
        }
    });
    let ty = taps(size.h, to.h);
    let mut out = vec![0.0f32; tw * th * ch];
    let band_rows = th.div_ceil(workers_for(out.len(), th));
    let bands = out.chunks_mut(band_rows * tw * ch).enumerate().collect();
    each_band_on_its_own_thread_unless_there_is_one(bands, |(band, out): (usize, &mut [f32])| {
        for (dy, out) in out.chunks_mut(tw * ch).enumerate() {
            let t = &ty[band * band_rows + dy];
            for (x, o) in out.iter_mut().enumerate() {
                *o = t.iter().map(|(j, k)| rows[j * tw * ch + x] * k).sum();
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_radii_add_up_to_the_variance() {
        for sigma in [0.0, 0.5, 1.0, 2.5, 10.0, 40.0] {
            let var: f64 = box_radii(sigma)
                .iter()
                .map(|r| ((2 * r + 1).pow(2) - 1) as f64 / 12.0)
                .sum();
            assert!(
                (var - sigma * sigma).abs() <= 1.0 + 0.05 * sigma * sigma,
                "{sigma}: {var}"
            );
        }
        assert_eq!(box_radii(0.0), [0, 0, 0]);
    }

    #[test]
    fn blur_keeps_the_mean_and_flat_images() {
        let size = Size::new(9, 7);
        let mut flat = vec![0.25; 9 * 7 * 2];
        gaussian(&mut flat, size, 2, 3.0);
        assert!(flat.iter().all(|v| (v - 0.25).abs() < 1e-6));
        let mut dot = vec![0.0; 9 * 7];
        dot[3 * 9 + 4] = 1.0;
        gaussian(&mut dot, size, 1, 2.0);
        assert!(dot[3 * 9 + 4] < 1.0 && dot[3 * 9 + 4] > dot[3 * 9 + 3]);
        assert!((dot[3 * 9 + 3] - dot[3 * 9 + 5]).abs() < 1e-6);
        assert!((dot[2 * 9 + 4] - dot[4 * 9 + 4]).abs() < 1e-6);
    }

    #[test]
    fn a_min_or_max_filter_matches_a_naive_one_in_every_band_of_rows_and_columns() {
        type Beats = fn(f32, f32) -> bool;
        let filters: [(Extreme, f32, Beats); 2] = [
            (Extreme::Lowest, f32::INFINITY, |v, m| v < m),
            (Extreme::Highest, f32::NEG_INFINITY, |v, m| v > m),
        ];
        let mut seed = 7u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for (w, h, ch, r) in [
            (1, 1, 1, 0),
            (1, 1, 1, 3),
            (7, 5, 2, 1),
            (9, 4, 1, 4),
            (5, 6, 3, 20),
            (16, 3, 1, 2),
            (300, 260, 1, 2),
            (400, 400, 1, 3),
        ] {
            let data: Vec<f32> = (0..w * h * ch)
                .map(|_| match next() % 9 {
                    0 => f32::NAN,
                    1 => -0.0,
                    _ => (next() % 100) as f32 / 10.0 - 2.0,
                })
                .collect();
            let at = |x: usize, y: usize, c: usize| data[(y * w + x) * ch + c];
            for (extreme, over_no_values, beats) in filters {
                let mut fast = data.clone();
                filter_rows_then_columns(
                    &mut fast,
                    Size::new(w as u32, h as u32),
                    ch,
                    WindowFilter::Extreme { extreme, radius: r },
                );
                for y in 0..h {
                    for x in 0..w {
                        for c in 0..ch {
                            let mut m = over_no_values;
                            for yy in y.saturating_sub(r)..(y + r + 1).min(h) {
                                for xx in x.saturating_sub(r)..(x + r + 1).min(w) {
                                    let v = at(xx, yy, c);
                                    if beats(v, m) {
                                        m = v;
                                    }
                                }
                            }
                            assert_eq!(
                                fast[(y * w + x) * ch + c],
                                m,
                                "{extreme:?} {w}×{h}×{ch} r {r} at {x}, {y}, {c}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_box_pass_is_the_mean_of_each_window_with_the_ends_repeated() {
        let mut seed = 5u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for (w, h, ch, r) in [
            (1, 1, 1, 2),
            (7, 5, 2, 1),
            (9, 4, 3, 4),
            (64, 3, 4, 40),
            (300, 260, 1, 2),
            (400, 400, 1, 3),
        ] {
            let data: Vec<f32> = (0..w * h * ch)
                .map(|_| (next() % 100) as f32 / 10.0 - 2.0)
                .collect();
            let mut fast = data.clone();
            let size = Size::new(w as u32, h as u32);
            filter_rows_then_columns(&mut fast, size, ch, WindowFilter::Mean { radius: r });
            let window = -(r as i64)..=r as i64;
            let within = |i: i64, len: usize| i.clamp(0, len as i64 - 1) as usize;
            let mean_along_rows = |x: usize, y: usize, c: usize| {
                let sum: f64 = (window.clone())
                    .map(|d| data[(y * w + within(x as i64 + d, w)) * ch + c] as f64)
                    .sum();
                sum / window.clone().count() as f64
            };
            for y in 0..h {
                for x in 0..w {
                    for c in 0..ch {
                        let sum: f64 = (window.clone())
                            .map(|d| mean_along_rows(x, within(y as i64 + d, h), c) as f32 as f64)
                            .sum();
                        let mean = (sum / window.clone().count() as f64) as f32;
                        let got = fast[(y * w + x) * ch + c];
                        assert!(
                            (got - mean).abs() < 1e-4,
                            "{w}×{h}×{ch} r {r} at {x}, {y}, {c}: {got} for {mean}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn resample_is_bilinear_up_and_averages_down() {
        let data: Vec<f32> = (0..12).map(|v| v as f32).collect();
        assert_eq!(
            resample(&data, Size::new(4, 3), 1, Size::new(4, 3)),
            data,
            "same size: unchanged"
        );
        let up = resample(&[0.0, 1.0], Size::new(2, 1), 1, Size::new(4, 1));
        assert_eq!(
            up,
            vec![0.0, 0.25, 0.75, 1.0],
            "enlarging: bilinear between texel centres, edges clamped"
        );
        let down = resample(&[0.0, 0.0, 1.0, 1.0], Size::new(4, 1), 1, Size::new(2, 1));
        assert_eq!(
            down,
            vec![0.125, 0.875],
            "shrinking: a tent over each pair and its neighbours"
        );
        let one = resample(&[0.0, 1.0, 2.0, 3.0], Size::new(4, 1), 1, Size::new(1, 1));
        assert!((one[0] - 1.5).abs() < 1e-6, "shrinking to 1 px: the mean");
    }
}
