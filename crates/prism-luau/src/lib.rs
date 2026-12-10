//! Luau hooks of tool packages: a package's `tool.luau` ([`ToolDef::luau`]) run as its
//! [`prism_core::tool::Callbacks`]. The format for authors is `docs/formats/tool-luau.md`.
//!
//! Every package gets its own VMs, one per thread calling its hooks (render and UI threads),
//! up to [`MAX_VMS`]: made when a thread first calls, so threads don't wait on each other's
//! calls ([`Pool`]). A VM is sandboxed: only `math`, `string`, `table`, `bit32`, `buffer`,
//! `vector`, the safe base functions and a read-only `prism` table, with read-only globals
//! (`Lua::sandbox`). It may use [`MEMORY_LIMIT`] bytes, and each hook call (and the script's
//! top level) runs at most [`HOOK_TIME`] (`probe` [`PROBE_TIME`], `on_change`
//! [`ON_CHANGE_TIME`]), stopped by Luau's interrupt callback.
//!
//! Scripts are compiled at optimisation level 2 and run as native code where Luau supports
//! it ([`native_code`]); elsewhere they are interpreted. The interrupt callback fires in
//! native code too, at function entries and loop back edges, so the time limits hold.
//!
//! `bake` runs in a second VM of the same script, loaded on the first bake, so a bake running
//! for seconds on a worker thread never blocks the tool's other hooks. Its limits are larger
//! ([`BAKE_TIME`], [`BAKE_MEMORY_LIMIT`], [`BAKE_BUFFERS`]); see [`bake`] for its images, bulk
//! helpers and `prism.ml`.
//!
//! A hook that errors or times out counts as absent for that call: no halo, identity
//! geometry, no handles, params unchanged. The first error of each tool in a session is
//! queued for the app to show ([`take_errors`]), and after [`MAX_ERRORS`] errors that tool's
//! hooks are off until the app restarts. A failing `migrate` is the exception: it fails the
//! migration, and the engine skips the instance (`Skip::MigrateFailed`).

mod bake;
mod maths;
mod values;

pub use bake::{MAX_SIDE, Ml, MlFor, MlKind, MlQuality};

use mlua::chunk::Compiler;
use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value, VmState};
use prism_core::color::Cct;
use prism_core::geom::{Rect, Size};
use prism_core::params::{ParamKind, ParamPath, ParamSpec, ParamValue, Params};
use prism_core::io::{GainMap, LensInfo, LensWarp};
use prism_core::tool::{
    BakeCtx, Blob, Ctx, FrameProbe, LuauScript, ProbeCtx, ToolData, ToolDef, ToolId,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, Weak};
use std::thread::ThreadId;
use std::time::{Duration, Instant};
use values::{Conv, StrokeAdd, ctx_to_lua, params_from_lua, params_to_lua, pt_from_lua, pt_to_lua};

/// Memory one VM may use.
pub const MEMORY_LIMIT: usize = 16 << 20;
/// How long one hook call may run.
pub const HOOK_TIME: Duration = Duration::from_millis(20);
/// How long one `probe` call may run: it reads a whole (small) frame, and runs once per
/// change of what it reads, not per frame drawn.
pub const PROBE_TIME: Duration = Duration::from_millis(100);
/// How long one `on_change` call may run: it runs once per edit, not per frame drawn, and
/// may solve (Geometry's Guided Upright).
pub const ON_CHANGE_TIME: Duration = Duration::from_millis(100);
/// Bytes of image data (4 per sample) a hook VM's live images may hold: the images a
/// `probe` makes (`prism.blob`, `prism.min_filter`). Its input doesn't count.
pub const PROBE_BUFFERS: usize = 16 << 20;
/// How long one `bake` may run Luau code. Time in the bulk helpers and `prism.ml` doesn't
/// count.
pub const BAKE_TIME: Duration = Duration::from_secs(30);
/// Memory a package's bake VM may use. Images live outside it ([`BAKE_BUFFERS`]); this holds
/// the script's tables and the row buffers of `img:rows()`.
pub const BAKE_MEMORY_LIMIT: usize = 64 << 20;
/// Bytes of image data (4 per sample) a bake's live images may hold, besides its input.
pub const BAKE_BUFFERS: usize = 512 << 20;
/// Most VMs one package's hooks run in at once, besides the bake VM. Each holds a copy of the
/// script's state, up to [`MEMORY_LIMIT`].
pub const MAX_VMS: usize = 4;
/// Errors after which a tool's hooks are off until the app restarts.
pub const MAX_ERRORS: u32 = 5;

/// How every `tool.luau` is compiled: optimisation level 2 (inlining, loop unrolling), debug
/// level 1 (line numbers, so errors still name the author's line), and type information for
/// all functions, so native code can use the author's annotations.
fn compiler() -> Compiler {
    Compiler::new().set_optimization_level(2).set_debug_level(1).set_type_info_level(1)
}

