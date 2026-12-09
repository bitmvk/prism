//! The maths primitives on `prism` (`docs/formats/tool-luau.md`, "Maths"): small, general
//! functions in f64 whose answers are the app's own (`prism_core::geom::Mat3`,
//! `prism_core::color`), so a hook gets bit-for-bit what the Rust code gets.
//!
//! A matrix is 3 rows of 3 numbers, `{{a, b, c}, {d, e, f}, {g, h, i}}`, like a `matrix3`
//! param; a chromaticity is two numbers `x, y`. Every function checks its arguments and
//! raises an error for a wrong shape or a number that isn't finite; none of them panics.

use mlua::{Lua, Table, Value};
use prism_core::color::{Cct, Chromaticity, bradford};
use prism_core::geom::Mat3;

/// Adds the primitives to `prism`.
pub(crate) fn register(lua: &Lua, prism: &Table) -> mlua::Result<()> {
    prism.raw_set("mat3_mul", lua.create_function(mat3_mul)?)?;
    prism.raw_set("mat3_inverse", lua.create_function(mat3_inverse)?)?;
    prism.raw_set("solve3", lua.create_function(solve3)?)?;
    prism.raw_set("bradford", lua.create_function(bradford_fn)?)?;
    prism.raw_set("cct_to_xy", lua.create_function(cct_to_xy)?)?;
    prism.raw_set("xy_to_cct", lua.create_function(xy_to_cct)?)?;
    Ok(())
}

fn err<T>(msg: String) -> mlua::Result<T> {
    Err(mlua::Error::runtime(msg))
}

/// A finite number.
fn finite(x: f64, what: &str) -> mlua::Result<f64> {
    if x.is_finite() { Ok(x) } else { err(format!("{what} must be a finite number, not {x}")) }
}

/// An array of exactly three finite numbers.
fn three(v: &Value, what: &str) -> mlua::Result<[f64; 3]> {
    let Value::Table(t) = v else {
        return err(format!("{what} must be an array of 3 numbers, not {}", crate::values::type_of(v)));
    };
    if t.raw_len() != 3 || t.pairs::<Value, Value>().count() != 3 {
        return err(format!("{what} must be an array of 3 numbers"));
    }
    let mut out = [0.0; 3];
    for (i, x) in out.iter_mut().enumerate() {
        *x = match t.raw_get::<Value>(i + 1)? {
            Value::Number(n) => finite(n, what)?,
            Value::Integer(n) => n as f64,
            v => return err(format!("{what}[{}] must be a number, not {}", i + 1, crate::values::type_of(&v))),
        };
    }
    Ok(out)
}

/// A matrix: 3 rows of 3 finite numbers.
fn matrix(v: &Value, what: &str) -> mlua::Result<Mat3> {
    let Value::Table(t) = v else {
        return err(format!("{what} must be a matrix (3 rows of 3 numbers), not {}", crate::values::type_of(v)));
    };
    if t.raw_len() != 3 || t.pairs::<Value, Value>().count() != 3 {
        return err(format!("{what} must be a matrix (3 rows of 3 numbers)"));
    }
    let mut m = [[0.0; 3]; 3];
    for (r, row) in m.iter_mut().enumerate() {
        *row = three(&t.raw_get(r + 1)?, &format!("{what} row {}", r + 1))?;
    }
    Ok(Mat3(m))
}

fn array(lua: &Lua, xs: [f64; 3]) -> mlua::Result<Table> {
    let t = lua.create_table_with_capacity(3, 0)?;
    for (i, x) in xs.into_iter().enumerate() {
        t.raw_seti(i + 1, x)?;
    }
    Ok(t)
}

fn matrix_to_lua(lua: &Lua, m: Mat3) -> mlua::Result<Table> {
    let t = lua.create_table_with_capacity(3, 0)?;
    for (i, row) in m.0.into_iter().enumerate() {
        t.raw_seti(i + 1, array(lua, row)?)?;
    }
    Ok(t)
}

/// A chromaticity `x, y`: finite, with `y > 0` (whites are divided by `y`).
fn xy(x: f64, y: f64, what: &str) -> mlua::Result<Chromaticity> {
    finite(x, what)?;
    if !(finite(y, what)? > 0.0) {
        return err(format!("{what}: y must be above 0, not {y}"));
    }
    Ok(Chromaticity::new(x, y))
}

/// `prism.mat3_mul(a, b)`: the product `a · b`.
fn mat3_mul(lua: &Lua, (a, b): (Value, Value)) -> mlua::Result<Table> {
    let (a, b) = (matrix(&a, "prism.mat3_mul: a")?, matrix(&b, "prism.mat3_mul: b")?);
    matrix_to_lua(lua, a.mul(&b))
}

/// `prism.mat3_inverse(m)`: the inverse, or nil when `|det m| < 1e-14`.
fn mat3_inverse(lua: &Lua, m: Value) -> mlua::Result<Option<Table>> {
    matrix(&m, "prism.mat3_inverse: m")?.inverse().map(|m| matrix_to_lua(lua, m)).transpose()
}

/// `prism.solve3(a, b)`: `x` with `a · x = b`, or nil when `a` is singular (a pivot below
/// 1e-12).
fn solve3(lua: &Lua, (a, b): (Value, Value)) -> mlua::Result<Option<Table>> {
    let a = matrix(&a, "prism.solve3: a")?;
    let b = three(&b, "prism.solve3: b")?;
    a.solve(b).map(|x| array(lua, x)).transpose()
}

/// `prism.bradford(from_x, from_y, to_x, to_y)`: the Bradford adaptation (XYZ to XYZ)
/// from white `from` to white `to`.
fn bradford_fn(lua: &Lua, (fx, fy, tx, ty): (f64, f64, f64, f64)) -> mlua::Result<Table> {
    let from = xy(fx, fy, "prism.bradford: from")?;
    let to = xy(tx, ty, "prism.bradford: to")?;
    matrix_to_lua(lua, bradford(from, to))
}

/// `prism.cct_to_xy(kelvin, tint)`: the chromaticity of a white named as White Balance
/// names it (Lightroom's tint, positive toward green). `kelvin` is clamped to 1667..50000.
fn cct_to_xy(_: &Lua, (kelvin, tint): (f64, f64)) -> mlua::Result<(f64, f64)> {
    let c = Cct {
        kelvin: finite(kelvin, "prism.cct_to_xy: kelvin")?,
        tint: finite(tint, "prism.cct_to_xy: tint")?,
    }
    .xy();
    Ok((c.x, c.y))
}

/// `prism.xy_to_cct(x, y)`: the inverse of `cct_to_xy`, `kelvin, tint`.
fn xy_to_cct(_: &Lua, (x, y): (f64, f64)) -> mlua::Result<(Option<f64>, Option<f64>)> {
    let c = Cct::from_xy(xy(x, y, "prism.xy_to_cct")?);
    Ok((c.map(|c| c.kelvin), c.map(|c| c.tint)))
}
