use crate::LensProfileFor;
use crate::host_types::{
    AS_SHOT, CTX, CtxOnDemand, FRAMING, GAIN_GRID, GRADIENT_STOP, HANDLE, HUE_ZONES, LENGTH, LENS,
    LENS_PROFILE, LENS_WARP, LENS_WARP_PARTS, RECT, SHADING, SHAPE, SHAPE_POINT, STROKE,
    STROKE_EVENT, STROKE_POINT,
};
use mlua::{Lua, Table, Value, Vector};
use prism_core::CameraCalibration;
use prism_core::color::Cct;
use prism_core::geom::{Mat3, Pt, Rect};
use prism_core::host::LensProfile;
use prism_core::io::{GainMap, LensInfo, LensWarp};
use prism_core::params::{
    BlobRef, ColorRamp, Curve, HueZones, HueZonesShape, OptionKey, ParamKind, ParamPath,
    ParamSchema, ParamSpec, ParamValue, ParamWrites, Params, PathSeg, RampStop, RangeVal, Stroke,
    StrokePoint, WheelVal,
};
use prism_core::tool::{
    Ctx, Framing, Handle, HandleShape, Hook, Length, LensWarpParts, Phase, Picked, ProbeValue,
    StrokeEvent,
};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, Weak};

pub(crate) type Conv<T> = Result<T, String>;

fn lua_err(e: mlua::Error) -> String {
    e.to_string()
}

pub(crate) fn params_to_lua(lua: &Lua, specs: &[ParamSpec], p: &Params) -> mlua::Result<Table> {
    entries_to_lua(lua, specs, p.iter())
}

pub(crate) fn entries_to_lua<'p>(
    lua: &Lua,
    specs: &[ParamSpec],
    entries: impl Iterator<Item = (&'p str, &'p ParamValue)>,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    for (key, v) in entries {
        t.raw_set(key, param_to_lua(lua, specs, key, v)?)?;
    }
    Ok(t)
}

fn param_to_lua(lua: &Lua, specs: &[ParamSpec], key: &str, v: &ParamValue) -> mlua::Result<Value> {
    let kind = (specs.iter().find(|s| s.key == key))
        .map(|s| &s.kind)
        .filter(|k| k.accepts(v));
    value_to_lua(lua, kind, v)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShownParams {
    pub(crate) params: Params,
    pub(crate) hidden: Option<String>,
}

impl ShownParams {
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, &ParamValue)> {
        let hidden = self.hidden.as_deref();
        (self.params.iter()).filter(move |(k, _)| Some(*k) != hidden)
    }
}

const PEEKED: &str = "the entry was just peeked";

