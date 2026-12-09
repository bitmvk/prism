//! Luau hooks of tool packages: a package's `tool.luau` ([`ToolDef::luau`]) run as its
//! [`prism_core::tool::Callbacks`]. The format for authors is `docs/formats/tool-luau.md`.
//!
//! Every package gets its own VM, behind a `Mutex` since hooks are called from render and UI
//! threads. The VM is sandboxed: only `math`, `string`, `table`, `bit32`, `buffer`, `vector`,
//! the safe base functions and a read-only `prism` table (`api`, `f32`), with read-only globals
//! (`Lua::sandbox`). It may use [`MEMORY_LIMIT`] bytes, and each hook call (and the script's
//! top level) runs at most [`HOOK_TIME`], stopped by Luau's interrupt callback.
//!
//! A hook that errors or times out counts as absent for that call: no halo, identity
//! geometry, no handles, params unchanged. The first error of each tool in a session is
//! queued for the app to show ([`take_errors`]), and after [`MAX_ERRORS`] errors that tool's
//! hooks are off until the app restarts. A failing `migrate` is the exception: it fails the
//! migration, and the engine skips the instance (`Skip::MigrateFailed`).

mod values;

use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value, VmState};
use prism_core::params::{ParamPath, ParamSpec, Params};
use prism_core::tool::{ToolDef, ToolId};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use values::{Conv, ctx_to_lua, params_from_lua, params_to_lua, pt_from_lua, pt_to_lua};

/// Memory one package's VM may use.
pub const MEMORY_LIMIT: usize = 16 << 20;
/// How long one hook call may run.
pub const HOOK_TIME: Duration = Duration::from_millis(20);
/// Errors after which a tool's hooks are off until the app restarts.
pub const MAX_ERRORS: u32 = 5;

/// The hooks a `tool.luau` may define (API 1, without `bake` yet).
const HOOKS: [&str; 11] = [
    "halo", "inverse", "forward", "bounds", "handles", "drag", "stroke", "migrate", "on_change",
    "identity", "bake_size",
];

/// The globals scripts see besides the libraries: Luau's base functions that can't reach
/// outside the VM. Everything else (`require`, `loadstring`, `collectgarbage`, `getfenv`,
/// `setfenv`, `gcinfo`, `print`, `newproxy`, …) is removed.
const GLOBALS: [&str; 28] = [
    "math", "string", "table", "bit32", "buffer", "vector", "prism", "_G", "_VERSION", "assert",
    "error", "getmetatable", "ipairs", "next", "pairs", "pcall", "rawequal", "rawget", "rawlen",
    "rawset", "select", "setmetatable", "tonumber", "tostring", "type", "typeof", "unpack",
    "xpcall",
];

/// An error a tool's hook raised, for the app to show ("Grain: tool.luau:12: attempt to
/// index nil").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookError {
    pub tool: ToolId,
    /// The tool's name.
    pub name: String,
    pub message: String,
}

impl std::fmt::Display for HookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

/// Per-tool error counts this session, and the errors not yet taken.
#[derive(Default)]
struct Errors {
    counts: HashMap<ToolId, u32>,
    queued: Vec<HookError>,
}

fn errors() -> MutexGuard<'static, Errors> {
    static ERRORS: LazyLock<Mutex<Errors>> = LazyLock::new(Mutex::default);
    ERRORS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The hook errors to show since the last call: each tool's first one this session, and a
/// note when a tool's hooks were turned off.
pub fn take_errors() -> Vec<HookError> {
    std::mem::take(&mut errors().queued)
}

/// Whether `tool`'s hooks are off after [`MAX_ERRORS`] errors.
pub fn hooks_off(tool: &ToolId) -> bool {
    errors().counts.get(tool).is_some_and(|n| *n >= MAX_ERRORS)
}

