use mlua::{Lua, Table, Value};
use prism_core::color::{Cct, Chromaticity, bradford};
use prism_core::geom::Mat3;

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

fn finite(x: f64, what: &str) -> mlua::Result<f64> {
    if x.is_finite() {
        Ok(x)
    } else {
        err(format!("{what} must be a finite number, not {x}"))
    }
}

fn finite_vec3(v: &Value, what: &str) -> mlua::Result<[f64; 3]> {
    let Value::Table(t) = v else {
        return err(format!(
            "{what} must be an array of 3 numbers, not {}",
            crate::values::type_of(v)
        ));
    };
    if t.raw_len() != 3 || t.pairs::<Value, Value>().count() != 3 {
        return err(format!("{what} must be an array of 3 numbers"));
    }
    let mut out = [0.0; 3];
    for (i, x) in out.iter_mut().enumerate() {
        *x = match t.raw_get::<Value>(i + 1)? {
            Value::Number(n) => finite(n, what)?,
            Value::Integer(n) => n as f64,
            v => {
                return err(format!(
                    "{what}[{}] must be a number, not {}",
                    i + 1,
                    crate::values::type_of(&v)
                ));
            }
        };
    }
    Ok(out)
}

fn finite_mat3(v: &Value, what: &str) -> mlua::Result<Mat3> {
    let Value::Table(t) = v else {
        return err(format!(
            "{what} must be a matrix (3 rows of 3 numbers), not {}",
            crate::values::type_of(v)
        ));
    };
    if t.raw_len() != 3 || t.pairs::<Value, Value>().count() != 3 {
        return err(format!("{what} must be a matrix (3 rows of 3 numbers)"));
    }
    let mut m = [[0.0; 3]; 3];
    for (r, row) in m.iter_mut().enumerate() {
        *row = finite_vec3(&t.raw_get(r + 1)?, &format!("{what} row {}", r + 1))?;
    }
    Ok(Mat3(m))
}

fn vec3_to_lua(lua: &Lua, xs: [f64; 3]) -> mlua::Result<Table> {
    let t = lua.create_table_with_capacity(3, 0)?;
    for (i, x) in xs.into_iter().enumerate() {
        t.raw_seti(i + 1, x)?;
    }
    Ok(t)
}

fn matrix_to_lua(lua: &Lua, m: Mat3) -> mlua::Result<Table> {
    let t = lua.create_table_with_capacity(3, 0)?;
    for (i, row) in m.0.into_iter().enumerate() {
        t.raw_seti(i + 1, vec3_to_lua(lua, row)?)?;
    }
    Ok(t)
}

fn chromaticity_with_positive_y(x: f64, y: f64, what: &str) -> mlua::Result<Chromaticity> {
    finite(x, what)?;
    if finite(y, what)? <= 0.0 {
        return err(format!("{what}: y must be above 0, not {y}"));
    }
    Ok(Chromaticity::new(x, y))
}

fn mat3_mul(lua: &Lua, (a, b): (Value, Value)) -> mlua::Result<Table> {
    let (a, b) = (
        finite_mat3(&a, "prism.mat3_mul: a")?,
        finite_mat3(&b, "prism.mat3_mul: b")?,
    );
    matrix_to_lua(lua, a.mul(&b))
}

fn mat3_inverse(lua: &Lua, m: Value) -> mlua::Result<Option<Table>> {
    finite_mat3(&m, "prism.mat3_inverse: m")?
        .inverse()
        .map(|m| matrix_to_lua(lua, m))
        .transpose()
}

fn solve3(lua: &Lua, (a, b): (Value, Value)) -> mlua::Result<Option<Table>> {
    let a = finite_mat3(&a, "prism.solve3: a")?;
    let b = finite_vec3(&b, "prism.solve3: b")?;
    a.solve(b).map(|x| vec3_to_lua(lua, x)).transpose()
}

fn bradford_fn(lua: &Lua, (fx, fy, tx, ty): (f64, f64, f64, f64)) -> mlua::Result<Table> {
    let from = chromaticity_with_positive_y(fx, fy, "prism.bradford: from")?;
    let to = chromaticity_with_positive_y(tx, ty, "prism.bradford: to")?;
    matrix_to_lua(lua, bradford(from, to))
}

fn cct_to_xy(_: &Lua, (kelvin, tint): (f64, f64)) -> mlua::Result<(f64, f64)> {
    let c = Cct {
        kelvin: finite(kelvin, "prism.cct_to_xy: kelvin")?,
        tint: finite(tint, "prism.cct_to_xy: tint")?,
    }
    .xy();
    Ok((c.x, c.y))
}

fn xy_to_cct(_: &Lua, (x, y): (f64, f64)) -> mlua::Result<(Option<f64>, Option<f64>)> {
    let c = Cct::from_xy(chromaticity_with_positive_y(x, y, "prism.xy_to_cct")?);
    Ok((c.map(|c| c.kelvin), c.map(|c| c.tint)))
}