/// The table types `prism.d.luau` declares, for the compiler. It takes any type name it
/// doesn't know for userdata, and native code checks a function's annotated arguments on
/// entry: a hook with `ctx: Ctx` got a table, failed the check and ran interpreted, about 2×
/// slower. Prepended to every `tool.luau`; an author's own alias of the same name wins.
/// `Image` is userdata, so it needs none. Kept in step with `prism.d.luau` by a test.
pub(crate) const HOST_TYPES: &str = "type Rect = {} type Lens = {} type LensProfile = {} \
    type GainGrid = {} type Shading = {} type LensWarp = {} type Ctx = {} type Matrix = {} \
    type Shape = any type Handle = {} type StrokeEvent = {} type StrokePoint = {} \
    type Stroke = {} type SubjectOptions = {} type GradientStop = {} \
    type Hooks<P> = {} ";

/// Whether Luau compiles hooks to native code here: on x86-64 with AVX and on arm64.
/// Elsewhere, or when the system refuses executable memory, they are interpreted (slower,
/// same results).
pub fn native_code() -> bool {
    // SAFETY: a query of the CPU and build; it touches no VM.
    unsafe { mlua::ffi::luau_codegen_supported() != 0 }
}

/// Logs once, the first time a VM is made, when hooks will be interpreted.
fn note_native_code() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if !native_code() {
            eprintln!("prism: Luau native code isn't supported here; tool hooks are interpreted");
        }
    });
}

/// The hooks a `tool.luau` may define (API 1).
const HOOKS: [&str; 17] = [
    "halo", "inverse", "forward", "bounds", "handles", "drag", "stroke", "migrate", "on_change",
    "identity", "bake_size", "bake", "probe", "probe_needed", "lens_warp", "status", "pick",
];

/// A lens's vignetting profile from the app's lens database (lensfun, and the user's
/// imported profiles): what `ctx.lens_profile` holds.
#[derive(Clone, Debug, PartialEq)]
pub struct LensProfile {
    /// The lens' display name.
    pub lens: String,
    /// The falloff `1 + k1 r² + k2 r⁴ + k3 r⁶`, `r = 1` at the frame's corners.
    pub k: [f32; 3],
    /// Whether it comes from a profile the user imported.
    pub imported: bool,
}

/// Looks up the lens profile of a context's lens ([`Ctx::lens`], with the user's profiles
/// in [`Ctx::data`]); `prism-tools` implements it over its lensfun database.
pub type LensProfileFor = Arc<dyn Fn(&Ctx) -> Option<LensProfile> + Send + Sync>;

/// What hooks reach of the app beyond `ctx`: the mask models of `prism.ml` and the lens
/// database of `ctx.lens_profile`.
#[derive(Clone)]
pub struct App {
    pub ml: MlFor,
    pub lens_profile: LensProfileFor,
}

impl Default for App {
    /// No models and no lens profiles.
    fn default() -> Self {
        Self {
            ml: Arc::new(|_| None),
            lens_profile: Arc::new(|_| None),
        }
    }
}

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

/// What a VM may use.
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// Per call, and for the script's top level.
    time: Duration,
    /// The VM's heap.
    memory: usize,
    /// Live image data ([`bake::Image`]).
    buffers: usize,
}

/// The limits of the VM that runs every hook but `bake` (`probe` gets [`PROBE_TIME`],
/// `on_change` [`ON_CHANGE_TIME`]).
const HOOK_LIMITS: Limits = Limits {
    time: HOOK_TIME,
    memory: MEMORY_LIMIT,
    buffers: PROBE_BUFFERS,
};

/// The limits of the VM that runs `bake`.
const BAKE_LIMITS: Limits = Limits {
    time: BAKE_TIME,
    memory: BAKE_MEMORY_LIMIT,
    buffers: BAKE_BUFFERS,
};

/// A VM's clock: when the running call must stop. Kept in the VM's app data, so host
/// functions can pause it ([`Clock::pause`]).
#[derive(Clone)]
struct Clock {
    /// In nanoseconds since `epoch`; `u64::MAX` when idle.
    deadline: Arc<AtomicU64>,
    /// The running call's time limit in nanoseconds, for the message when it runs out.
    limit: Arc<AtomicU64>,
    epoch: Instant,
}

impl Clock {
    /// Runs `f`, then moves the deadline on by the time it took: time in host work doesn't
    /// count toward the call's limit.
    fn pause<R>(&self, f: impl FnOnce() -> R) -> R {
        let start = Instant::now();
        let r = f();
        let spent = start.elapsed().as_nanos() as u64;
        let _ = (self.deadline).try_update(Ordering::Relaxed, Ordering::Relaxed, |d| {
            Some(if d == u64::MAX { d } else { d.saturating_add(spent) })
        });
        r
    }
}

