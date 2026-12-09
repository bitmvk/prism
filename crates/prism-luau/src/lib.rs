//! placeholder
pub fn probe() -> i64 {
    let lua = mlua::Lua::new();
    lua.load("return 1 + 2").eval().unwrap()
}