fn report(tool: &ToolId, name: &str, message: String) {
    let mut e = errors();
    let n = e.counts.entry(tool.clone()).or_default();
    *n += 1;
    let note = match *n {
        1 => Some(message),
        MAX_ERRORS => Some(format!("hooks turned off after {MAX_ERRORS} errors ({message})")),
        _ => None,
    };
    if let Some(message) = note {
        e.queued.push(HookError {
            tool: tool.clone(),
            name: name.to_string(),
            message,
        });
    }
}

/// A sandboxed VM with the script's hooks.
struct Vm {
    lua: Lua,
    hooks: HashMap<&'static str, Function>,
    /// When the running call must stop, in nanoseconds since `epoch`; `u64::MAX` when idle.
    deadline: Arc<AtomicU64>,
    epoch: Instant,
}

impl Vm {
    /// Runs `f` with [`HOOK_TIME`] to finish.
    fn timed<R>(&self, f: impl FnOnce() -> R) -> R {
        let until = self.epoch.elapsed() + HOOK_TIME;
        self.deadline.store(until.as_nanos() as u64, Ordering::Relaxed);
        let r = f();
        self.deadline.store(u64::MAX, Ordering::Relaxed);
        r
    }
}

/// Builds the sandboxed VM for `def`'s script and runs its top level. Fails when the script
/// doesn't compile or run, or doesn't return a table of known hooks.
fn load(def: &ToolDef) -> Result<Vm, String> {
    let script = def.luau.as_ref().ok_or("the tool has no tool.luau")?;
    let err = |e: mlua::Error| format!("tool.luau: {}", describe(&e));
    let libs = StdLib::MATH | StdLib::STRING | StdLib::TABLE | StdLib::BIT | StdLib::BUFFER | StdLib::VECTOR;
    let lua = Lua::new_with(libs, LuaOptions::default()).map_err(err)?;
    lua.set_memory_limit(MEMORY_LIMIT).map_err(err)?;
    let globals = lua.globals();
    let prism = lua.create_table().map_err(err)?;
    prism.raw_set("api", script.api).map_err(err)?;
    // `prism.f32(x)`: `x` rounded to the nearest f32. Rounding after each `+ - * /` of f32
    // values gives exactly what f32 arithmetic gives, so a hook can match a Rust one.
    let f32_fn = lua.create_function(|_, x: f64| Ok(x as f32 as f64)).map_err(err)?;
    prism.raw_set("f32", f32_fn).map_err(err)?;
    prism.set_readonly(true);
    globals.raw_set("prism", prism).map_err(err)?;
    let names: Vec<String> = (globals.pairs::<String, Value>())
        .filter_map(|kv| kv.ok().map(|(k, _)| k))
        .collect();
    for name in names.iter().filter(|n| !GLOBALS.contains(&n.as_str())) {
        globals.raw_set(name.as_str(), Value::Nil).map_err(err)?;
    }
    lua.sandbox(true).map_err(err)?;

    let deadline = Arc::new(AtomicU64::new(u64::MAX));
    let epoch = Instant::now();
    let d = deadline.clone();
    lua.set_interrupt(move |_| {
        if epoch.elapsed().as_nanos() as u64 > d.load(Ordering::Relaxed) {
            Err(mlua::Error::runtime(format!("ran longer than {} ms", HOOK_TIME.as_millis())))
        } else {
            Ok(VmState::Continue)
        }
    });
    let mut vm = Vm {
        lua,
        hooks: HashMap::new(),
        deadline,
        epoch,
    };
    let chunk = vm.lua.load(script.source.as_str()).set_name("=tool.luau");
    let returned: Value = vm.timed(|| chunk.eval()).map_err(err)?;
    let Value::Table(table) = returned else {
        return Err(format!("tool.luau must return a table of hooks, not {}", values::type_of(&returned)));
    };
    for pair in table.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(err)?;
        let key = match &k {
            Value::String(s) => s.to_str().map(|s| s.to_string()).unwrap_or_default(),
            _ => String::new(),
        };
        let Some(hook) = HOOKS.iter().find(|h| **h == key) else {
            let why = match key.as_str() {
                "bake" => " (`bake` isn't supported by this app yet)",
                "lens_warp" | "frame_probe" => " (it is for compiled built-ins only)",
                _ => "",
            };
            return Err(format!("tool.luau: unknown hook `{}`{why}", if key.is_empty() { format!("{k:?}") } else { key }));
        };
        let Value::Function(f) = v else {
            return Err(format!("tool.luau: hook `{hook}` is a {}, not a function", values::type_of(&v)));
        };
        vm.hooks.insert(hook, f);
    }
    if vm.hooks.contains_key("halo") && def.callbacks.halo.is_some() {
        return Err("tool.luau: `halo` is also set in tool.toml".into());
    }
    Ok(vm)
}

