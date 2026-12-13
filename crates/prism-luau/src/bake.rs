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
use std::collections::VecDeque;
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
    prism.raw_set("min_filter", lua.create_function(min_filter)?)?;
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

fn min_filter(lua: &Lua, (src, radius): (Value, f64)) -> mlua::Result<Value> {
    pixels(lua, "prism.min_filter")?;
    let src = image_arg(&src, "prism.min_filter", 1)?;
    let r = count(radius, 0, MAX_SIDE, "radius")? as usize;
    let img = Image::make(lua, src.size, src.channels, src.format, || {
        let mut out = src.data.clone();
        min_filter_both_axes(&mut out, src.size, src.channels, r);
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
    for r in box_radii(sigma) {
        if r == 0 {
            continue;
        }
        filter_lines(data, size, ch, Along::Rows, |line, out, _| {
            box_line(line, r, out)
        });
        filter_lines(data, size, ch, Along::Columns, |line, out, _| {
            box_line(line, r, out)
        });
    }
}

fn min_filter_both_axes(data: &mut [f32], size: Size, ch: usize, r: usize) {
    filter_lines(data, size, ch, Along::Rows, |line, out, candidates| {
        min_line(line, r, candidates, out)
    });
    filter_lines(data, size, ch, Along::Columns, |line, out, candidates| {
        min_line(line, r, candidates, out)
    });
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Along {
    Rows,
    Columns,
}

const VALUES_WORTH_A_THREAD: usize = 1 << 16;

fn workers_for(values: usize, lines: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(values / VALUES_WORTH_A_THREAD)
        .clamp(1, lines.max(1))
}

type LineFilter<'f> = dyn Fn(&[f32], &mut [f32], &mut VecDeque<usize>) + Sync + 'f;

struct LineScratch {
    line: Vec<f32>,
    filtered: Vec<f32>,
    candidates: VecDeque<usize>,
}

impl LineScratch {
    fn of(len: usize) -> Self {
        Self {
            line: vec![0.0; len],
            filtered: vec![0.0; len],
            candidates: VecDeque::with_capacity(len),
        }
    }

    fn filter(&mut self, filter: &LineFilter<'_>) {
        filter(&self.line, &mut self.filtered, &mut self.candidates);
    }
}

fn filter_lines(
    data: &mut [f32],
    size: Size,
    ch: usize,
    along: Along,
    filter: impl Fn(&[f32], &mut [f32], &mut VecDeque<usize>) + Sync,
) {
    let (w, h) = (size.w as usize, size.h as usize);
    let row_len = w * ch;
    if row_len == 0 || h == 0 {
        return;
    }
    let filter: &LineFilter<'_> = &filter;
    match along {
        Along::Rows => {
            let band_rows = h.div_ceil(workers_for(data.len(), h));
            std::thread::scope(|scope| {
                for band in data.chunks_mut(band_rows * row_len) {
                    scope.spawn(move || {
                        let mut s = LineScratch::of(w);
                        for row in band.chunks_mut(row_len) {
                            for c in 0..ch {
                                for (v, px) in s.line.iter_mut().zip(row.chunks(ch)) {
                                    *v = px[c];
                                }
                                s.filter(filter);
                                for (px, v) in row.chunks_mut(ch).zip(&s.filtered) {
                                    px[c] = *v;
                                }
                            }
                        }
                    });
                }
            });
        }
        Along::Columns => {
            let band_px = w.div_ceil(workers_for(data.len(), w));
            let mut bands: Vec<Vec<&mut [f32]>> = Vec::new();
            for row in data.chunks_mut(row_len) {
                for (i, segment) in row.chunks_mut(band_px * ch).enumerate() {
                    if bands.len() == i {
                        bands.push(Vec::with_capacity(h));
                    }
                    bands[i].push(segment);
                }
            }
            std::thread::scope(|scope| {
                for mut band in bands {
                    scope.spawn(move || {
                        let mut s = LineScratch::of(h);
                        let values = band.first().map_or(0, |segment| segment.len());
                        for k in 0..values {
                            for (v, segment) in s.line.iter_mut().zip(band.iter()) {
                                *v = segment[k];
                            }
                            s.filter(filter);
                            for (segment, v) in band.iter_mut().zip(&s.filtered) {
                                segment[k] = *v;
                            }
                        }
                    });
                }
            });
        }
    }
}

fn box_line(line: &[f32], r: usize, out: &mut [f32]) {
    let len = line.len();
    let at = |j: i64| j.clamp(0, len as i64 - 1) as usize;
    let k = 1.0 / (2 * r + 1) as f64;
    let mut acc: f64 = (-(r as i64)..=r as i64).map(|j| line[at(j)] as f64).sum();
    for (j, o) in out.iter_mut().enumerate() {
        *o = (acc * k) as f32;
        acc += line[at(j as i64 + r as i64 + 1)] as f64 - line[at(j as i64 - r as i64)] as f64;
    }
}

fn min_line(line: &[f32], r: usize, increasing_candidates: &mut VecDeque<usize>, out: &mut [f32]) {
    let nan_as_infinity = |v: f32| if v.is_nan() { f32::INFINITY } else { v };
    let len = line.len();
    increasing_candidates.clear();
    for j in 0..len + r {
        if j < len {
            while increasing_candidates
                .back()
                .is_some_and(|&b: &usize| nan_as_infinity(line[b]) >= nan_as_infinity(line[j]))
            {
                increasing_candidates.pop_back();
            }
            increasing_candidates.push_back(j);
        }
        let Some(at) = j.checked_sub(r) else {
            continue;
        };
        while increasing_candidates.front().is_some_and(|&f| f + r < at) {
            increasing_candidates.pop_front();
        }
        out[at] = nan_as_infinity(line[increasing_candidates[0]]);
    }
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
    let tx = taps(size.w, to.w);
    let mut rows = vec![0.0f32; tw * h * ch];
    let band_rows = h.div_ceil(workers_for(rows.len(), h));
    std::thread::scope(|scope| {
        for (band, out) in rows.chunks_mut(band_rows * tw * ch).enumerate() {
            let tx = &tx;
            scope.spawn(move || {
                for (dy, out) in out.chunks_mut(tw * ch).enumerate() {
                    let y = band * band_rows + dy;
                    for (x, t) in tx.iter().enumerate() {
                        for c in 0..ch {
                            out[x * ch + c] =
                                t.iter().map(|(j, k)| data[(y * w + j) * ch + c] * k).sum();
                        }
                    }
                }
            });
        }
    });
    let ty = taps(size.h, to.h);
    let mut out = vec![0.0f32; tw * th * ch];
    let band_rows = th.div_ceil(workers_for(out.len(), th));
    std::thread::scope(|scope| {
        for (band, out) in out.chunks_mut(band_rows * tw * ch).enumerate() {
            let (ty, rows) = (&ty, &rows);
            scope.spawn(move || {
                for (dy, out) in out.chunks_mut(tw * ch).enumerate() {
                    let t = &ty[band * band_rows + dy];
                    for (x, o) in out.iter_mut().enumerate() {
                        *o = t.iter().map(|(j, k)| rows[j * tw * ch + x] * k).sum();
                    }
                }
            });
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
    fn the_min_filter_matches_a_naive_minimum_in_every_band_of_rows_and_columns() {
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
        ] {
            let data: Vec<f32> = (0..w * h * ch)
                .map(|_| match next() % 9 {
                    0 => f32::NAN,
                    1 => -0.0,
                    _ => (next() % 100) as f32 / 10.0 - 2.0,
                })
                .collect();
            let mut fast = data.clone();
            min_filter_both_axes(&mut fast, Size::new(w as u32, h as u32), ch, r);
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
                        assert_eq!(
                            fast[(y * w + x) * ch + c],
                            m,
                            "{w}×{h}×{ch} r {r} at {x}, {y}, {c}"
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