/// Runs `f` with `time` on `clock` to finish.
fn timed<R>(clock: &Clock, time: Duration, f: impl FnOnce() -> R) -> R {
    let until = clock.epoch.elapsed() + time;
    clock.limit.store(time.as_nanos() as u64, Ordering::Relaxed);
    (clock.deadline).store(until.as_nanos() as u64, Ordering::Relaxed);
    let r = f();
    clock.deadline.store(u64::MAX, Ordering::Relaxed);
    r
}

/// A sandboxed VM with the script's hooks.
struct Vm {
    lua: Lua,
    hooks: HashMap<&'static str, Function>,
    clock: Clock,
    limits: Limits,
    cache: Cache,
}

impl Vm {
    /// Runs `f` with the VM's time limit to finish.
    fn timed<R>(&self, f: impl FnOnce() -> R) -> R {
        timed(&self.clock, self.limits.time, f)
    }

    /// What an error of this VM says ([`describe`]).
    fn describe(&self, e: &mlua::Error) -> String {
        describe(e, self.limits.memory)
    }
}

/// A duration for messages: "20 ms", "30 s".
fn show(d: Duration) -> String {
    if d.subsec_nanos() == 0 {
        format!("{} s", d.as_secs())
    } else {
        format!("{} ms", d.as_millis())
    }
}

/// Builds a sandboxed VM for `script` and runs its top level. Fails when the script doesn't
/// compile or run, or doesn't return a table of known hooks.
fn load(script: &LuauScript, limits: Limits) -> Result<Vm, String> {
    let err = |e: mlua::Error| format!("tool.luau: {}", describe(&e, limits.memory));
    let libs = StdLib::MATH | StdLib::STRING | StdLib::TABLE | StdLib::BIT | StdLib::BUFFER | StdLib::VECTOR;
    let lua = Lua::new_with(libs, LuaOptions::default()).map_err(err)?;
    lua.set_memory_limit(limits.memory).map_err(err)?;
    lua.set_compiler(compiler());
    // Native code for every chunk loaded from now on (mlua skips it where unsupported).
    note_native_code();
    lua.enable_jit(true);
    let globals = lua.globals();
    let prism = lua.create_table().map_err(err)?;
    prism.raw_set("api", script.api).map_err(err)?;
    // `prism.f32(x)`: `x` rounded to the nearest f32. Rounding after each `+ - * /` of f32
    // values gives exactly what f32 arithmetic gives, so a hook can match a Rust one.
    let f32_fn = lua.create_function(|_, x: f64| Ok(x as f32 as f64)).map_err(err)?;
    prism.raw_set("f32", f32_fn).map_err(err)?;
    bake::register(&lua, &prism).map_err(err)?;
    maths::register(&lua, &prism).map_err(err)?;
    values::register_points(&lua).map_err(err)?;
    prism.set_readonly(true);
    globals.raw_set("prism", prism).map_err(err)?;
    let names: Vec<String> = (globals.pairs::<String, Value>())
        .filter_map(|kv| kv.ok().map(|(k, _)| k))
        .collect();
    for name in names.iter().filter(|n| !GLOBALS.contains(&n.as_str())) {
        globals.raw_set(name.as_str(), Value::Nil).map_err(err)?;
    }
    lua.sandbox(true).map_err(err)?;

    let clock = Clock {
        deadline: Arc::new(AtomicU64::new(u64::MAX)),
        limit: Arc::new(AtomicU64::new(limits.time.as_nanos() as u64)),
        epoch: Instant::now(),
    };
    let c = clock.clone();
    // Luau calls this at every loop back edge and function entry. Reading the clock and the
    // app data each time cost a loop about 40 ns an iteration, so only every 256th call
    // checks: a few µs late at most.
    let ticks = std::sync::atomic::AtomicU32::new(0);
    lua.set_interrupt(move |lua| {
        if !ticks.fetch_add(1, Ordering::Relaxed).is_multiple_of(256) {
            Ok(VmState::Continue)
        } else if c.epoch.elapsed().as_nanos() as u64 > c.deadline.load(Ordering::Relaxed) {
            let limit = Duration::from_nanos(c.limit.load(Ordering::Relaxed));
            Err(mlua::Error::runtime(format!("ran longer than {}", show(limit))))
        } else if (lua.app_data_ref::<bake::BakeState>())
            .is_some_and(|s| s.cancel.load(Ordering::Relaxed))
        {
            Err(mlua::Error::runtime("cancelled"))
        } else {
            Ok(VmState::Continue)
        }
    });
    lua.set_app_data(clock.clone());
    lua.set_app_data(bake::Budget::new(limits.buffers));
    let mut vm = Vm {
        lua,
        hooks: HashMap::new(),
        clock,
        limits,
        cache: Cache::default(),
    };
    // Compiled (and to native code) before the clock starts: only the top level's run counts.
    // HOST_TYPES goes on line 1, so the author's line numbers stay.
    let source = format!("{HOST_TYPES}{}", script.source);
    let chunk = vm.lua.load(source).set_name("=tool.luau");
    let top = chunk.into_function().map_err(err)?;
    let returned: Value = vm.timed(|| top.call(())).map_err(err)?;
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
                "frame_probe" => " (it is `probe` in Luau)",
                _ => "",
            };
            return Err(format!("tool.luau: unknown hook `{}`{why}", if key.is_empty() { format!("{k:?}") } else { key }));
        };
        let Value::Function(f) = v else {
            return Err(format!("tool.luau: hook `{hook}` is a {}, not a function", values::type_of(&v)));
        };
        vm.hooks.insert(hook, f);
    }
    if vm.hooks.contains_key("probe_needed") && !vm.hooks.contains_key("probe") {
        return Err("tool.luau: `probe_needed` without `probe`".into());
    }
    Ok(vm)
}