pub(crate) fn update_params(
    lua: &Lua,
    specs: &[ParamSpec],
    old: &mut ShownParams,
    t: &Table,
    new: ShownParams,
) -> mlua::Result<ParamsTable> {
    if *old == new {
        *old = new;
        return Ok(ParamsTable::Unchanged);
    }
    let mut changed = false;
    let mut write = |key: &str, v: Value| -> mlua::Result<()> {
        if !changed {
            t.set_readonly(false);
            changed = true;
        }
        t.raw_set(key, v)
    };
    let (mut was, mut now) = (old.entries().peekable(), new.entries().peekable());
    let written = loop {
        let step = match (was.peek(), now.peek()) {
            (None, None) => break Ok(()),
            (Some((a, _)), Some((b, _))) if a == b => {
                let ((_, before), (key, after)) =
                    (was.next().expect(PEEKED), now.next().expect(PEEKED));
                match before == after {
                    true => Ok(()),
                    false => param_to_lua(lua, specs, key, after).and_then(|lv| {
                        freeze(&lv);
                        write(key, lv)
                    }),
                }
            }
            (Some((a, _)), Some((b, _))) if a > b => {
                let (key, after) = now.next().expect(PEEKED);
                param_to_lua(lua, specs, key, after).and_then(|lv| {
                    freeze(&lv);
                    write(key, lv)
                })
            }
            (Some(_), _) => {
                let (key, _) = was.next().expect(PEEKED);
                write(key, Value::Nil)
            }
            (None, Some(_)) => {
                let (key, after) = now.next().expect(PEEKED);
                param_to_lua(lua, specs, key, after).and_then(|lv| {
                    freeze(&lv);
                    write(key, lv)
                })
            }
        };
        if step.is_err() {
            break step;
        }
    };
    drop((was, now));
    if changed {
        t.set_readonly(true);
    }
    written?;
    *old = new;
    Ok(if changed {
        ParamsTable::Updated
    } else {
        ParamsTable::Unchanged
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParamsTable {
    Unchanged,
    Updated,
}

pub(crate) fn freeze(v: &Value) {
    if let Value::Table(t) = v
        && !t.is_readonly()
    {
        for (_, x) in t.pairs::<Value, Value>().flatten() {
            freeze(&x);
        }
        t.set_readonly(true);
    }
}

#[derive(Clone, Default)]
pub(crate) struct ReadLog(Arc<std::sync::Mutex<Vec<Option<ParamPath>>>>);

impl ReadLog {
    fn note(&self, read: Option<ParamPath>) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push(read);
    }

    pub(crate) fn reads(&self) -> prism_core::tool::ParamReads {
        let log = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
        match log.into_iter().collect::<Option<Vec<ParamPath>>>() {
            Some(paths) => prism_core::tool::ParamReads::of_paths(paths),
            None => prism_core::tool::ParamReads::Everything,
        }
    }
}

pub(crate) fn recording_reads(
    lua: &Lua,
    specs: &Arc<ParamSchema>,
    params: Table,
    log: &ReadLog,
) -> mlua::Result<Table> {
    view_noting_reads(lua, specs.clone(), params, None, log.clone())
}

fn view_noting_reads(
    lua: &Lua,
    specs: Arc<ParamSchema>,
    table: Table,
    at: Option<ParamPath>,
    log: ReadLog,
) -> mlua::Result<Table> {
    let view = lua.create_table()?;
    let mt = lua.create_table()?;
    let (read, read_at, read_log) = (table.clone(), at.clone(), log.clone());
    mt.raw_set(
        "__index",
        lua.create_function(move |lua, (_, key): (Table, Value)| {
            let value: Value = read.raw_get(key.clone())?;
            let Value::String(name) = &key else {
                read_log.note(read_at.clone());
                return Ok(value);
            };
            let name = name.to_str()?.to_string();
            let path = match &read_at {
                Some(at) => at.clone().field(&name),
                None => ParamPath::key(&name),
            };
            match (&value, specs.kind_at(&path)) {
                (Value::Table(fields), Some(ParamKind::Struct { .. })) => {
                    Ok(Value::Table(view_noting_reads(
                        lua,
                        specs.clone(),
                        fields.clone(),
                        Some(path),
                        read_log.clone(),
                    )?))
                }
                _ => {
                    read_log.note(Some(path));
                    Ok(value)
                }
            }
        })?,
    )?;
    let (all, all_at) = (table.clone(), at);
    mt.raw_set(
        "__iter",
        lua.create_function(move |lua, _: Table| {
            log.note(all_at.clone());
            let next: mlua::Function = lua.globals().raw_get("next")?;
            Ok((next, all.clone()))
        })?,
    )?;
    mt.raw_set(
        "__len",
        lua.create_function(move |_, _: Table| Ok(table.raw_len()))?,
    )?;
    mt.raw_set(
        "__newindex",
        lua.create_function(|_, _: mlua::MultiValue| -> mlua::Result<()> {
            Err(mlua::Error::runtime("params are read-only"))
        })?,
    )?;
    mt.raw_set("__metatable", false)?;
    view.set_metatable(Some(mt))?;
    view.set_readonly(true);
    Ok(view)
}

pub(crate) fn read_only_value(
    lua: &Lua,
    schema: &ParamSchema,
    path: &ParamPath,
    v: Option<&ParamValue>,
) -> mlua::Result<Value> {
    let Some(v) = v else { return Ok(Value::Nil) };
    let value = value_to_lua(lua, schema.kind_at(path), v)?;
    freeze(&value);
    Ok(value)
}

const UNRESOLVED_ENUM_INDEX_FIELD: &str = "unresolved_enum_index";

fn value_to_lua(lua: &Lua, kind: Option<&ParamKind>, v: &ParamValue) -> mlua::Result<Value> {
    use ParamValue as V;
    let num = f32_to_lua;
    Ok(match v {
        V::Float(x) => num(*x),
        V::Int(i) => Value::Number(*i as f64),
        V::Bool(b) => Value::Boolean(*b),
        V::Enum(key) => Value::String(lua.create_string(key.as_str())?),
        V::UnresolvedEnumIndex(index) => record(
            lua,
            &[(UNRESOLVED_ENUM_INDEX_FIELD, Value::Number(*index as f64))],
        )?,
        V::Range(r) => vec3(r.lo, r.hi, r.feather),
        V::Color(c) => vec3(c[0], c[1], c[2]),
        V::Wheel(w) => vec3(w.hue, w.sat, w.lum),
        V::HueZones(z) => HUE_ZONES.build(
            lua,
            [
                Value::String(lua.create_string(z.shape.key())?),
                num(z.angle),
            ],
        )?,
        V::Curve(c) => array(lua, c.points.iter().map(|p| Ok(pt_to_lua(*p))))?,
        V::Gradient(g) => array(
            lua,
            g.stops.iter().map(|s| {
                let [r, g, b] = s.color;
                GRADIENT_STOP.build(lua, [num(s.pos), vec3(r, g, b)])
            }),
        )?,
        V::Matrix3(m) => array(
            lua,
            m.0.iter()
                .map(|row| array(lua, row.iter().map(|x| Ok(Value::Number(*x))))),
        )?,
        V::Point(p) => pt_to_lua(*p),
        V::Rect(r) => rect_to_lua(lua, *r)?,
        V::Strokes(strokes) => array(
            lua,
            strokes.iter().map(|s| {
                let points = points_to_lua(lua, &s.points)?;
                STROKE.build(
                    lua,
                    [
                        points,
                        num(s.radius),
                        num(s.hardness),
                        num(s.flow),
                        Value::Boolean(s.erase),
                    ],
                )
            }),
        )?,
        V::Blob(r) => match r {
            Some(r) => Value::String(lua.create_string(&r.0)?),
            None => Value::Nil,
        },
        V::Lut3d(lut) => match lut {
            Some(lut) => Value::String(lua.create_string(&lut.samples.0)?),
            None => Value::Nil,
        },
        V::Text(s) => Value::String(lua.create_string(s)?),
        V::Struct(m) => {
            let fields = match kind {
                Some(ParamKind::Struct { fields }) => fields.as_slice(),
                _ => &[],
            };
            let t = lua.create_table()?;
            for (key, v) in m {
                let kind = (fields.iter().find(|f| &f.key == key)).map(|f| &f.kind);
                t.raw_set(key.as_str(), value_to_lua(lua, kind, v)?)?;
            }
            Value::Table(t)
        }
        V::List(items) => {
            let item = match kind {
                Some(ParamKind::List { item, .. }) => Some(item.as_ref()),
                _ => None,
            };
            array(lua, items.iter().map(|v| value_to_lua(lua, item, v)))?
        }
    })
}

pub(crate) fn luau_number(x: f32) -> f64 {
    f64::from(x)
}

fn f32_to_lua(x: f32) -> Value {
    Value::Number(luau_number(x))
}

fn record(lua: &Lua, fields: &[(&str, Value)]) -> mlua::Result<Value> {
    let t = lua.create_table_with_capacity(0, fields.len())?;
    for (k, v) in fields {
        t.raw_set(*k, v.clone())?;
    }
    Ok(Value::Table(t))
}

fn array(lua: &Lua, items: impl Iterator<Item = mlua::Result<Value>>) -> mlua::Result<Value> {
    let t = lua.create_table_with_capacity(items.size_hint().0, 0)?;
    for (i, v) in items.enumerate() {
        t.raw_seti(i + 1, v?)?;
    }
    Ok(Value::Table(t))
}

fn vec3(x: f32, y: f32, z: f32) -> Value {
    Value::Vector(Vector::new(x, y, z))
}

pub(crate) fn pt_to_lua(p: Pt) -> Value {
    vec3(p.x, p.y, 0.0)
}

pub(crate) fn rect_to_lua(lua: &Lua, r: Rect) -> mlua::Result<Value> {
    RECT.build(lua, [pt_to_lua(r.min), pt_to_lua(r.max)])
}

pub(crate) fn ctx_to_lua(
    lua: &Lua,
    ctx: &Ctx,
    lens_profiles: &Option<LensProfileFor>,
) -> mlua::Result<Value> {
    let frozen = |v: Value| {
        if let Value::Table(t) = &v {
            t.set_readonly(true);
        }
        v
    };
    let size = vec3(ctx.source_size.w as f32, ctx.source_size.h as f32, 0.0);
    let as_shot = match ctx.as_shot {
        Some(c) => frozen(AS_SHOT.build(lua, [Value::Number(c.kelvin), Value::Number(c.tint)])?),
        None => Value::Nil,
    };
    let v = CTX.build(
        lua,
        [
            f32_to_lua(ctx.scale),
            size,
            frozen(rect_to_lua(lua, ctx.frame)?),
            as_shot,
        ],
    )?;
    if let Value::Table(t) = &v {
        t.set_metatable(Some(on_demand_fields(lua, ctx, lens_profiles.clone())?))?;
    }
    Ok(frozen(v))
}

fn on_demand_fields(lua: &Lua, ctx: &Ctx, lookup: Option<LensProfileFor>) -> mlua::Result<Table> {
    let lens = ctx.lens.as_ref().map(Arc::downgrade);
    let shading = ctx.shading.as_ref().map(Arc::downgrade);
    let warp = ctx.lens_warp.as_ref().map(Arc::downgrade);
    let host = ctx.host.clone();
    let camera = CameraCalibration::of_source(ctx.camera.as_ref());
    let developed_under = ctx.as_shot.unwrap_or(Cct::NEUTRAL);
    let (scale, source_size, frame) = (ctx.scale, ctx.source_size, ctx.frame);
    let profile: OnceLock<Option<LensProfile>> = OnceLock::new();
    let index = lua.create_function(move |lua, (t, key): (Table, Value)| {
        let Value::String(key) = key else {
            return Ok(Value::Nil);
        };
        let lens = || lens.as_ref().and_then(Weak::upgrade);
        let Some(asked) = CtxOnDemand::named(&key.to_str()?) else {
            return Ok(Value::Nil);
        };
        let v = match asked {
            CtxOnDemand::Lens => match lens() {
                Some(l) => lens_to_lua(lua, &l)?,
                None => Value::Nil,
            },
            CtxOnDemand::LensProfile => {
                let Some(lookup) = &lookup else {
                    return Err(mlua::Error::runtime(
                        "ctx.lens_profile: the tool's [luau] needs does not list `lens_profiles`",
                    ));
                };
                let p = profile.get_or_init(|| {
                    let mut c = Ctx::new(scale, source_size, frame);
                    c.lens = Some(lens()?);
                    c.host = host.clone();
                    lookup(&c)
                });
                match p {
                    Some(p) => LENS_PROFILE.build(
                        lua,
                        [
                            Value::String(lua.create_string(&p.lens)?),
                            vec3(p.k[0], p.k[1], p.k[2]),
                            Value::Boolean(p.imported),
                        ],
                    )?,
                    None => Value::Nil,
                }
            }
            CtxOnDemand::Shading => match shading.as_ref().and_then(Weak::upgrade) {
                Some(g) => shading_to_lua(lua, &g)?,
                None => Value::Nil,
            },
            CtxOnDemand::LensWarp => match warp.as_ref().and_then(Weak::upgrade) {
                Some(w) => lens_warp_to_lua(lua, &w)?,
                None => Value::Nil,
            },
            CtxOnDemand::LightThatNeutralises => {
                let camera = camera.clone();
                Value::Function(lua.create_function(move |_, xyz: mlua::Vector| {
                    let xyz = [xyz.x(), xyz.y(), xyz.z()].map(f64::from);
                    let light = camera.light_that_neutralises(developed_under, xyz);
                    Ok((light.map(|l| l.x), light.map(|l| l.y)))
                })?)
            }
        };
        if !v.is_nil() {
            freeze(&v);
            t.set_readonly(false);
            let r = t.raw_set(key, v.clone());
            t.set_readonly(true);
            r?;
        }
        Ok(v)
    })?;
    let mt = lua.create_table_with_capacity(0, 2)?;
    mt.raw_set("__index", index)?;
    mt.raw_set("__metatable", false)?;
    mt.set_readonly(true);
    Ok(mt)
}

fn lens_to_lua(lua: &Lua, l: &LensInfo) -> mlua::Result<Value> {
    let s = |x: &str| lua.create_string(x).map(Value::String);
    let n = |x: Option<f32>| x.map_or(Value::Nil, f32_to_lua);
    LENS.build(
        lua,
        [
            s(&l.camera_make)?,
            s(&l.camera_model)?,
            s(&l.lens_make)?,
            s(&l.lens_model)?,
            n(l.focal_length),
            n(l.f_number),
            n(l.crop_factor),
        ],
    )
}

fn shading_to_lua(lua: &Lua, g: &GainMap) -> mlua::Result<Value> {
    let grids = array(
        lua,
        g.grids().iter().map(|grid| {
            let gains = lua.create_table_with_capacity(grid.gains().len(), 0)?;
            for (i, x) in grid.gains().iter().enumerate() {
                gains.raw_seti(i + 1, f32_to_lua(*x))?;
            }
            let v2 = |a: [f32; 2]| vec3(a[0], a[1], 0.0);
            GAIN_GRID.build(
                lua,
                [
                    vec3(grid.points()[0] as f32, grid.points()[1] as f32, 0.0),
                    v2(grid.origin()),
                    v2(grid.spacing()),
                    Value::Table(gains),
                ],
            )
        }),
    )?;
    SHADING.build(
        lua,
        [vec3(g.period()[0] as f32, g.period()[1] as f32, 0.0), grids],
    )
}

fn lens_warp_to_lua(lua: &Lua, w: &LensWarp) -> mlua::Result<Value> {
    let [cx, cy] = w.centre();
    let ratios = array(
        lua,
        w.ratios()
            .iter()
            .map(|plane| array(lua, plane.iter().map(|x| Ok(f32_to_lua(*x))))),
    )?;
    LENS_WARP.build(lua, [vec3(cx, cy, 0.0), ratios])
}

pub(crate) fn lens_warp_from_lua(v: &Value) -> Conv<LensWarpParts> {
    let [distortion, chromatic_aberration] = fields(v, LENS_WARP_PARTS.keys(), "lens_warp")?;
    let flag = |v: Value, key: &str| match v {
        Value::Nil => Ok(false),
        Value::Boolean(b) => Ok(b),
        v => Err(format!(
            "lens_warp.{key}: expected a boolean, got {}",
            type_of(&v)
        )),
    };
    Ok(LensWarpParts {
        distortion: flag(distortion, "distortion")?,
        chromatic_aberration: flag(chromatic_aberration, "chromatic_aberration")?,
    })
}

pub(crate) fn stroke_to_lua(lua: &Lua, ev: StrokeEvent) -> mlua::Result<Value> {
    let phase = match ev.phase {
        Phase::Begin => "begin",
        Phase::Move => "move",
        Phase::End => "end",
    };
    STROKE_EVENT.build(
        lua,
        [
            Value::String(lua.create_string(phase)?),
            pt_to_lua(ev.at),
            f32_to_lua(ev.pressure),
        ],
    )
}

const DEFAULT_SENTINEL: &str = "prism.default";
const MAX_TABLE_DEPTH: usize = 32;

pub(crate) fn register_writes(lua: &Lua, prism: &Table, schema: &ParamSchema) -> mlua::Result<()> {
    let default = lua.create_table()?;
    default.set_readonly(true);
    lua.set_named_registry_value(DEFAULT_SENTINEL, &default)?;
    prism.raw_set("default", default)?;
    let schema = schema.clone();
    let clamped = lua.create_function(move |_, (dotted, x): (String, f64)| {
        let range = ParamPath::parse(&dotted)
            .ok()
            .and_then(|path| match schema.kind_at(&path) {
                Some(ParamKind::Float { min, max, .. }) => Some((*min as f64, *max as f64)),
                Some(ParamKind::Int { min, max, .. }) => Some((*min as f64, *max as f64)),
                _ => None,
            });
        match range {
            Some((min, max)) if !x.is_nan() => Ok(x.clamp(min, max)),
            Some(_) => Err(mlua::Error::runtime(format!(
                "prism.clamped: `{dotted}`: NaN has no place in a range"
            ))),
            None => Err(mlua::Error::runtime(format!(
                "prism.clamped: `{dotted}` is not a number param"
            ))),
        }
    })?;
    prism.raw_set("clamped", clamped)
}

struct DefaultSentinel(Table);

impl DefaultSentinel {
    fn of(lua: &Lua) -> Conv<Self> {
        lua.named_registry_value(DEFAULT_SENTINEL)
            .map(Self)
            .map_err(lua_err)
    }

    fn is(&self, v: &Value) -> bool {
        matches!(v, Value::Table(t) if *t == self.0)
    }
}

struct DottedWrite {
    path: ParamPath,
    dotted: String,
    value: Value,
}

fn dotted_writes(v: &Value, hook: &str) -> Conv<Vec<DottedWrite>> {
    let t = match v {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(t) => t,
        v => {
            return Err(format!(
                "{hook}: expected a table of writes or nil, got {}",
                type_of(v)
            ));
        }
    };
    let mut out = Vec::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, value) = pair.map_err(lua_err)?;
        let Value::String(written) = &k else {
            return Err(format!(
                "{hook}: a write is keyed by a param path, not a {}",
                type_of(&k)
            ));
        };
        let written = written.to_str().map_err(lua_err)?;
        let path =
            ParamPath::parse(&written).map_err(|e| format!("{hook}: `{}`: {e}", &*written))?;
        let dotted = path.to_string();
        out.push(DottedWrite {
            path,
            dotted,
            value,
        });
    }
    out.sort_by(|a, b| a.dotted.cmp(&b.dotted));
    Ok(out)
}

