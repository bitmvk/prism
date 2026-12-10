//! Values between Rust and Luau: params, `ctx`, points, rects, handles and stroke events
//! (`docs/formats/tool-luau.md`, "Values").
//!
//! Params go to Luau as plain tables keyed by param id. Coming back, a table is checked
//! against the tool's [`ParamSpec`]s: an unknown key or field and a value of the wrong type
//! fail, a missing key or field takes its default, and out-of-range floats and ints are
//! clamped like a slider would. Blob and LUT params can't be changed from Luau.
//!
//! Points, colours and the other runs of up to three f32s are Luau `vector`s (values, so
//! they cost no allocation); a rect is `{min = vector, max = vector}`. A point's `z` is 0
//! going out and ignored coming back. Runs of f64s (`matrix3` rows, `as_shot`) stay
//! numbers, which vectors would round to f32.

use mlua::{Lua, Table, Value, Vector};
use prism_core::geom::{Mat3, Pt, Rect};
use prism_core::params::{
    BlobRef, ColorRamp, Curve, ParamKind, ParamSpec, ParamValue, Params, RampStop, RangeVal,
    Stroke, StrokePoint, WheelVal,
};
use crate::{LensProfile, LensProfileFor};
use prism_core::io::{GainMap, LensInfo, LensWarp};
use prism_core::tool::{Ctx, Handle, HandleShape, LensWarpParts, Phase, Picked, ProbeValue, StrokeEvent};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, Weak};

/// A conversion result; the error names the value (`"center.x: expected a number"`).
pub(crate) type Conv<T> = Result<T, String>;

fn lua_err(e: mlua::Error) -> String {
    e.to_string()
}

// ── Rust → Luau ─────────────────────────────────────────────────────

/// `p` as a table. A value whose key isn't in `specs` or doesn't fit its kind (`migrate`
/// gets the older version's params) converts by its own type, an enum as its option index.
pub(crate) fn params_to_lua(lua: &Lua, specs: &[ParamSpec], p: &Params) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    for (key, v) in &p.0 {
        t.raw_set(key.as_str(), param_to_lua(lua, specs, key, v)?)?;
    }
    Ok(t)
}

/// Param `key`'s value `v`, as [`params_to_lua`] converts it.
fn param_to_lua(lua: &Lua, specs: &[ParamSpec], key: &str, v: &ParamValue) -> mlua::Result<Value> {
    let kind = (specs.iter().find(|s| s.key == key))
        .map(|s| &s.kind)
        .filter(|k| k.accepts(v));
    value_to_lua(lua, kind, v)
}

/// Brings `t`, a read-only table of params `old` ([`freeze`]), up to `new`: converts only
/// the params whose value changed, drops the ones `new` lacks, and leaves `old` equal to
/// `new`. On an error `t` is half updated.
pub(crate) fn update_params(
    lua: &Lua,
    specs: &[ParamSpec],
    old: &mut Params,
    t: &Table,
    new: &Params,
) -> mlua::Result<()> {
    if old == new {
        return Ok(());
    }
    t.set_readonly(false);
    let gone: Vec<String> = old.0.keys().filter(|k| !new.0.contains_key(*k)).cloned().collect();
    for key in gone {
        t.raw_set(key.as_str(), Value::Nil)?;
        old.0.remove(&key);
    }
    for (key, v) in &new.0 {
        if old.0.get(key) != Some(v) {
            let lv = param_to_lua(lua, specs, key, v)?;
            freeze(&lv);
            t.raw_set(key.as_str(), lv)?;
            old.0.insert(key.clone(), v.clone());
        }
    }
    t.set_readonly(true);
    Ok(())
}

/// Makes `v`, if it is a table, and every table in it read-only.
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