/// Checks `def`'s `tool.luau` loads (see [`attach`]) without attaching it.
pub fn check(def: &ToolDef) -> Result<(), String> {
    load(def).map(|_| ())
}

/// Turns `def`'s `tool.luau` into its callbacks; a tool without one is left as it is. Fails
/// when the script doesn't load: it doesn't compile or run, doesn't return a table of known
/// hooks, a hook isn't a function, or `halo` is set in `tool.toml` too.
pub fn attach(def: &mut ToolDef) -> Result<(), String> {
    if def.luau.is_none() {
        return Ok(());
    }
    let vm = load(def)?;
    let has: Vec<&'static str> = vm.hooks.keys().copied().collect();
    let s = Arc::new(Script {
        tool: def.id.clone(),
        name: def.name.clone(),
        specs: def.params.clone(),
        vm: Mutex::new(vm),
    });
    let cb = &mut def.callbacks;
    for hook in has {
        let s = s.clone();
        match hook {
            "halo" => {
                cb.halo = Some(Arc::new(move |p, ctx| {
                    s.call(hook, |lua, f| {
                        let r = f.call::<Value>((s.p(lua, p)?, ctx_to_lua(lua, ctx)?))?;
                        conv(values::count_from_lua(&r, "halo"))
                    })
                    .unwrap_or(0)
                }))
            }
            "bake_size" => {
                // Failing, it asks for nothing: the full resolution.
                cb.bake_size = Some(Arc::new(move |p, ctx| {
                    s.call(hook, |lua, f| {
                        let r = f.call::<Value>((s.p(lua, p)?, ctx_to_lua(lua, ctx)?))?;
                        conv(values::count_from_lua(&r, "bake_size"))
                    })
                    .unwrap_or(u32::MAX)
                }))
            }
            "inverse" | "forward" => {
                let map: prism_core::tool::MapFn = Arc::new(move |p, ctx, pt| {
                    s.call(hook, |lua, f| {
                        let args = (s.p(lua, p)?, ctx_to_lua(lua, ctx)?, pt_to_lua(lua, pt)?);
                        conv(pt_from_lua(&f.call::<Value>(args)?, hook))
                    })
                    .unwrap_or(pt)
                });
                if hook == "inverse" {
                    cb.inverse = Some(map);
                } else {
                    cb.forward = Some(map);
                }
            }
            "bounds" => {
                cb.bounds = Some(Arc::new(move |p, ctx, rect| {
                    s.call(hook, |lua, f| {
                        let args = (s.p(lua, p)?, ctx_to_lua(lua, ctx)?, values::rect_to_lua(lua, rect)?);
                        conv(values::rect_from_lua(&f.call::<Value>(args)?, "bounds"))
                    })
                    .unwrap_or(rect)
                }))
            }
            "handles" => {
                cb.handles = Some(Arc::new(move |p, ctx| {
                    s.call(hook, |lua, f| {
                        let r = f.call::<Value>((s.p(lua, p)?, ctx_to_lua(lua, ctx)?))?;
                        conv(values::handles_from_lua(&r))
                    })
                    .unwrap_or_default()
                }))
            }
            "drag" => {
                cb.drag = Some(Arc::new(move |p, ctx, id, at| {
                    s.mutate(hook, p, |lua, f, t| {
                        f.call::<()>((t, ctx_to_lua(lua, ctx)?, id, pt_to_lua(lua, at)?))
                    })
                }))
            }
            "stroke" => {
                cb.stroke = Some(Arc::new(move |p, ctx, ev| {
                    s.mutate(hook, p, |lua, f, t| {
                        f.call::<()>((t, ctx_to_lua(lua, ctx)?, values::stroke_to_lua(lua, ev)?))
                    })
                }))
            }
            "on_change" => {
                cb.on_change = Some(Arc::new(move |p, ctx, path: &ParamPath| {
                    s.mutate(hook, p, |lua, f, t| {
                        f.call::<()>((t, ctx_to_lua(lua, ctx)?, path.to_string()))
                    })
                }))
            }
            "identity" => {
                cb.identity = Some(Arc::new(move |p| {
                    s.call(hook, |lua, f| match f.call::<Value>(s.p(lua, p)?)? {
                        Value::Boolean(b) => Ok(b),
                        v => conv(Err(format!("identity: expected a boolean, got {}", values::type_of(&v)))),
                    })
                    .unwrap_or(false)
                }))
            }
            "migrate" => {
                cb.migrate = Some(Arc::new(move |from, p| {
                    s.call(hook, |lua, f| match f.call::<Value>((from, s.p(lua, &p)?))? {
                        Value::Table(t) => conv(params_from_lua(&s.specs, &t, &p)),
                        v => conv(Err(format!("migrate: expected the params table, got {}", values::type_of(&v)))),
                    })
                    .ok_or_else(|| format!("{}: migrate failed", s.name))
                }))
            }
            _ => unreachable!("HOOKS lists `{hook}`"),
        }
    }
    Ok(())
}