pub(crate) fn writes_from_lua(
    lua: &Lua,
    schema: &ParamSchema,
    v: &Value,
    old: &Params,
    hook: &str,
) -> Conv<ParamWrites> {
    let writes = dotted_writes(v, hook)?;
    if writes.is_empty() {
        return Ok(ParamWrites::default());
    }
    let sentinel = DefaultSentinel::of(lua)?;
    writes
        .into_iter()
        .map(
            |DottedWrite {
                 path,
                 dotted,
                 value: v,
             }| {
                let kind = schema
                    .kind_at(&path)
                    .ok_or_else(|| format!("{hook}: no parameter at `{dotted}`"))?;
                let value = if sentinel.is(&v) {
                    schema
                        .defaults()
                        .at(&path)
                        .cloned()
                        .unwrap_or_else(|| kind.default_value())
                } else {
                    value_from_lua(kind, v, &dotted, old.at(&path), Conversion::Write)
                        .map_err(|e| format!("{hook}: {e}"))?
                };
                Ok((path, value))
            },
        )
        .collect()
}

pub(crate) fn migrated_params_from_lua(
    schema: &ParamSchema,
    t: &Table,
    old: &Params,
) -> Conv<Params> {
    let mut out = Vec::with_capacity(schema.len());
    for s in schema.iter() {
        let v: Value = t.raw_get(s.key.as_str()).map_err(lua_err)?;
        let was = old.at(&ParamPath::key(&s.key));
        out.push((
            s.key.clone(),
            value_from_lua(&s.kind, v, &s.key, was, Conversion::Migrated)?,
        ));
    }
    schema.migrated_params_from(out).map_err(|e| e.to_string())
}