fn value_to_lua(lua: &Lua, kind: Option<&ParamKind>, v: &ParamValue) -> mlua::Result<Value> {
    use ParamValue as V;
    let num = f32_to_lua;
    Ok(match v {
        V::Float(x) => num(*x),
        V::Int(i) => Value::Number(*i as f64),
        V::Bool(b) => Value::Boolean(*b),
        V::Enum(i) => match kind {
            Some(ParamKind::Enum { options, .. }) => {
                Value::String(lua.create_string(&options[*i].key)?)
            }
            _ => Value::Number(*i as f64),
        },
        V::Range(r) => vec3(r.lo, r.hi, r.feather),
        V::Color(c) => vec3(c[0], c[1], c[2]),
        V::Wheel(w) => vec3(w.hue, w.sat, w.lum),
        V::Curve(c) => array(lua, c.points.iter().map(|p| Ok(pt_to_lua(*p))))?,
        V::Gradient(g) => array(
            lua,
            g.stops.iter().map(|s| {
                let [r, g, b] = s.color;
                record(lua, &[("pos", num(s.pos)), ("color", vec3(r, g, b))])
            }),
        )?,
        V::Matrix3(m) => array(
            lua,
            m.0.iter()
                .map(|row| array(lua, row.iter().map(|x| Ok(Value::Number(*x))))),
        )?,
        V::Point(p) => pt_to_lua(*p),
        V::Rect(r) => rect_to_lua(lua, *r)?,
        V::Strokes(strokes) => {
            array(
            lua,
            strokes.iter().map(|s| {
                let points = points_to_lua(lua, &s.points)?;
                record(
                    lua,
                    &[
                        ("points", points),
                        ("radius", num(s.radius)),
                        ("hardness", num(s.hardness)),
                        ("flow", num(s.flow)),
                        ("erase", Value::Boolean(s.erase)),
                    ],
                )
            }),
        )?
        }
        V::Lut3d(r) | V::Blob(r) => match r {
            Some(r) => Value::String(lua.create_string(&r.0)?),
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

/// An `f32` as the Luau number closest to its shortest decimal form: `0.05f32` is `0.05`, not
/// `0.0500000007…`. Scripts then compare and round the way the values read (`p.amount ==
/// 0.1` holds for a slider at 0.1), and Rust hooks computing in `f32` and their ports in
/// Luau's doubles agree at rounding edges (`ceil(40 * 0.05 * 1.5)` is 3 in both). Written
/// back, the number casts to the same `f32`.
fn f32_to_lua(x: f32) -> Value {
    let wide = if x.is_finite() { x.to_string().parse().unwrap_or(x as f64) } else { x as f64 };
    Value::Number(wide)
}

/// A table of named fields.
fn record(lua: &Lua, fields: &[(&str, Value)]) -> mlua::Result<Value> {
    let t = lua.create_table_with_capacity(0, fields.len())?;
    for (k, v) in fields {
        t.raw_set(*k, v.clone())?;
    }
    Ok(Value::Table(t))
}

/// An array (1-based) of `items`.
fn array(lua: &Lua, items: impl Iterator<Item = mlua::Result<Value>>) -> mlua::Result<Value> {
    let t = lua.create_table_with_capacity(items.size_hint().0, 0)?;
    for (i, v) in items.enumerate() {
        t.raw_seti(i + 1, v?)?;
    }
    Ok(Value::Table(t))
}

/// `vector.create(x, y, z)`.
fn vec3(x: f32, y: f32, z: f32) -> Value {
    Value::Vector(Vector::new(x, y, z))
}

/// `vector.create(x, y)`.
pub(crate) fn pt_to_lua(p: Pt) -> Value {
    vec3(p.x, p.y, 0.0)
}

/// `{min = pt, max = pt}`.
pub(crate) fn rect_to_lua(lua: &Lua, r: Rect) -> mlua::Result<Value> {
    record(lua, &[("min", pt_to_lua(r.min)), ("max", pt_to_lua(r.max))])
}

/// `ctx` as a read-only table: `{scale, source_size = vector.create(w, h), frame = rect,
/// as_shot = {kelvin, tint} or nil}`, plus the lens data ([`lens_fields`]) when the source
/// has any. `lens_profile` looks up `ctx.lens_profile`.
pub(crate) fn ctx_to_lua(lua: &Lua, ctx: &Ctx, lens_profile: &LensProfileFor) -> mlua::Result<Value> {
    let frozen = |v: Value| {
        if let Value::Table(t) = &v {
            t.set_readonly(true);
        }
        v
    };
    let size = vec3(ctx.source_size.w as f32, ctx.source_size.h as f32, 0.0);
    let as_shot = match ctx.as_shot {
        Some(c) => frozen(record(
            lua,
            &[("kelvin", Value::Number(c.kelvin)), ("tint", Value::Number(c.tint))],
        )?),
        None => Value::Nil,
    };
    let v = record(
        lua,
        &[
            ("scale", f32_to_lua(ctx.scale)),
            ("source_size", size),
            ("frame", frozen(rect_to_lua(lua, ctx.frame)?)),
            ("as_shot", as_shot),
        ],
    )?;
    if let Value::Table(t) = &v
        && (ctx.lens.is_some() || ctx.shading.is_some() || ctx.lens_warp.is_some())
    {
        t.set_metatable(Some(lens_fields(lua, ctx, lens_profile.clone())?))?;
    }
    Ok(frozen(v))
}

/// The metatable that gives a `ctx` its lens data, converted on first access: `lens`
/// (the camera and lens), `lens_profile` (the lensfun lookup), `shading` (the file's
/// gains) and `lens_warp` (the distortion the develop applied). A field once converted is stored in `ctx` itself, so later reads cost nothing.
/// The data is held weakly, like the `ctx` cache's key: a cached `ctx` keeps no photo's
/// data alive, and reads nil once it is gone.
fn lens_fields(lua: &Lua, ctx: &Ctx, lookup: LensProfileFor) -> mlua::Result<Table> {
    let lens = ctx.lens.as_ref().map(Arc::downgrade);
    let shading = ctx.shading.as_ref().map(Arc::downgrade);
    let warp = ctx.lens_warp.as_ref().map(Arc::downgrade);
    let data = ctx.data.clone();
    let (scale, source_size, frame) = (ctx.scale, ctx.source_size, ctx.frame);
    let profile: OnceLock<Option<LensProfile>> = OnceLock::new();
    let index = lua.create_function(move |lua, (t, key): (Table, Value)| {
        let Value::String(key) = key else {
            return Ok(Value::Nil);
        };
        let lens = || lens.as_ref().and_then(Weak::upgrade);
        let v = match &*key.to_str()? {
            "lens" => match lens() {
                Some(l) => lens_to_lua(lua, &l)?,
                None => Value::Nil,
            },
            "lens_profile" => {
                let p = profile.get_or_init(|| {
                    let mut c = Ctx::new(scale, source_size, frame);
                    c.lens = Some(lens()?);
                    c.data = data.clone();
                    // The lookup is host work (the first one loads the lens database):
                    // it doesn't count toward the hook's time limit.
                    crate::bake::paused(lua, || lookup(&c))
                });
                match p {
                    Some(p) => record(
                        lua,
                        &[
                            ("lens", Value::String(lua.create_string(&p.lens)?)),
                            ("k", vec3(p.k[0], p.k[1], p.k[2])),
                            ("imported", Value::Boolean(p.imported)),
                        ],
                    )?,
                    None => Value::Nil,
                }
            }
            "shading" => match shading.as_ref().and_then(Weak::upgrade) {
                Some(g) => shading_to_lua(lua, &g)?,
                None => Value::Nil,
            },
            "lens_warp" => match warp.as_ref().and_then(Weak::upgrade) {
                Some(w) => lens_warp_to_lua(lua, &w)?,
                None => Value::Nil,
            },
            _ => return Ok(Value::Nil),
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
    // `getmetatable(ctx)` gives this instead of the table.
    mt.raw_set("__metatable", false)?;
    mt.set_readonly(true);
    Ok(mt)
}

/// `ctx.lens`: `{camera_make, camera_model, lens_make, lens_model, focal_length, f_number,
/// crop_factor}`, the numbers nil when the file doesn't say.
fn lens_to_lua(lua: &Lua, l: &LensInfo) -> mlua::Result<Value> {
    let s = |x: &str| lua.create_string(x).map(Value::String);
    let n = |x: Option<f32>| x.map_or(Value::Nil, f32_to_lua);
    record(
        lua,
        &[
            ("camera_make", s(&l.camera_make)?),
            ("camera_model", s(&l.camera_model)?),
            ("lens_make", s(&l.lens_make)?),
            ("lens_model", s(&l.lens_model)?),
            ("focal_length", n(l.focal_length)),
            ("f_number", n(l.f_number)),
            ("crop_factor", n(l.crop_factor)),
        ],
    )
}

/// `ctx.shading`: `{period = vector.create(w, h), grids = {{points = vector.create(columns,
/// rows), origin = pt, spacing = pt, gains = {number}}}}`, as [`GainMap`] has it.
fn shading_to_lua(lua: &Lua, g: &GainMap) -> mlua::Result<Value> {
    let grids = array(
        lua,
        g.grids.iter().map(|grid| {
            let gains = lua.create_table_with_capacity(grid.gains.len(), 0)?;
            for (i, x) in grid.gains.iter().enumerate() {
                gains.raw_seti(i + 1, f32_to_lua(*x))?;
            }
            let v2 = |a: [f32; 2]| vec3(a[0], a[1], 0.0);
            record(
                lua,
                &[
                    ("points", vec3(grid.points[0] as f32, grid.points[1] as f32, 0.0)),
                    ("origin", v2(grid.origin)),
                    ("spacing", v2(grid.spacing)),
                    ("gains", Value::Table(gains)),
                ],
            )
        }),
    )?;
    record(
        lua,
        &[("period", vec3(g.period[0] as f32, g.period[1] as f32, 0.0)), ("grids", grids)],
    )
}

/// `ctx.lens_warp`: `{centre = vector.create(x, y), ratios = {red, green, blue}}`, each
/// plane's ratios an array of numbers, as [`LensWarp`] has them.
fn lens_warp_to_lua(lua: &Lua, w: &LensWarp) -> mlua::Result<Value> {
    let [cx, cy] = w.centre();
    let ratios = array(lua, w.ratios().iter().map(|plane| array(lua, plane.iter().map(|x| Ok(f32_to_lua(*x))))))?;
    record(lua, &[("centre", vec3(cx, cy, 0.0)), ("ratios", ratios)])
}

/// What a `lens_warp` hook returns, `{distortion = boolean, chromatic_aberration =
/// boolean}` (a missing one is false).
pub(crate) fn lens_warp_from_lua(v: &Value) -> Conv<LensWarpParts> {
    let [distortion, chromatic_aberration] = fields(v, ["distortion", "chromatic_aberration"], "lens_warp")?;
    let flag = |v: Value, key: &str| match v {
        Value::Nil => Ok(false),
        Value::Boolean(b) => Ok(b),
        v => Err(format!("lens_warp.{key}: expected a boolean, got {}", type_of(&v))),
    };
    Ok(LensWarpParts {
        distortion: flag(distortion, "distortion")?,
        chromatic_aberration: flag(chromatic_aberration, "chromatic_aberration")?,
    })
}

/// A stroke event: `{phase = "begin" | "move" | "end", at = pt, pressure}`.
pub(crate) fn stroke_to_lua(lua: &Lua, ev: StrokeEvent) -> mlua::Result<Value> {
    let phase = match ev.phase {
        Phase::Begin => "begin",
        Phase::Move => "move",
        Phase::End => "end",
    };
    record(
        lua,
        &[
            ("phase", Value::String(lua.create_string(phase)?)),
            ("at", pt_to_lua(ev.at)),
            ("pressure", f32_to_lua(ev.pressure)),
        ],
    )
}

// ── Luau → Rust ─────────────────────────────────────────────────────

/// Params from table `t`, checked against `specs` (see the module docs). `old` is what the
/// hook got, for the read-only blob params.
pub(crate) fn params_from_lua(specs: &[ParamSpec], t: &Table, old: &Params) -> Conv<Params> {
    only_keys(t, &specs.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(), "", "param")?;
    let mut out = BTreeMap::new();
    for s in specs {
        let v: Value = t.raw_get(s.key.as_str()).map_err(lua_err)?;
        out.insert(s.key.clone(), value_from_lua(&s.kind, v, &s.key, old.value(&s.key))?);
    }
    Ok(Params(out))
}

fn value_from_lua(kind: &ParamKind, v: Value, path: &str, old: Option<&ParamValue>) -> Conv<ParamValue> {
    use ParamKind as K;
    use ParamValue as V;
    if let K::Blob | K::Lut3d = kind {
        let new = match v {
            Value::Nil => None,
            Value::String(s) => Some(BlobRef(s.to_str().map_err(lua_err)?.to_string())),
            _ => return Err(format!("{path}: expected a blob name or nil")),
        };
        let was = match old {
            Some(V::Blob(r) | V::Lut3d(r)) => r.clone(),
            _ => None,
        };
        if new != was {
            return Err(format!("{path}: blob params are read-only"));
        }
        return Ok(if let K::Blob = kind { V::Blob(new) } else { V::Lut3d(new) });
    }
    if v.is_nil() {
        return Ok(kind.default_value());
    }
    Ok(match kind {
        K::Float { min, max, .. } => V::Float(f32_of(num(&v, path)?.clamp(*min as f64, *max as f64), path)?),
        K::Int { min, max, .. } => {
            let x = num(&v, path)?;
            if x.fract() != 0.0 {
                return Err(format!("{path}: expected an integer, got {x}"));
            }
            V::Int(x.clamp(*min as f64, *max as f64) as i32)
        }
        K::Bool { .. } => match v {
            Value::Boolean(b) => V::Bool(b),
            _ => return Err(format!("{path}: expected a boolean")),
        },
        K::Enum { options, .. } => {
            let key = string(&v, path)?;
            let i = (options.iter().position(|o| o.key == key)).ok_or_else(|| {
                let keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
                format!("{path}: `{key}` is not one of {}", keys.join(", "))
            })?;
            V::Enum(i)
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
                    let [pos, c] = fields(s, ["pos", "color"], &path)?;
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
                .map(|(i, s)| stroke_from_lua(s, &format!("{path}.{i}")))
                .collect::<Conv<_>>()?,
        ),
        K::Text { .. } => V::Text(string(&v, path)?),
        K::Struct { fields: specs } => {
            let Value::Table(t) = &v else {
                return Err(format!("{path}: expected a table"));
            };
            let keys: Vec<&str> = specs.iter().map(|f| f.key.as_str()).collect();
            only_keys(t, &keys, path, "field")?;
            let old = match old {
                Some(V::Struct(m)) => Some(m),
                _ => None,
            };
            let mut out = BTreeMap::new();
            for f in specs {
                let fv: Value = t.raw_get(f.key.as_str()).map_err(lua_err)?;
                let was = old.and_then(|m| m.get(&f.key));
                out.insert(f.key.clone(), value_from_lua(&f.kind, fv, &format!("{path}.{}", f.key), was)?);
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
                    .map(|(i, iv)| value_from_lua(item, iv, &format!("{path}.{i}"), old.get(i)))
                    .collect::<Conv<_>>()?,
            )
        }
        K::Blob | K::Lut3d => unreachable!("handled above"),
    })
}

/// What a `stroke` hook returns to add to the tool's strokes ([`stroke_add_from_lua`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum StrokeAdd {
    /// A new stroke, after the others.
    Stroke(Stroke),
    /// A point at the end of the last stroke.
    Point(StrokePoint),
}

/// A `stroke` hook's result: a stroke `{points, radius, hardness, flow, erase}`, a point
/// `{at, pressure}`, or nil for nothing.
pub(crate) fn stroke_add_from_lua(v: &Value) -> Conv<Option<StrokeAdd>> {
    const WHAT: &str = "stroke";
    let Value::Table(t) = v else {
        return match v {
            Value::Nil => Ok(None),
            v => Err(format!("{WHAT}: expected a stroke, a point or nil, got {}", type_of(v))),
        };
    };
    if t.contains_key("points").map_err(lua_err)? {
        return stroke_from_lua(v, WHAT).map(|s| Some(StrokeAdd::Stroke(s)));
    }
    let [at, pressure] = fields(v, ["at", "pressure"], WHAT)?;
    Ok(Some(StrokeAdd::Point(StrokePoint {
        at: pt_from_lua(&at, &format!("{WHAT}.at"))?,
        pressure: float(&pressure, &format!("{WHAT}.pressure"))?,
    })))
}

fn stroke_from_lua(v: &Value, path: &str) -> Conv<Stroke> {
    let [points, radius, hardness, flow, erase] =
        fields(v, ["points", "radius", "hardness", "flow", "erase"], path)?;
    let points = match points_from_lua(&points) {
        Some(points) => points,
        // Not valid points: read them again the long way, for the error.
        None => items(&points, &format!("{path}.points"))?
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let path = format!("{path}.points.{i}");
            let [at, pressure] = fields(p, ["at", "pressure"], &path)?;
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

/// Converts stroke points in bulk, in Luau: they run to thousands per stroke, and a hook
/// that reads or writes a `strokes` param gets them all. Rust and Luau pass them as a buffer of f32 triples
/// (x, y, pressure), which costs far less than table operations through mlua per point.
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

/// Loads [`POINTS_LUAU`] into `lua`'s registry; before the sandbox hides any global.
pub(crate) fn register_points(lua: &Lua) -> mlua::Result<()> {
    let (unpack, pack): (mlua::Function, mlua::Function) =
        lua.load(POINTS_LUAU).set_name("=prism.points").call(())?;
    lua.set_named_registry_value("prism.unpack_points", unpack)?;
    lua.set_named_registry_value("prism.pack_points", pack)
}

/// Stroke points as an array of `{at = vector, pressure = number}`.
fn points_to_lua(lua: &Lua, points: &[StrokePoint]) -> mlua::Result<Value> {
    let bytes: Vec<u8> = points
        .iter()
        .flat_map(|p| [p.at.x, p.at.y, p.pressure])
        .flat_map(f32::to_le_bytes)
        .collect();
    let unpack: mlua::Function = lua.named_registry_value("prism.unpack_points")?;
    unpack.call(lua.create_buffer(bytes)?)
}

/// Valid stroke points, read in bulk; `None` for anything else, including a number that
/// isn't a finite f32.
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
            (x.is_finite() && y.is_finite() && pressure.is_finite())
                .then(|| StrokePoint { at: Pt::new(x, y), pressure })
        })
        .collect()
}

/// A vector's components, which must be finite; `path` names it in errors.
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

/// A vector of three finite components (colour, range, wheel, ellipse).
fn vec3_from_lua(v: &Value, path: &str) -> Conv<[f32; 3]> {
    vector(v, 3, path)
}

/// A point: a vector whose `x` and `y` are finite; `z` is ignored.
pub(crate) fn pt_from_lua(v: &Value, path: &str) -> Conv<Pt> {
    let [x, y, _] = vector(v, 2, path)?;
    Ok(Pt::new(x, y))
}

/// `{min = pt, max = pt}`.
pub(crate) fn rect_from_lua(v: &Value, path: &str) -> Conv<Rect> {
    let [min, max] = fields(v, ["min", "max"], path)?;
    Ok(Rect::new(pt_from_lua(&min, &format!("{path}.min"))?, pt_from_lua(&max, &format!("{path}.max"))?))
}

/// An array of handles `{id, at, shape}`; `shape` is `"point"`, `{line = pt}`,
/// `{ellipse = vector.create(rx, ry, angle)}` or `{rect = rect}`.
pub(crate) fn handles_from_lua(v: &Value) -> Conv<Vec<Handle>> {
    (items(v, "handles")?.iter().enumerate())
        .map(|(i, h)| {
            let path = format!("handles.{i}");
            let [id, at, shape] = fields(h, ["id", "at", "shape"], &path)?;
            Ok(Handle {
                id: string(&id, &format!("{path}.id"))?,
                at: pt_from_lua(&at, &format!("{path}.at"))?,
                shape: shape_from_lua(&shape, &format!("{path}.shape"))?,
            })
        })
        .collect()
}

fn shape_from_lua(v: &Value, path: &str) -> Conv<HandleShape> {
    if let Value::String(s) = v
        && s.to_str().is_ok_and(|s| s == "point")
    {
        return Ok(HandleShape::Point);
    }
    let [line, ellipse, rect] = fields(v, ["line", "ellipse", "rect"], path)
        .map_err(|_| format!("{path}: expected \"point\", {{line = …}}, {{ellipse = …}} or {{rect = …}}"))?;
    match (line, ellipse, rect) {
        (l, Value::Nil, Value::Nil) if !l.is_nil() => {
            Ok(HandleShape::Line(pt_from_lua(&l, &format!("{path}.line"))?))
        }
        (Value::Nil, e, Value::Nil) if !e.is_nil() => {
            let [rx, ry, angle] = vec3_from_lua(&e, &format!("{path}.ellipse"))?;
            Ok(HandleShape::Ellipse { rx, ry, angle })
        }
        (Value::Nil, Value::Nil, r) if !r.is_nil() => {
            Ok(HandleShape::Rect(rect_from_lua(&r, &format!("{path}.rect"))?))
        }
        _ => Err(format!("{path}: expected exactly one of line, ellipse or rect")),
    }
}

/// A non-negative integer (`halo`, `bake_size`).
pub(crate) fn count_from_lua(v: &Value, path: &str) -> Conv<u32> {
    let x = num(v, path)?;
    if x.fract() != 0.0 || x < 0.0 || x > u32::MAX as f64 {
        return Err(format!("{path}: expected a non-negative integer, got {x}"));
    }
    Ok(x as u32)
}

/// What `probe` returns: `stat`, an array of 1 to 4 numbers (the rest are 0), and `data`,
/// nil or an array of up to [`ProbeValue::MAX_DATA`] numbers. They round to f32 as they
/// are: an infinity or NaN reaches the shader as one, as from a Rust probe.
pub(crate) fn probe_from_lua(r: &mlua::MultiValue) -> Conv<ProbeValue> {
    let any = |v: &Value, path: String| match v {
        Value::Integer(i) => Ok(*i as f32),
        Value::Number(n) => Ok(*n as f32),
        _ => Err(format!("{path}: expected a number, got {}", type_of(v))),
    };
    let mut vals = r.iter();
    let stat_v = vals.next().cloned().unwrap_or(Value::Nil);
    let data_v = vals.next().cloned().unwrap_or(Value::Nil);
    let stat = items(&stat_v, "probe stat")?;
    if !(1..=4).contains(&stat.len()) {
        return Err(format!("probe stat: expected 1 to 4 numbers, got {}", stat.len()));
    }
    let mut out = ProbeValue::default();
    for (i, v) in stat.iter().enumerate() {
        out.stat[i] = any(v, format!("probe stat.{i}"))?;
    }
    if !data_v.is_nil() {
        let data = items(&data_v, "probe data")?;
        if data.len() > ProbeValue::MAX_DATA {
            return Err(format!("probe data: {} numbers, the limit is {}", data.len(), ProbeValue::MAX_DATA));
        }
        out.data = (data.iter().enumerate())
            .map(|(i, v)| any(v, format!("probe data.{i}")))
            .collect::<Conv<_>>()?;
    }
    Ok(out)
}

/// A probe result for `status`: its `stat`, 4 numbers, as `probe` returns it, read-only.
/// Not its `data`, up to 65536 numbers to convert on every call.
pub(crate) fn probe_stat_to_lua(lua: &Lua, v: &ProbeValue) -> mlua::Result<Value> {
    let t = array(lua, v.stat.iter().map(|x| Ok(Value::Number(f64::from(*x)))))?;
    freeze(&t);
    Ok(t)
}

/// `vector.create(x, y, z)` of three f32s (`pick`'s colour).
pub(crate) fn vec3_to_lua(v: [f32; 3]) -> Value {
    vec3(v[0], v[1], v[2])
}

/// What `pick` returns: the params table (checked like `migrate`'s against `old`, what the
/// hook got) or nil, then a message or nil.
pub(crate) fn picked_from_lua(specs: &[ParamSpec], r: &mlua::MultiValue, old: &Params) -> Conv<Picked> {
    let mut vals = r.iter();
    let params = match vals.next() {
        None | Some(Value::Nil) => None,
        Some(Value::Table(t)) => Some(params_from_lua(specs, t, old)?),
        Some(v) => return Err(format!("pick: expected the params table or nil, got {}", type_of(v))),
    };
    let message = match vals.next() {
        None | Some(Value::Nil) => None,
        Some(Value::String(m)) => Some(m.to_str().map_err(lua_err)?.to_string()),
        Some(v) => return Err(format!("pick: expected a message (a string) or nil, got {}", type_of(v))),
    };
    Ok(Picked { params, message })
}

// ── helpers ─────────────────────────────────────────────────────────

/// A value's Luau type, as scripts know it (mlua tells whole numbers apart as "integer").
pub(crate) fn type_of(v: &Value) -> &'static str {
    match v {
        Value::Integer(_) => "number",
        v => v.type_name(),
    }
}

/// A finite number.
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

/// A number that fits an `f32`.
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

/// The fields `keys` of a table (nil when absent); any other key fails.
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

/// Fails on a key of `t` that isn't one of `keys`.
fn only_keys(t: &Table, keys: &[&str], path: &str, what: &str) -> Conv<()> {
    for pair in t.pairs::<Value, Value>() {
        let (k, _) = pair.map_err(lua_err)?;
        let name = match &k {
            Value::String(s) => s.to_str().map_err(lua_err)?.to_string(),
            _ => String::new(),
        };
        if !keys.contains(&name.as_str()) {
            let at = if path.is_empty() { String::new() } else { format!("{path}: ") };
            let shown = if name.is_empty() { format!("{k:?}") } else { name };
            return Err(format!("{at}unknown {what} `{shown}`"));
        }
    }
    Ok(())
}

/// The items of an array (a table keyed 1..=n).
fn items(v: &Value, path: &str) -> Conv<Vec<Value>> {
    let Value::Table(t) = v else {
        return Err(format!("{path}: expected an array, got {}", type_of(v)));
    };
    let n = t.raw_len();
    let mut count = 0;
    for pair in t.pairs::<Value, Value>() {
        let (k, _) = pair.map_err(lua_err)?;
        let ok = match k {
            Value::Integer(i) => (1..=n as i64).contains(&i),
            Value::Number(x) => x.fract() == 0.0 && x >= 1.0 && x <= n as f64,
            _ => false,
        };
        if !ok {
            return Err(format!("{path}: expected an array (keys 1 to n, no holes)"));
        }
        count += 1;
    }
    if count != n {
        return Err(format!("{path}: expected an array (keys 1 to n, no holes)"));
    }
    (1..=n).map(|i| t.raw_get(i).map_err(lua_err)).collect()
}