/// A value conversion's error as a Luau error.
fn conv<T>(r: Conv<T>) -> mlua::Result<T> {
    r.map_err(mlua::Error::runtime)
}

/// What an error says, without mlua's wrapping (`"runtime error: "`, callback causes) and
/// Luau's stack traceback.
fn describe(e: &mlua::Error) -> String {
    let s = match e {
        mlua::Error::RuntimeError(m) => m.clone(),
        mlua::Error::CallbackError { cause, .. } => return describe(cause),
        mlua::Error::MemoryError(_) => format!("used more than {} MB of memory", MEMORY_LIMIT >> 20),
        e => e.to_string(),
    };
    s.lines().next().unwrap_or_default().to_string()
}

/// One package's loaded script, shared by its callbacks.
struct Script {
    tool: ToolId,
    name: String,
    specs: Vec<ParamSpec>,
    vm: Mutex<Vm>,
}

impl Script {
    /// Calls `hook` through `f`, timed. `None` when the tool's hooks are off or the call
    /// fails; a failure is reported ([`take_errors`]).
    fn call<R>(&self, hook: &str, f: impl FnOnce(&Lua, &Function) -> mlua::Result<R>) -> Option<R> {
        if hooks_off(&self.tool) {
            return None;
        }
        let vm = self.vm.lock().unwrap_or_else(|e| e.into_inner());
        let func = vm.hooks.get(hook)?;
        match vm.timed(|| f(&vm.lua, func)) {
            Ok(r) => Some(r),
            Err(e) => {
                report(&self.tool, &self.name, describe(&e));
                None
            }
        }
    }

    /// Calls a hook that mutates params in place (`drag`, `stroke`, `on_change`): `f` gets the
    /// params table, which is checked and written back to `p` afterwards. A failure leaves
    /// `p` as it was.
    fn mutate(
        &self,
        hook: &str,
        p: &mut Params,
        f: impl FnOnce(&Lua, &Function, Table) -> mlua::Result<()>,
    ) {
        let new = self.call(hook, |lua, func| {
            let t = self.p(lua, p)?;
            f(lua, func, t.clone())?;
            conv(params_from_lua(&self.specs, &t, p))
        });
        if let Some(new) = new {
            *p = new;
        }
    }

    /// `p` as a Luau table.
    fn p(&self, lua: &Lua, p: &Params) -> mlua::Result<Table> {
        params_to_lua(lua, &self.specs, p)
    }
}


#[cfg(test)]
mod tests;