#[derive(Default)]
pub(crate) struct Migrations(BTreeMap<u32, mlua::Function>);

impl Migrations {
    pub(crate) fn from_lua(v: &Value) -> Result<Self, String> {
        let bad = || {
            "tool.luau: `migrate` is a table of steps, each a function keyed by the version it starts from".to_string()
        };
        let Value::Table(t) = v else {
            return Err(bad());
        };
        let mut steps = BTreeMap::new();
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = pair.map_err(|e| format!("tool.luau: {e}"))?;
            let from = match k {
                Value::Integer(i) => u32::try_from(i).ok(),
                Value::Number(x) if x.fract() == 0.0 => u32::try_from(x as i64).ok(),
                _ => None,
            };
            match (from, v) {
                (Some(from), Value::Function(f)) if from >= 1 => steps.insert(from, f),
                _ => return Err(bad()),
            };
        }
        Ok(Self(steps))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn steps_from(&self) -> std::collections::BTreeSet<u32> {
        self.0.keys().copied().collect()
    }

    pub(crate) fn run(&self, lua: &Lua, from: u32, tree: &Table) -> mlua::Result<()> {
        for (version, step) in self.0.range(from..) {
            let view =
                deep_copy(lua, &Value::Table(tree.clone()), 0).map_err(mlua::Error::runtime)?;
            freeze(&view);
            let writes = step.call::<Value>(view)?;
            write_raw(lua, tree, &writes, &format!("migrate[{version}]"))
                .map_err(mlua::Error::runtime)?;
        }
        Ok(())
    }
}