/// Loads `def`'s script into the VM for its hooks, checked against `def`: `halo` may not be
/// set in both files.
fn load_hooks(def: &ToolDef) -> Result<Vm, String> {
    let script = def.luau.as_ref().ok_or("the tool has no tool.luau")?;
    let vm = load(script, HOOK_LIMITS)?;
    if vm.hooks.contains_key("halo") && def.callbacks.halo.is_some() {
        return Err("tool.luau: `halo` is also set in tool.toml".into());
    }
    if vm.hooks.contains_key("stroke") && strokes_param(&def.params).is_none() {
        return Err("tool.luau: `stroke` needs exactly one `strokes` param in tool.toml".into());
    }
    Ok(vm)
}

/// The key of the one top-level `strokes` param, which `stroke` adds to; `None` when there
/// isn't exactly one.
fn strokes_param(specs: &[ParamSpec]) -> Option<&str> {
    let mut strokes = specs.iter().filter(|s| matches!(s.kind, ParamKind::Strokes));
    match (strokes.next(), strokes.next()) {
        (Some(s), None) => Some(&s.key),
        _ => None,
    }
}

/// Checks `def`'s `tool.luau` loads (see [`attach`]) without attaching it.
pub fn check(def: &ToolDef) -> Result<(), String> {
    load_hooks(def).map(|_| ())
}

/// [`attach_with`] without the app: `prism.ml` finds no models and `ctx.lens_profile` is
/// nil.
pub fn attach(def: &mut ToolDef) -> Result<(), String> {
    attach_with(def, App::default())
}

/// Turns `def`'s `tool.luau` into its callbacks; a tool without one is left as it is. Hooks
/// reach the app's models and lens profiles through `app`. Fails when the script doesn't
/// load: it doesn't compile or run, doesn't return a table of known hooks, a hook isn't a
/// function, `probe_needed` comes without `probe`, or `halo` is set in `tool.toml` too.
pub fn attach_with(def: &mut ToolDef, app: App) -> Result<(), String> {
    attach_limited(def, app, BAKE_LIMITS)
}

