//! Values between Rust and Luau: params, `ctx`, points, rects, handles and stroke events
//! (`docs/formats/tool-luau.md`, "Values").
//!
//! Params go to Luau as plain tables keyed by param id. Coming back, a table is checked
//! against the tool's [`ParamSpec`]s: an unknown key or field and a value of the wrong type
//! fail, a missing key or field takes its default, and out-of-range floats and ints are
//! clamped like a slider would. Blob and LUT params can't be changed from Luau.

use mlua::{Lua, Table, Value};
use prism_core::geom::{Mat3, Pt, Rect};
use prism_core::params::{
    BlobRef, ColorRamp, Curve, ParamKind, ParamSpec, ParamValue, Params, RampStop, RangeVal,
    Stroke, StrokePoint, WheelVal,
};
use prism_core::tool::{Ctx, Handle, HandleShape, Phase, StrokeEvent};
use std::collections::BTreeMap;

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
        let kind = (specs.iter().find(|s| &s.key == key))
            .map(|s| &s.kind)
            .filter(|k| k.accepts(v));
        t.raw_set(key.as_str(), value_to_lua(lua, kind, v)?)?;
    }
    Ok(t)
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
        V::Range(r) => record(lua, &[("lo", num(r.lo)), ("hi", num(r.hi)), ("feather", num(r.feather))])?,
        V::Color(c) => color_to_lua(lua, *c)?,
        V::Wheel(w) => {
            record(lua, &[("hue", num(w.hue)), ("sat", num(w.sat)), ("lum", num(w.lum))])?
        }
        V::Curve(c) => array(lua, c.points.iter().map(|p| pt_to_lua(lua, *p)))?,
        V::Gradient(g) => array(
            lua,
            g.stops.iter().map(|s| {
                record(lua, &[("pos", num(s.pos)), ("color", color_to_lua(lua, s.color)?)])
            }),
        )?,
        V::Matrix3(m) => array(
            lua,
            m.0.iter()
                .map(|row| array(lua, row.iter().map(|x| Ok(Value::Number(*x))))),
        )?,
        V::Point(p) => pt_to_lua(lua, *p)?,
        V::Rect(r) => rect_to_lua(lua, *r)?,
        V::Strokes(strokes) => array(
            lua,
            strokes.iter().map(|s| {
                let points = array(
                    lua,
                    s.points.iter().map(|p| {
                        record(lua, &[("at", pt_to_lua(lua, p.at)?), ("pressure", num(p.pressure))])
                    }),
                )?;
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
        )?,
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
    let t = lua.create_table()?;
    for (i, v) in items.enumerate() {
        t.raw_seti(i + 1, v?)?;
    }
    Ok(Value::Table(t))
}

fn color_to_lua(lua: &Lua, c: [f32; 3]) -> mlua::Result<Value> {
    let n = f32_to_lua;
    record(lua, &[("r", n(c[0])), ("g", n(c[1])), ("b", n(c[2]))])
}

/// `{x, y}`.
pub(crate) fn pt_to_lua(lua: &Lua, p: Pt) -> mlua::Result<Value> {
    record(lua, &[("x", f32_to_lua(p.x)), ("y", f32_to_lua(p.y))])
}

/// `{x0, y0, x1, y1}`.
pub(crate) fn rect_to_lua(lua: &Lua, r: Rect) -> mlua::Result<Value> {
    let n = f32_to_lua;
    record(
        lua,
        &[("x0", n(r.min.x)), ("y0", n(r.min.y)), ("x1", n(r.max.x)), ("y1", n(r.max.y))],
    )
}

/// `ctx` as a read-only table: `{scale, source_size = {w, h}, frame = rect,
/// as_shot = {kelvin, tint} or nil}`.
pub(crate) fn ctx_to_lua(lua: &Lua, ctx: &Ctx) -> mlua::Result<Value> {
    let frozen = |v: Value| {
        if let Value::Table(t) = &v {
            t.set_readonly(true);
        }
        v
    };
    let size = record(
        lua,
        &[
            ("w", Value::Number(ctx.source_size.w as f64)),
            ("h", Value::Number(ctx.source_size.h as f64)),
        ],
    )?;
    let as_shot = match ctx.as_shot {
        Some(c) => frozen(record(
            lua,
            &[("kelvin", Value::Number(c.kelvin)), ("tint", Value::Number(c.tint))],
        )?),
        None => Value::Nil,
    };
    Ok(frozen(record(
        lua,
        &[
            ("scale", f32_to_lua(ctx.scale)),
            ("source_size", frozen(size)),
            ("frame", frozen(rect_to_lua(lua, ctx.frame)?)),
            ("as_shot", as_shot),
        ],
    )?))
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
            ("at", pt_to_lua(lua, ev.at)?),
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
            let [lo, hi, feather] = floats(&v, ["lo", "hi", "feather"], path)?;
            V::Range(RangeVal { lo, hi, feather })
        }
        K::Color { .. } => V::Color(color(&v, path)?),
        K::Wheel { .. } => {
            let [hue, sat, lum] = floats(&v, ["hue", "sat", "lum"], path)?;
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
                        color: color(&c, &format!("{path}.color"))?,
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

fn stroke_from_lua(v: &Value, path: &str) -> Conv<Stroke> {
    let [points, radius, hardness, flow, erase] =
        fields(v, ["points", "radius", "hardness", "flow", "erase"], path)?;
    let points = items(&points, &format!("{path}.points"))?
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
        .collect::<Conv<_>>()?;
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

/// `{x, y}`.
pub(crate) fn pt_from_lua(v: &Value, path: &str) -> Conv<Pt> {
    let [x, y] = floats(v, ["x", "y"], path)?;
    Ok(Pt::new(x, y))
}

/// `{x0, y0, x1, y1}`.
pub(crate) fn rect_from_lua(v: &Value, path: &str) -> Conv<Rect> {
    let [x0, y0, x1, y1] = floats(v, ["x0", "y0", "x1", "y1"], path)?;
    Ok(Rect::new(Pt::new(x0, y0), Pt::new(x1, y1)))
}

/// An array of handles `{id, at, shape}`; `shape` is `"point"`, `{line = pt}`,
/// `{ellipse = {rx, ry, angle}}` or `{rect = rect}`.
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
            let [rx, ry, angle] = floats(&e, ["rx", "ry", "angle"], &format!("{path}.ellipse"))?;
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

fn color(v: &Value, path: &str) -> Conv<[f32; 3]> {
    floats(v, ["r", "g", "b"], path)
}

/// The named number fields of a table, all required.
fn floats<const N: usize>(v: &Value, keys: [&str; N], path: &str) -> Conv<[f32; N]> {
    let vals = fields(v, keys, path)?;
    let mut out = [0.0; N];
    for (i, (k, x)) in keys.iter().zip(&vals).enumerate() {
        out[i] = float(x, &format!("{path}.{k}"))?;
    }
    Ok(out)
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