fn write_raw(lua: &Lua, tree: &Table, writes: &Value, step: &str) -> Conv<()> {
    let writes = dotted_writes(writes, step)?;
    for (i, DottedWrite { path: a, .. }) in writes.iter().enumerate() {
        if let Some(DottedWrite { path: b, .. }) = writes[i + 1..]
            .iter()
            .find(|w| a.is_under(&w.path) || w.path.is_under(a))
        {
            return Err(format!(
                "{step}: `{a}` and `{b}` are written together, but one holds the other"
            ));
        }
    }
    let sentinel = DefaultSentinel::of(lua)?;
    for DottedWrite { path, value: v, .. } in writes {
        let key_of = |seg: &PathSeg| match seg {
            PathSeg::Key(k) => {
                Value::String(lua.create_string(k).expect("a key string fits in memory"))
            }
            PathSeg::Index(i) => Value::Integer(*i as i64 + 1),
        };
        let (last, parents) = path
            .segments()
            .split_last()
            .expect("a param path has a segment");
        let mut at = tree.clone();
        for (depth, seg) in parents.iter().enumerate() {
            match at.raw_get::<Value>(key_of(seg)).map_err(lua_err)? {
                Value::Table(t) => at = t,
                _ => {
                    let dotted = path.to_string();
                    let missing: Vec<&str> = dotted.split('.').take(depth + 1).collect();
                    let missing = missing.join(".");
                    return Err(format!(
                        "{step}: `{path}`: `{missing}` is not a table to write into"
                    ));
                }
            }
        }
        let value = match sentinel.is(&v) {
            true => Value::Nil,
            false => deep_copy(lua, &v, 0)?,
        };
        at.raw_set(key_of(last), value).map_err(lua_err)?;
    }
    Ok(())
}

fn deep_copy(lua: &Lua, v: &Value, depth: usize) -> Conv<Value> {
    let Value::Table(t) = v else {
        return Ok(v.clone());
    };
    if depth > MAX_TABLE_DEPTH {
        return Err(format!("tables nested deeper than {MAX_TABLE_DEPTH}"));
    }
    let copy = lua.create_table().map_err(lua_err)?;
    for pair in t.pairs::<Value, Value>() {
        let (k, x) = pair.map_err(lua_err)?;
        copy.raw_set(k, deep_copy(lua, &x, depth + 1)?)
            .map_err(lua_err)?;
    }
    Ok(Value::Table(copy))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Conversion {
    Write,
    Migrated,
}

fn value_from_lua(
    kind: &ParamKind,
    v: Value,
    path: &str,
    old: Option<&ParamValue>,
    conversion: Conversion,
) -> Conv<ParamValue> {
    use ParamKind as K;
    use ParamValue as V;
    if let K::Blob | K::Lut3d = kind {
        let new = match v {
            Value::Nil => None,
            Value::String(s) => Some(BlobRef(s.to_str().map_err(lua_err)?.to_string())),
            _ => return Err(format!("{path}: expected a blob name or nil")),
        };
        let was = match old {
            Some(V::Blob(r)) => r.as_ref(),
            Some(V::Lut3d(lut)) => lut.as_ref().map(|lut| &lut.samples),
            _ => None,
        };
        if new.as_ref() != was {
            return Err(format!("{path}: blob params are read-only"));
        }
        return Ok(old.cloned().unwrap_or_else(|| kind.default_value()));
    }
    if v.is_nil() {
        return match conversion {
            Conversion::Migrated => Ok(kind.default_value()),
            Conversion::Write => Err(format!("{path}: missing")),
        };
    }
    Ok(match kind {
        K::Float { .. } => V::Float(float(&v, path)?),
        K::Int { .. } => {
            let x = num(&v, path)?;
            if x.fract() != 0.0 || x < i32::MIN as f64 || x > i32::MAX as f64 {
                return Err(format!("{path}: expected an integer, got {x}"));
            }
            V::Int(x as i32)
        }
        K::Bool { .. } => match v {
            Value::Boolean(b) => V::Bool(b),
            _ => return Err(format!("{path}: expected a boolean")),
        },
        K::Enum { .. } if matches!(v, Value::Table(_)) => {
            let [index] = fields(&v, [UNRESOLVED_ENUM_INDEX_FIELD], path)?;
            let index = num(&index, path)?;
            if index.fract() != 0.0 || !(0.0..=u32::MAX as f64).contains(&index) {
                return Err(format!("{path}: {index} is not an unresolved enum index"));
            }
            V::UnresolvedEnumIndex(index as u32)
        }
        K::Enum { options, .. } => {
            let key = OptionKey::new(&string(&v, path)?);
            if prism_core::params::option_index(options, &key).is_none() {
                let keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
                return Err(format!("{path}: `{key}` is not one of {}", keys.join(", ")));
            }
            V::Enum(key)
        }
        K::Range { .. } => {
            let [lo, hi, feather] = vec3_from_lua(&v, path)?;
            V::Range(RangeVal { lo, hi, feather })
        }
        K::Color { .. } => V::Color(vec3_from_lua(&v, path)?),
        K::Wheel { .. } => {
            let [hue, sat, lum] = vec3_from_lua(&v, path)?;
            V::Wheel(WheelVal { hue, sat, lum })
        }
        K::HueZones { .. } => {
            let [shape, angle] = fields(&v, HUE_ZONES.keys(), path)?;
            let key = string(&shape, &format!("{path}.shape"))?;
            let shape = HueZonesShape::from_key(&key)
                .ok_or_else(|| format!("{path}.shape: `{key}` is not a shape of hue zones"))?;
            let angle = float(&angle, &format!("{path}.angle"))?;
            V::HueZones(HueZones { shape, angle })
        }
        K::Curve { .. } => V::Curve(Curve {
            points: items(&v, path)?
                .iter()
                .enumerate()
                .map(|(i, p)| pt_from_lua(p, &format!("{path}.{i}")))
                .collect::<Conv<_>>()?,
        }),
        K::Gradient { .. } => V::Gradient(ColorRamp {
            stops: items(&v, path)?
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let path = format!("{path}.{i}");
                    let [pos, c] = fields(s, GRADIENT_STOP.keys(), &path)?;
                    Ok(RampStop {
                        pos: float(&pos, &format!("{path}.pos"))?,
                        color: vec3_from_lua(&c, &format!("{path}.color"))?,
                    })
                })
                .collect::<Conv<_>>()?,
        }),
        K::Matrix3 { .. } => {
            let rows = items(&v, path)?;
            let mut m = [[0.0; 3]; 3];
            if rows.len() != 3 {
                return Err(format!("{path}: expected 3 rows"));
            }
            for (r, row) in rows.iter().enumerate() {
                let cols = items(row, &format!("{path}.{r}"))?;
                if cols.len() != 3 {
                    return Err(format!("{path}.{r}: expected 3 numbers"));
                }
                for (c, x) in cols.iter().enumerate() {
                    m[r][c] = num(x, &format!("{path}.{r}.{c}"))?;
                }
            }
            V::Matrix3(Mat3(m))
        }
        K::Point { .. } => V::Point(pt_from_lua(&v, path)?),
        K::Rect { .. } => V::Rect(rect_from_lua(&v, path)?),
        K::Strokes => V::Strokes(
            items(&v, path)?
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    stroke_from_lua(s, &format!("{path}.{i}")).map(prism_core::shared::Shared::new)
                })
                .collect::<Conv<_>>()?,
        ),
        K::Text { .. } => V::Text(string(&v, path)?),
        K::Struct { fields: specs } => {
            let Value::Table(t) = &v else {
                return Err(format!("{path}: expected a table"));
            };
            if conversion == Conversion::Write {
                let keys: Vec<&str> = specs.iter().map(|f| f.key.as_str()).collect();
                only_keys(t, &keys, path, "field")?;
            }
            let old = match old {
                Some(V::Struct(m)) => Some(m),
                _ => None,
            };
            let mut out = BTreeMap::new();
            for f in specs {
                let fv: Value = t.raw_get(f.key.as_str()).map_err(lua_err)?;
                let was = old.and_then(|m| m.get(&f.key));
                out.insert(
                    f.key.clone(),
                    value_from_lua(&f.kind, fv, &format!("{path}.{}", f.key), was, conversion)?,
                );
            }
            V::Struct(out)
        }
        K::List { item, .. } => {
            let old = match old {
                Some(V::List(l)) => l.as_slice(),
                _ => &[],
            };
            V::List(
                items(&v, path)?
                    .into_iter()
                    .enumerate()
                    .map(|(i, iv)| {
                        value_from_lua(item, iv, &format!("{path}.{i}"), old.get(i), conversion)
                    })
                    .collect::<Conv<_>>()?,
            )
        }
        K::Blob | K::Lut3d => unreachable!("handled above"),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum StrokeAdd {
    Stroke(Stroke),
    Point(StrokePoint),
}