/// [`attach_with`], with the bake VM's limits given (tests shorten them).
fn attach_limited(def: &mut ToolDef, app: App, bake_limits: Limits) -> Result<(), String> {
    let Some(luau) = def.luau.clone() else {
        return Ok(());
    };
    let vm = load_hooks(def)?;
    let has: Vec<&'static str> = vm.hooks.keys().copied().collect();
    let s = Arc::new(Script {
        tool: def.id.clone(),
        name: def.name.clone(),
        specs: def.params.clone(),
        pool: Pool::new(vm),
        luau,
        bake_vm: Mutex::new(None),
        bake_limits,
        app,
    });
    let cb = &mut def.callbacks;
    for &hook in &has {
        let s = s.clone();
        match hook {
            "halo" => {
                cb.halo = Some(Arc::new(move |p, ctx| {
                    s.call(hook, |a, f| {
                        let r = f.call::<Value>((a.p(p)?, a.ctx(ctx)?))?;
                        conv(values::count_from_lua(&r, "halo"))
                    })
                    .unwrap_or(0)
                }))
            }
            "bake_size" => {
                // Failing, it asks for nothing: the full resolution. `prism.ml.models` and
                // `prism.ml.input_size` work in it.
                cb.bake_size = Some(Arc::new(move |p, ctx| {
                    s.call(hook, |a, f| {
                        let args = (a.p(p)?, a.ctx(ctx)?);
                        a.lua.set_app_data(bake::BakeState {
                            ml: (s.app.ml)(ctx),
                            cancel: Default::default(),
                        });
                        let r = f.call::<Value>(args);
                        a.lua.remove_app_data::<bake::BakeState>();
                        conv(values::count_from_lua(&r?, "bake_size"))
                    })
                    .unwrap_or(u32::MAX)
                }))
            }
            "inverse" | "forward" => {
                let map: prism_core::tool::MapFn = Arc::new(move |p, ctx, pt| {
                    s.call(hook, |a, f| {
                        let args = (a.p(p)?, a.ctx(ctx)?, pt_to_lua(pt));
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
                    s.call(hook, |a, f| {
                        let args = (a.p(p)?, a.ctx(ctx)?, values::rect_to_lua(a.lua, rect)?);
                        conv(values::rect_from_lua(&f.call::<Value>(args)?, "bounds"))
                    })
                    .unwrap_or(rect)
                }))
            }
            "handles" => {
                cb.handles = Some(Arc::new(move |p, ctx| {
                    s.call(hook, |a, f| {
                        let r = f.call::<Value>((a.p(p)?, a.ctx(ctx)?))?;
                        conv(values::handles_from_lua(&r))
                    })
                    .unwrap_or_default()
                }))
            }
            "drag" => {
                cb.drag = Some(Arc::new(move |p, ctx, id, at| {
                    s.mutate(hook, HOOK_TIME, p, |a, f, t| {
                        f.call::<()>((t, a.ctx(ctx)?, id, pt_to_lua(at)))
                    })
                }))
            }
            "stroke" => {
                // The app owns the strokes: the hook sees the other params and returns what
                // to add, so a move costs the same however many points the strokes hold.
                let key = strokes_param(&s.specs).expect("checked by load_hooks").to_string();
                cb.stroke = Some(Arc::new(move |p, ctx, ev| {
                    let others = Params(p.0.iter().filter(|(k, _)| **k != key).map(|(k, v)| (k.clone(), v.clone())).collect());
                    let add = s.call(hook, |a, f| {
                        let r = f.call::<Value>((a.p(&others)?, a.ctx(ctx)?, values::stroke_to_lua(a.lua, ev)?))?;
                        conv(values::stroke_add_from_lua(&r))
                    });
                    let Some(Some(add)) = add else { return };
                    let strokes = p.0.entry(key.clone()).or_insert_with(|| ParamValue::Strokes(Vec::new()));
                    match (strokes, add) {
                        (ParamValue::Strokes(v), StrokeAdd::Stroke(new)) => v.push(new),
                        (ParamValue::Strokes(v), StrokeAdd::Point(pt)) => {
                            if let Some(last) = v.last_mut() {
                                last.points.push(pt);
                            }
                        }
                        // Not strokes: the instance's params are broken; leave them.
                        _ => {}
                    }
                }))
            }
            "on_change" => {
                cb.on_change = Some(Arc::new(move |p, ctx, path: &ParamPath| {
                    s.mutate(hook, ON_CHANGE_TIME, p, |a, f, t| {
                        f.call::<()>((t, a.ctx(ctx)?, path.to_string()))
                    })
                }))
            }
            "lens_warp" => {
                // Failing, it applies nothing.
                cb.lens_warp = Some(Arc::new(move |p| {
                    s.call(hook, |a, f| {
                        let r = f.call::<Value>(a.p(p)?)?;
                        conv(values::lens_warp_from_lua(&r))
                    })
                    .unwrap_or_default()
                }))
            }
            "identity" => {
                cb.identity = Some(Arc::new(move |p| {
                    s.call(hook, |a, f| match f.call::<Value>(a.p(p)?)? {
                        Value::Boolean(b) => Ok(b),
                        v => conv(Err(format!("identity: expected a boolean, got {}", values::type_of(&v)))),
                    })
                    .unwrap_or(false)
                }))
            }
            "migrate" => {
                cb.migrate = Some(Arc::new(move |from, p| {
                    s.call(hook, |a, f| match f.call::<Value>((from, a.fresh(&p)?))? {
                        Value::Table(t) => conv(params_from_lua(&s.specs, &t, &p)),
                        v => conv(Err(format!("migrate: expected the params table, got {}", values::type_of(&v)))),
                    })
                    .ok_or_else(|| format!("{}: migrate failed", s.name))
                }))
            }
            "probe" => {
                // Without `probe_needed` the input is always developed.
                let needed: prism_core::tool::ProbeNeededFn = if has.contains(&"probe_needed") {
                    let s = s.clone();
                    Arc::new(move |p, ctx| {
                        s.call("probe_needed", |a, f| match f.call::<Value>((a.p(p)?, a.ctx(ctx)?))? {
                            Value::Boolean(b) => Ok(b),
                            v => conv(Err(format!("probe_needed: expected a boolean, got {}", values::type_of(&v)))),
                        })
                        .unwrap_or(true)
                    })
                } else {
                    Arc::new(|_, _| true)
                };
                cb.frame_probe = Some(FrameProbe {
                    needed,
                    compute: Arc::new(move |p, pc: &ProbeCtx| {
                        s.call_timed(hook, PROBE_TIME, |a, f| {
                            // A 0×0 input is the one `probe_needed` said wasn't needed.
                            let img = match pc.input.size.w * pc.input.size.h {
                                0 => Value::Nil,
                                _ => Value::UserData(a.lua.create_userdata(bake::Image::input(pc.input.clone()))?),
                            };
                            let args = (a.p(p)?, a.ctx(&pc.ctx)?, img);
                            // The image helpers work while it runs.
                            a.lua.set_app_data(bake::Pixels { working: pc.working });
                            let r = f.call::<mlua::MultiValue>(args);
                            a.lua.remove_app_data::<bake::Pixels>();
                            let r = conv(values::probe_from_lua(&r?));
                            // Gives the images back to the budget.
                            let _ = a.lua.gc_collect();
                            r
                        })
                        .unwrap_or_default()
                    }),
                });
            }
            // Attached with `probe`.
            "probe_needed" => {}
            "status" => {
                // Failing, it says nothing.
                cb.status = Some(Arc::new(move |p, ctx, probe| {
                    s.call(hook, |a, f| {
                        let probe = match probe {
                            Some(v) => values::probe_stat_to_lua(a.lua, v)?,
                            None => Value::Nil,
                        };
                        match f.call::<Value>((a.p(p)?, a.ctx(ctx)?, probe))? {
                            Value::Nil => Ok(None),
                            Value::String(t) => Ok(Some(t.to_str()?.to_string())),
                            v => conv(Err(format!("status: expected a string or nil, got {}", values::type_of(&v)))),
                        }
                    })
                    .flatten()
                }))
            }
            "pick" => {
                // Failing, it changes nothing and says nothing (the error is reported).
                cb.pick = Some(Arc::new(move |p, ctx, xyz, raw| {
                    s.call(hook, |a, f| {
                        let args = (a.fresh(p)?, a.ctx(ctx)?, values::vec3_to_lua(xyz), raw);
                        let r = f.call::<mlua::MultiValue>(args)?;
                        conv(values::picked_from_lua(&s.specs, &r, p))
                    })
                    .unwrap_or_default()
                }))
            }
            "bake" => {
                // Runs on the thread that called `Engine::bake` (a worker), in its own VM.
                cb.bake = Some(Arc::new(move |cx: BakeCtx| {
                    let s = s.clone();
                    Box::pin(async move { s.bake(cx) })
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
/// Luau's stack traceback; `memory` is the VM's limit. An error a `prism` function raised
/// gets the script line that called it (`tool.luau:3: width must be …`).
fn describe(e: &mlua::Error, memory: usize) -> String {
    let s = match e {
        mlua::Error::RuntimeError(m) => m.clone(),
        mlua::Error::CallbackError { cause, traceback } => {
            let m = describe(cause, memory);
            let line = (traceback.lines().map(str::trim))
                .find_map(|l| l.strip_prefix("tool.luau:"))
                .and_then(|l| l.split(':').next());
            return match line {
                Some(n) if !m.starts_with("tool.luau:") => format!("tool.luau:{n}: {m}"),
                _ => m,
            };
        }
        mlua::Error::MemoryError(_) => format!("used more than {} MB of memory", memory >> 20),
        e => e.to_string(),
    };
    s.lines().next().unwrap_or_default().to_string()
}

/// One package's loaded script, shared by its callbacks.
struct Script {
    tool: ToolId,
    name: String,
    specs: Vec<ParamSpec>,
    /// The VMs every hook but `bake` runs in.
    pool: Pool,
    luau: LuauScript,
    /// The VM `bake` runs in, loaded on the first bake.
    bake_vm: Mutex<Option<Vm>>,
    bake_limits: Limits,
    app: App,
}

impl Script {
    /// Calls `hook` through `f`, timed. `None` when the tool's hooks are off or the call
    /// fails; a failure is reported ([`take_errors`]).
    fn call<R>(&self, hook: &str, f: impl FnOnce(&mut Args, &Function) -> mlua::Result<R>) -> Option<R> {
        self.call_timed(hook, HOOK_TIME, f)
    }

    /// [`Self::call`] with `time` to run.
    fn call_timed<R>(
        &self,
        hook: &str,
        time: Duration,
        f: impl FnOnce(&mut Args, &Function) -> mlua::Result<R>,
    ) -> Option<R> {
        if hooks_off(&self.tool) {
            return None;
        }
        let mut lease = self.lease()?;
        let vm = lease.vm.as_mut().expect("held until dropped");
        let func = vm.hooks.get(hook)?;
        let mut args = Args {
            lua: &vm.lua,
            specs: &self.specs,
            cache: &mut vm.cache,
            lens_profile: &self.app.lens_profile,
        };
        match timed(&vm.clock, time, || f(&mut args, func)) {
            Ok(r) => Some(r),
            Err(e) => {
                report(&self.tool, &self.name, describe(&e, vm.limits.memory));
                None
            }
        }
    }

    /// A VM for this thread from the pool: the one it used last, else a new one while there
    /// are fewer than [`MAX_VMS`], else any idle one, else the first one another thread gives
    /// back. `None` when a new VM fails to load (reported; the script ran differently than
    /// when it was attached, such as past the time limit).
    fn lease(&self) -> Option<VmLease<'_>> {
        let me = std::thread::current().id();
        let pool = &self.pool;
        let mut st = pool.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let idle = match st.idle.iter().position(|(t, _)| *t == me) {
                Some(i) => Some(i),
                None if st.made >= MAX_VMS => st.idle.len().checked_sub(1),
                None => None,
            };
            if let Some(i) = idle {
                let vm = st.idle.swap_remove(i).1;
                return Some(VmLease { pool, vm: Some(vm) });
            }
            if st.made < MAX_VMS {
                st.made += 1;
                drop(st);
                return match load(&self.luau, HOOK_LIMITS) {
                    Ok(vm) => Some(VmLease { pool, vm: Some(vm) }),
                    Err(e) => {
                        pool.state.lock().unwrap_or_else(|e| e.into_inner()).made -= 1;
                        report(&self.tool, &self.name, e);
                        None
                    }
                };
            }
            st = pool.freed.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Runs `bake` on `cx` in the bake VM, timed with the clock paused in host calls. Its
    /// `{name = image}` becomes blobs of the tool's `blob` params. A failure is returned to
    /// the caller (the app shows it with the bake), not counted toward [`MAX_ERRORS`].
    fn bake(&self, cx: BakeCtx) -> Result<Vec<(String, Blob)>, String> {
        if hooks_off(&self.tool) {
            return Err(format!("{}'s hooks are off after {MAX_ERRORS} errors", self.name));
        }
        let mut slot = self.bake_vm.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(load(&self.luau, self.bake_limits)?);
        }
        let vm = slot.as_ref().expect("loaded above");
        let func = vm.hooks.get("bake").ok_or("tool.luau has no bake")?;
        let lua = &vm.lua;
        lua.set_app_data(bake::Pixels { working: cx.working });
        lua.set_app_data(bake::BakeState {
            ml: (self.app.ml)(&cx.ctx),
            cancel: cx.cancel.clone(),
        });
        let r = vm.timed(|| {
            let input = lua.create_userdata(bake::Image::input(cx.input))?;
            let p = params_to_lua(lua, &self.specs, &cx.params)?;
            let ctx = ctx_to_lua(lua, &cx.ctx, &self.app.lens_profile)?;
            let out = func.call::<Value>((input, p, ctx))?;
            conv(bake::blobs_from_lua(&self.specs, &out))
        });
        lua.remove_app_data::<bake::BakeState>();
        lua.remove_app_data::<bake::Pixels>();
        // Gives the images back to the budget.
        let _ = lua.gc_collect();
        r.map_err(|e| vm.describe(&e))
    }

    /// Calls a hook that mutates params in place (`drag`, `on_change`), with `time` to
    /// run: `f` gets a fresh params table, which is checked and written back to `p`
    /// afterwards. A failure leaves `p` as it was.
    fn mutate(
        &self,
        hook: &str,
        time: Duration,
        p: &mut Params,
        f: impl FnOnce(&mut Args, &Function, Table) -> mlua::Result<()>,
    ) {
        let new = self.call_timed(hook, time, |a, func| {
            let t = a.fresh(p)?;
            f(a, func, t.clone())?;
            conv(params_from_lua(a.specs, &t, p))
        });
        if let Some(new) = new {
            *p = new;
        }
    }
}

/// A package's hook VMs ([`Script::lease`]).
struct Pool {
    state: Mutex<PoolState>,
    /// Signalled when a VM is given back.
    freed: Condvar,
}

struct PoolState {
    /// The VMs no call is using, each with the thread that used it last.
    idle: Vec<(ThreadId, Vm)>,
    /// VMs made, idle or in use.
    made: usize,
}

impl Pool {
    /// A pool holding `vm`, the one loaded to check the script.
    fn new(vm: Vm) -> Self {
        let state = PoolState {
            idle: vec![(std::thread::current().id(), vm)],
            made: 1,
        };
        Self {
            state: Mutex::new(state),
            freed: Condvar::new(),
        }
    }
}

/// A VM taken from a [`Pool`], given back when dropped.
struct VmLease<'a> {
    pool: &'a Pool,
    vm: Option<Vm>,
}

impl Drop for VmLease<'_> {
    fn drop(&mut self) {
        if let Some(vm) = self.vm.take() {
            let mut st = self.pool.state.lock().unwrap_or_else(|e| e.into_inner());
            st.idle.push((std::thread::current().id(), vm));
            drop(st);
            self.pool.freed.notify_one();
        }
    }
}

/// A VM's last converted arguments, reused while they still hold: hooks are called over and
/// over with the same params and context (each frame of a drag, each tile of a render).
#[derive(Default)]
struct Cache {
    /// The read-only params table the read-only hooks get, and the params it holds.
    params: Option<(Params, Table)>,
    /// The read-only `ctx` table and what it was made from.
    ctx: Option<(CtxKey, Value)>,
}

/// What a [`Ctx`] is made of, to tell whether a cached `ctx` table still holds: its values,
/// and which lens data and tool data it points to (`ctx.lens`, `ctx.shading` and
/// `ctx.lens_profile` are converted from them). The lens data is held weakly, so a cache
/// keeps no photo's data alive, and no new data can take its address while it is cached.
struct CtxKey {
    scale: f32,
    source_size: Size,
    frame: Rect,
    as_shot: Option<Cct>,
    lens: Option<Weak<LensInfo>>,
    shading: Option<Weak<GainMap>>,
    lens_warp: Option<Weak<LensWarp>>,
    data: ToolData,
}

impl CtxKey {
    fn of(ctx: &Ctx) -> Self {
        Self {
            scale: ctx.scale,
            source_size: ctx.source_size,
            frame: ctx.frame,
            as_shot: ctx.as_shot,
            lens: ctx.lens.as_ref().map(Arc::downgrade),
            shading: ctx.shading.as_ref().map(Arc::downgrade),
            lens_warp: ctx.lens_warp.as_ref().map(Arc::downgrade),
            data: ctx.data.clone(),
        }
    }

    /// Whether `ctx` is the one this key was made of.
    fn holds(&self, ctx: &Ctx) -> bool {
        fn same<T>(w: &Option<Weak<T>>, a: &Option<Arc<T>>) -> bool {
            match (w, a) {
                (None, None) => true,
                (Some(w), Some(a)) => std::ptr::eq(w.as_ptr(), Arc::as_ptr(a)),
                _ => false,
            }
        }
        self.scale.to_bits() == ctx.scale.to_bits()
            && self.source_size == ctx.source_size
            && self.frame == ctx.frame
            && self.as_shot == ctx.as_shot
            && same(&self.lens, &ctx.lens)
            && same(&self.shading, &ctx.shading)
            && same(&self.lens_warp, &ctx.lens_warp)
            && self.data == ctx.data
    }
}

/// What a hook call converts its arguments with: its VM and the VM's [`Cache`].
struct Args<'a> {
    lua: &'a Lua,
    specs: &'a [ParamSpec],
    cache: &'a mut Cache,
    lens_profile: &'a LensProfileFor,
}

impl Args<'_> {
    /// `p` for a hook that only reads it (all but `drag`, `on_change`, `migrate` and `bake`;
    /// `stroke` gets it without its strokes): the VM's cached table, with only the params
    /// that changed since its last call converted again. It is read-only throughout, so a hook can't leave writes in it
    /// for the next call, and nothing is checked or written back afterwards.
    fn p(&mut self, p: &Params) -> mlua::Result<Table> {
        let r = match &mut self.cache.params {
            Some((old, t)) => values::update_params(self.lua, self.specs, old, t, p).map(|_| t.clone()),
            None => params_to_lua(self.lua, self.specs, p).inspect(|t| {
                values::freeze(&Value::Table(t.clone()));
                self.cache.params = Some((p.clone(), t.clone()));
            }),
        };
        if r.is_err() {
            // Half updated: start again next time.
            self.cache.params = None;
        }
        r
    }

    /// `p` as a new table a hook may change.
    fn fresh(&self, p: &Params) -> mlua::Result<Table> {
        params_to_lua(self.lua, self.specs, p)
    }

    /// `ctx` as a read-only table: the VM's cached one while `ctx` is the same
    /// ([`CtxKey::holds`]), else a new one, cached.
    fn ctx(&mut self, ctx: &Ctx) -> mlua::Result<Value> {
        if let Some((k, v)) = &self.cache.ctx
            && k.holds(ctx)
        {
            return Ok(v.clone());
        }
        let v = ctx_to_lua(self.lua, ctx, self.lens_profile)?;
        self.cache.ctx = Some((CtxKey::of(ctx), v.clone()));
        Ok(v)
    }
}


#[cfg(test)]
mod tests;