pub(crate) fn stroke_add_from_lua(v: &Value) -> Conv<Option<StrokeAdd>> {
    const WHAT: &str = "stroke";
    let Value::Table(t) = v else {
        return match v {
            Value::Nil => Ok(None),
            v => Err(format!(
                "{WHAT}: expected a stroke, a point or nil, got {}",
                type_of(v)
            )),
        };
    };
    if t.contains_key("points").map_err(lua_err)? {
        return stroke_from_lua(v, WHAT).map(|s| Some(StrokeAdd::Stroke(s)));
    }
    let [at, pressure] = fields(v, STROKE_POINT.keys(), WHAT)?;
    Ok(Some(StrokeAdd::Point(StrokePoint {
        at: pt_from_lua(&at, &format!("{WHAT}.at"))?,
        pressure: float(&pressure, &format!("{WHAT}.pressure"))?,
    })))
}

fn stroke_from_lua(v: &Value, path: &str) -> Conv<Stroke> {
    let [points, radius, hardness, flow, erase] = fields(v, STROKE.keys(), path)?;
    let points = match points_from_lua(&points) {
        Some(points) => points,
        None => items(&points, &format!("{path}.points"))?
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let path = format!("{path}.points.{i}");
                let [at, pressure] = fields(p, STROKE_POINT.keys(), &path)?;
                Ok(StrokePoint {
                    at: pt_from_lua(&at, &format!("{path}.at"))?,
                    pressure: float(&pressure, &format!("{path}.pressure"))?,
                })
            })
            .collect::<Conv<_>>()?,
    };
    Ok(Stroke {
        points,
        radius: float(&radius, &format!("{path}.radius"))?,
        hardness: float(&hardness, &format!("{path}.hardness"))?,
        flow: float(&flow, &format!("{path}.flow"))?,
        erase: match erase {
            Value::Boolean(b) => b,
            _ => return Err(format!("{path}.erase: expected a boolean")),
        },
    })
}

const POINTS_LUAU: &str = r#"
local create, readf32, writef32, len = buffer.create, buffer.readf32, buffer.writef32, buffer.len
local new, typeof, next, rawget, rawlen = table.create, typeof, next, rawget, rawlen

-- The buffer's points as `{at, pressure}` tables.
local function unpack(b: buffer): { any }
	local n = len(b) // 12
	local points = new(n)
	for i = 0, n - 1 do
		local o = i * 12
		points[i + 1] = {
			at = vector.create(readf32(b, o), readf32(b, o + 4), 0),
			pressure = readf32(b, o + 8),
		}
	end
	return points
end

-- The points as a buffer, or nil unless `points` is an array of `{at = vector, pressure =
-- number}` with no other keys (Rust then reads them the long way, for the error).
local function pack(points: any): buffer?
	if typeof(points) ~= "table" then
		return nil
	end
	local n = rawlen(points)
	local b = create(n * 12)
	local count = 0
	for k, p in next, points do
		count += 1
		if typeof(k) ~= "number" or k < 1 or k > n or k % 1 ~= 0 or typeof(p) ~= "table" then
			return nil
		end
		local at, pressure = rawget(p, "at"), rawget(p, "pressure")
		if typeof(at) ~= "vector" or typeof(pressure) ~= "number" then
			return nil
		end
		local keys = 0
		for _ in next, p do
			keys += 1
		end
		if keys ~= 2 then
			return nil
		end
		local o = (k - 1) * 12
		writef32(b, o, at.x)
		writef32(b, o + 4, at.y)
		writef32(b, o + 8, pressure)
	end
	return if count == n then b else nil
end

return unpack, pack
"#;

pub(crate) fn register_points(lua: &Lua) -> mlua::Result<()> {
    let (unpack, pack): (mlua::Function, mlua::Function) =
        lua.load(POINTS_LUAU).set_name("=prism.points").call(())?;
    lua.set_named_registry_value("prism.unpack_points", unpack)?;
    lua.set_named_registry_value("prism.pack_points", pack)
}

fn points_to_lua(lua: &Lua, points: &[StrokePoint]) -> mlua::Result<Value> {
    let bytes: Vec<u8> = points
        .iter()
        .flat_map(|p| [p.at.x, p.at.y, p.pressure])
        .flat_map(f32::to_le_bytes)
        .collect();
    let unpack: mlua::Function = lua.named_registry_value("prism.unpack_points")?;
    unpack.call(lua.create_buffer(bytes)?)
}

fn points_from_lua(v: &Value) -> Option<Vec<StrokePoint>> {
    let Value::Table(t) = v else { return None };
    let lua = t.weak_lua().try_upgrade()?;
    let pack: mlua::Function = lua.named_registry_value("prism.pack_points").ok()?;
    let bytes = pack.call::<Option<mlua::Buffer>>(t).ok()??.to_vec();
    let f = |c: &[u8]| f32::from_le_bytes(c.try_into().unwrap());
    let (triples, _) = bytes.as_chunks::<12>();
    (triples.iter())
        .map(|c| {
            let [x, y, pressure] = [f(&c[..4]), f(&c[4..8]), f(&c[8..])];
            (x.is_finite() && y.is_finite() && pressure.is_finite()).then(|| StrokePoint {
                at: Pt::new(x, y),
                pressure,
            })
        })
        .collect()
}

fn vector(v: &Value, n: usize, path: &str) -> Conv<[f32; 3]> {
    let Value::Vector(v) = v else {
        return Err(format!("{path}: expected a vector, got {}", type_of(v)));
    };
    let c = [v.x(), v.y(), v.z()];
    for (x, name) in c.iter().zip(["x", "y", "z"]).take(n) {
        if !x.is_finite() {
            return Err(format!("{path}.{name}: expected a finite number"));
        }
    }
    Ok(c)
}

fn vec3_from_lua(v: &Value, path: &str) -> Conv<[f32; 3]> {
    vector(v, 3, path)
}

pub(crate) fn pt_from_lua(v: &Value, path: &str) -> Conv<Pt> {
    let [x, y, _] = vector(v, 2, path)?;
    Ok(Pt::new(x, y))
}

pub(crate) fn rect_from_lua(v: &Value, path: &str) -> Conv<Rect> {
    let [min, max] = fields(v, RECT.keys(), path)?;
    Ok(Rect::new(
        pt_from_lua(&min, &format!("{path}.min"))?,
        pt_from_lua(&max, &format!("{path}.max"))?,
    ))
}

pub(crate) fn handles_from_lua(v: &Value) -> Conv<Vec<Handle>> {
    (items(v, "handles")?.iter().enumerate())
        .map(|(i, h)| {
            let path = format!("handles.{i}");
            let [id, at, shape] = fields(h, HANDLE.keys(), &path)?;
            Ok(Handle {
                id: string(&id, &format!("{path}.id"))?,
                at: pt_from_lua(&at, &format!("{path}.at"))?,
                shape: shape_from_lua(&shape, &format!("{path}.shape"))?,
            })
        })
        .collect()
}

pub(crate) fn framings_from_lua(v: &Value) -> Conv<std::collections::HashMap<String, Framing>> {
    let Value::Table(t) = v else {
        return Err(format!(
            "framings: expected a table of option keys to framings, got {}",
            type_of(v)
        ));
    };
    let mut out = std::collections::HashMap::new();
    for pair in t.clone().pairs::<Value, Value>() {
        let (key, framing) = pair.map_err(|e| e.to_string())?;
        let key = string(&key, "framings")?;
        let path = format!("framings.{key}");
        let [width_over_height, landscape] = fields(&framing, FRAMING.keys(), &path)?;
        let width_over_height = match width_over_height {
            Value::Nil => None,
            r => Some(num(&r, &format!("{path}.width_over_height"))? as f32)
                .filter(|r| r.is_finite() && *r > 0.0),
        };
        let landscape = match landscape {
            Value::Boolean(b) => b,
            v => {
                return Err(format!(
                    "{path}.landscape: expected a boolean, got {}",
                    type_of(&v)
                ));
            }
        };
        out.insert(
            key,
            Framing {
                width_over_height,
                landscape,
            },
        );
    }
    Ok(out)
}

fn shape_from_lua(v: &Value, path: &str) -> Conv<HandleShape> {
    if let Value::String(s) = v
        && s.to_str().is_ok_and(|s| s == SHAPE_POINT)
    {
        return Ok(HandleShape::Point);
    }
    let [line, ellipse, rect] = fields(v, SHAPE.keys(), path).map_err(|_| {
        format!("{path}: expected \"point\", {{line = …}}, {{ellipse = …}} or {{rect = …}}")
    })?;
    match (line, ellipse, rect) {
        (l, Value::Nil, Value::Nil) if !l.is_nil() => {
            Ok(HandleShape::Line(pt_from_lua(&l, &format!("{path}.line"))?))
        }
        (Value::Nil, e, Value::Nil) if !e.is_nil() => {
            let [rx, ry, angle] = vec3_from_lua(&e, &format!("{path}.ellipse"))?;
            Ok(HandleShape::Ellipse { rx, ry, angle })
        }
        (Value::Nil, Value::Nil, r) if !r.is_nil() => Ok(HandleShape::Rect(rect_from_lua(
            &r,
            &format!("{path}.rect"),
        )?)),
        _ => Err(format!(
            "{path}: expected exactly one of line, ellipse or rect"
        )),
    }
}

pub(crate) fn length_from_lua(v: &Value, path: &str) -> Conv<Length> {
    let [render_px, source_px] = LENGTH.keys();
    let one_unit =
        || format!("{path}: a length has exactly one unit, `{render_px}` or `{source_px}`");
    let Value::Table(t) = v else {
        return Err(format!(
            "{path}: expected a length, `{{ {render_px} = n }}` or `{{ {source_px} = n }}`, got {}",
            type_of(v)
        ));
    };
    let field = |unit: &str| -> Conv<Option<f32>> {
        match t.raw_get::<Value>(unit).map_err(|e| e.to_string())? {
            Value::Nil => Ok(None),
            n => {
                let x = num(&n, &format!("{path}.{unit}"))? as f32;
                if !x.is_finite() || x < 0.0 {
                    return Err(format!(
                        "{path}.{unit}: expected a finite length of at least 0, got {x}"
                    ));
                }
                Ok(Some(x))
            }
        }
    };
    if t.pairs::<Value, Value>().count() != 1 {
        return Err(one_unit());
    }
    match (field(render_px)?, field(source_px)?) {
        (Some(px), None) => Ok(Length::RenderPx(px)),
        (None, Some(px)) => Ok(Length::SourcePx(px)),
        _ => Err(one_unit()),
    }
}

pub(crate) fn count_from_lua(v: &Value, path: &str) -> Conv<u32> {
    let x = num(v, path)?;
    if x.fract() != 0.0 || x < 0.0 || x > u32::MAX as f64 {
        return Err(format!("{path}: expected a non-negative integer, got {x}"));
    }
    Ok(x as u32)
}

pub(crate) fn probe_from_lua(r: &mlua::MultiValue) -> Conv<ProbeValue> {
    let any = |v: &Value, list: &str, i: usize| match v {
        Value::Integer(i) => Ok(*i as f32),
        Value::Number(n) => Ok(*n as f32),
        _ => Err(format!("{list}.{i}: expected a number, got {}", type_of(v))),
    };
    let mut vals = r.iter();
    let stat_v = vals.next().cloned().unwrap_or(Value::Nil);
    let data_v = vals.next().cloned().unwrap_or(Value::Nil);
    let stat = items(&stat_v, "probe stat")?;
    if !(1..=4).contains(&stat.len()) {
        return Err(format!(
            "probe stat: expected 1 to 4 numbers, got {}",
            stat.len()
        ));
    }
    let mut out = ProbeValue::default();
    for (i, v) in stat.iter().enumerate() {
        out.stat[i] = any(v, "probe stat", i)?;
    }
    if !data_v.is_nil() {
        let data = items(&data_v, "probe data")?;
        if data.len() > ProbeValue::MAX_DATA {
            return Err(format!(
                "probe data: {} numbers, the limit is {}",
                data.len(),
                ProbeValue::MAX_DATA
            ));
        }
        out.data = (data.iter().enumerate())
            .map(|(i, v)| any(v, "probe data", i))
            .collect::<Conv<_>>()?;
    }
    Ok(out)
}

pub(crate) fn probe_stat_to_lua(lua: &Lua, v: &ProbeValue) -> mlua::Result<Value> {
    let t = array(lua, v.stat.iter().map(|x| Ok(f32_to_lua(*x))))?;
    freeze(&t);
    Ok(t)
}

pub(crate) fn vec3_to_lua(v: [f32; 3]) -> Value {
    vec3(v[0], v[1], v[2])
}

pub(crate) fn picked_from_lua(
    lua: &Lua,
    schema: &ParamSchema,
    r: &mlua::MultiValue,
    old: &Params,
) -> Conv<Picked> {
    let mut vals = r.iter();
    let writes = writes_from_lua(lua, schema, vals.next().unwrap_or(&Value::Nil), old, "pick")?;
    let message = match vals.next() {
        None | Some(Value::Nil) => None,
        Some(Value::String(m)) => Some(m.to_str().map_err(lua_err)?.to_string()),
        Some(v) => {
            return Err(format!(
                "pick: expected a message (a string) or nil, got {}",
                type_of(v)
            ));
        }
    };
    Ok(Picked { writes, message })
}

pub(crate) fn boolean_from_lua(v: &Value, returned_by: Hook) -> Conv<bool> {
    match v {
        Value::Boolean(b) => Ok(*b),
        v => Err(format!(
            "{returned_by}: expected a boolean, got {}",
            type_of(v)
        )),
    }
}

pub(crate) fn type_of(v: &Value) -> &'static str {
    match v {
        Value::Integer(_) => "number",
        v => v.type_name(),
    }
}

fn num(v: &Value, path: &str) -> Conv<f64> {
    let x = match v {
        Value::Integer(i) => *i as f64,
        Value::Number(n) => *n,
        _ => return Err(format!("{path}: expected a number, got {}", type_of(v))),
    };
    if !x.is_finite() {
        return Err(format!("{path}: expected a finite number"));
    }
    Ok(x)
}

fn float(v: &Value, path: &str) -> Conv<f32> {
    f32_of(num(v, path)?, path)
}

fn f32_of(x: f64, path: &str) -> Conv<f32> {
    let f = x as f32;
    if !f.is_finite() {
        return Err(format!("{path}: {x} is too large"));
    }
    Ok(f)
}

fn string(v: &Value, path: &str) -> Conv<String> {
    match v {
        Value::String(s) => Ok(s.to_str().map_err(lua_err)?.to_string()),
        _ => Err(format!("{path}: expected a string, got {}", type_of(v))),
    }
}

fn fields<const N: usize>(v: &Value, keys: [&str; N], path: &str) -> Conv<[Value; N]> {
    let Value::Table(t) = v else {
        return Err(format!("{path}: expected a table, got {}", type_of(v)));
    };
    only_keys(t, &keys, path, "field")?;
    let mut out: [Value; N] = std::array::from_fn(|_| Value::Nil);
    for (i, k) in keys.iter().enumerate() {
        out[i] = t.raw_get(*k).map_err(lua_err)?;
    }
    Ok(out)
}

fn only_keys(t: &Table, keys: &[&str], path: &str, what: &str) -> Conv<()> {
    for pair in t.pairs::<Value, Value>() {
        let (k, _) = pair.map_err(lua_err)?;
        let known = match &k {
            Value::String(s) => keys.contains(&&*s.to_str().map_err(lua_err)?),
            _ => false,
        };
        if known {
            continue;
        }
        let name = match &k {
            Value::String(s) => s.to_str().map_err(lua_err)?.to_string(),
            _ => String::new(),
        };
        let at = if path.is_empty() {
            String::new()
        } else {
            format!("{path}: ")
        };
        let shown = if name.is_empty() {
            format!("{k:?}")
        } else {
            name
        };
        return Err(format!("{at}unknown {what} `{shown}`"));
    }
    Ok(())
}

fn items(v: &Value, path: &str) -> Conv<Vec<Value>> {
    let Value::Table(t) = v else {
        return Err(format!("{path}: expected an array, got {}", type_of(v)));
    };
    let n = t.raw_len();
    let mut values = vec![Value::Nil; n];
    let mut filled = 0;
    let mut has_other_keys = false;
    t.for_each(|key: Value, value: Value| {
        let position = match key {
            Value::Integer(i) => usize::try_from(i).ok(),
            Value::Number(x) if x.fract() == 0.0 && x >= 1.0 => Some(x as usize),
            _ => None,
        };
        match position.and_then(|i| values.get_mut(i.checked_sub(1)?)) {
            Some(slot) => {
                *slot = value;
                filled += 1;
            }
            None => has_other_keys = true,
        }
        Ok(())
    })
    .map_err(lua_err)?;
    if has_other_keys || filled != n {
        return Err(format!("{path}: expected an array (keys 1 to n, no holes)"));
    }
    Ok(values)
}
