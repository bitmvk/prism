mod bake;
mod maths;
mod values;

pub use bake::{MAX_SIDE, Ml, MlFor, MlKind, MlQuality};

use mlua::chunk::Compiler;
use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value, VmState};
use prism_core::color::Cct;
use prism_core::geom::{Rect, Size};
use prism_core::params::{ParamKind, ParamPath, ParamSchema, ParamSpec, ParamValue, Params};
use prism_core::io::{GainMap, LensInfo, LensWarp};
use prism_core::tool::{
    BakeCtx, Blob, Ctx, FrameProbe, LuauScript, ProbeCtx, ToolData, ToolDef, ToolId,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, Weak};
use std::thread::ThreadId;
use std::time::{Duration, Instant};
use values::{Conv, StrokeAdd, ctx_to_lua, params_from_lua, params_to_lua, pt_from_lua, pt_to_lua};

const NO_DEADLINE: u64 = u64::MAX;
const INTERRUPTS_PER_CLOCK_CHECK: u32 = 256;
const FULL_RESOLUTION_BAKE_SIZE: u32 = u32::MAX;

pub const MEMORY_LIMIT: usize = 16 << 20;
pub const HOOK_TIME: Duration = Duration::from_millis(20);
pub const PROBE_TIME: Duration = Duration::from_millis(100);
pub const ON_CHANGE_TIME: Duration = Duration::from_millis(100);
pub const PROBE_BUFFERS: usize = 16 << 20;
pub const BAKE_TIME: Duration = Duration::from_secs(30);
pub const BAKE_MEMORY_LIMIT: usize = 64 << 20;
pub const BAKE_BUFFERS: usize = 512 << 20;
pub const MAX_VMS: usize = 4;
pub const MAX_ERRORS: u32 = 5;

fn compiler() -> Compiler {
    Compiler::new().set_optimization_level(2).set_debug_level(1).set_type_info_level(1)
}

pub(crate) const HOST_TYPES: &str = "type Rect = {} type Lens = {} type LensProfile = {} \
    type GainGrid = {} type Shading = {} type LensWarp = {} type Ctx = {} type Matrix = {} \
    type Shape = any type Handle = {} type StrokeEvent = {} type StrokePoint = {} \
    type Stroke = {} type SubjectOptions = {} type GradientStop = {} \
    type Hooks<P> = {} ";

pub fn native_code() -> bool {
    unsafe { mlua::ffi::luau_codegen_supported() != 0 }
}

fn note_native_code() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if !native_code() {
            eprintln!("prism: Luau native code isn't supported here; tool hooks are interpreted");
        }
    });
}

const HOOKS: [&str; 17] = [
    "halo", "inverse", "forward", "bounds", "handles", "drag", "stroke", "migrate", "on_change",
    "identity", "bake_size", "bake", "probe", "probe_needed", "lens_warp", "status", "pick",
];

#[derive(Clone, Debug, PartialEq)]
pub struct LensProfile {
    pub lens: String,
    pub k: [f32; 3],
    pub imported: bool,
}

pub type LensProfileFor = Arc<dyn Fn(&Ctx) -> Option<LensProfile> + Send + Sync>;

#[derive(Clone)]
pub struct App {
    pub ml: MlFor,
    pub lens_profile: LensProfileFor,
}

impl Default for App {
    fn default() -> Self {
        Self {
            ml: Arc::new(|_| None),
            lens_profile: Arc::new(|_| None),
        }
    }
}

const GLOBALS: [&str; 28] = [
    "math", "string", "table", "bit32", "buffer", "vector", "prism", "_G", "_VERSION", "assert",
    "error", "getmetatable", "ipairs", "next", "pairs", "pcall", "rawequal", "rawget", "rawlen",
    "rawset", "select", "setmetatable", "tonumber", "tostring", "type", "typeof", "unpack",
    "xpcall",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookError {
    pub tool: ToolId,
    pub name: String,
    pub message: String,
}

impl std::fmt::Display for HookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

#[derive(Default)]
struct Errors {
    counts: HashMap<ToolId, u32>,
    queued: Vec<HookError>,
}

fn errors() -> MutexGuard<'static, Errors> {
    static ERRORS: LazyLock<Mutex<Errors>> = LazyLock::new(Mutex::default);
    ERRORS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn take_errors() -> Vec<HookError> {
    std::mem::take(&mut errors().queued)
}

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

#[derive(Clone, Copy, Debug)]
struct Limits {
    time_per_call: Duration,
    heap_bytes: usize,
    live_image_bytes: usize,
}

const HOOK_LIMITS: Limits = Limits {
    time_per_call: HOOK_TIME,
    heap_bytes: MEMORY_LIMIT,
    live_image_bytes: PROBE_BUFFERS,
};

const BAKE_LIMITS: Limits = Limits {
    time_per_call: BAKE_TIME,
    heap_bytes: BAKE_MEMORY_LIMIT,
    live_image_bytes: BAKE_BUFFERS,
};

#[derive(Clone)]
struct Clock {
    deadline_ns_since_epoch: Arc<AtomicU64>,
    limit_ns: Arc<AtomicU64>,
    epoch: Instant,
}

impl Clock {
    fn pause<R>(&self, f: impl FnOnce() -> R) -> R {
        let start = Instant::now();
        let r = f();
        let spent = start.elapsed().as_nanos() as u64;
        let _ = (self.deadline_ns_since_epoch).try_update(Ordering::Relaxed, Ordering::Relaxed, |d| {
            Some(if d == NO_DEADLINE { d } else { d.saturating_add(spent) })
        });
        r
    }
}

fn timed<R>(clock: &Clock, time: Duration, f: impl FnOnce() -> R) -> R {
    let until = clock.epoch.elapsed() + time;
    clock.limit_ns.store(time.as_nanos() as u64, Ordering::Relaxed);
    (clock.deadline_ns_since_epoch).store(until.as_nanos() as u64, Ordering::Relaxed);
    let r = f();
    clock.deadline_ns_since_epoch.store(NO_DEADLINE, Ordering::Relaxed);
    r
}

struct Vm {
    lua: Lua,
    hooks: HashMap<&'static str, Function>,
    clock: Clock,
    limits: Limits,
    cache: Cache,
}

impl Vm {
    fn timed<R>(&self, f: impl FnOnce() -> R) -> R {
        timed(&self.clock, self.limits.time_per_call, f)
    }

    fn describe(&self, e: &mlua::Error) -> String {
        describe(e, self.limits.heap_bytes)
    }
}

fn format_duration(d: Duration) -> String {
    if d.subsec_nanos() == 0 {
        format!("{} s", d.as_secs())
    } else {
        format!("{} ms", d.as_millis())
    }
}

fn load(script: &LuauScript, limits: Limits) -> Result<Vm, String> {
    let err = |e: mlua::Error| format!("tool.luau: {}", describe(&e, limits.heap_bytes));
    let libs = StdLib::MATH | StdLib::STRING | StdLib::TABLE | StdLib::BIT | StdLib::BUFFER | StdLib::VECTOR;
    let lua = Lua::new_with(libs, LuaOptions::default()).map_err(err)?;
    lua.set_memory_limit(limits.heap_bytes).map_err(err)?;
    lua.set_compiler(compiler());
    note_native_code();
    lua.enable_jit(true);
    let globals = lua.globals();
    let prism = lua.create_table().map_err(err)?;
    prism.raw_set("api", script.api).map_err(err)?;
    let f32_fn = lua.create_function(|_, x: f64| Ok(round_to_nearest_f32(x))).map_err(err)?;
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
        deadline_ns_since_epoch: Arc::new(AtomicU64::new(NO_DEADLINE)),
        limit_ns: Arc::new(AtomicU64::new(limits.time_per_call.as_nanos() as u64)),
        epoch: Instant::now(),
    };
    let c = clock.clone();
    let ticks = std::sync::atomic::AtomicU32::new(0);
    lua.set_interrupt(move |lua| {
        if !ticks.fetch_add(1, Ordering::Relaxed).is_multiple_of(INTERRUPTS_PER_CLOCK_CHECK) {
            Ok(VmState::Continue)
        } else if c.epoch.elapsed().as_nanos() as u64 > c.deadline_ns_since_epoch.load(Ordering::Relaxed) {
            let limit = Duration::from_nanos(c.limit_ns.load(Ordering::Relaxed));
            Err(mlua::Error::runtime(format!("ran longer than {}", format_duration(limit))))
        } else if (lua.app_data_ref::<bake::BakeState>())
            .is_some_and(|s| s.cancel.load(Ordering::Relaxed))
        {
            Err(mlua::Error::runtime("cancelled"))
        } else {
            Ok(VmState::Continue)
        }
    });
    lua.set_app_data(clock.clone());
    lua.set_app_data(bake::Budget::new(limits.live_image_bytes));
    let mut vm = Vm {
        lua,
        hooks: HashMap::new(),
        clock,
        limits,
        cache: Cache::default(),
    };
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

fn strokes_param(specs: &[ParamSpec]) -> Option<&str> {
    let mut strokes = specs.iter().filter(|s| matches!(s.kind, ParamKind::Strokes));
    match (strokes.next(), strokes.next()) {
        (Some(s), None) => Some(&s.key),
        _ => None,
    }
}

pub fn check(def: &ToolDef) -> Result<(), String> {
    load_hooks(def).map(|_| ())
}

pub fn attach(def: &mut ToolDef) -> Result<(), String> {
    attach_with(def, App::default())
}

pub fn attach_with(def: &mut ToolDef, app: App) -> Result<(), String> {
    attach_limited(def, app, BAKE_LIMITS)
}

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
                        let r = f.call::<Value>((a.read_only_params(p)?, a.ctx(ctx)?))?;
                        conv(values::count_from_lua(&r, "halo"))
                    })
                    .unwrap_or(0)
                }))
            }
            "bake_size" => {
                cb.bake_size = Some(Arc::new(move |p, ctx| {
                    s.call(hook, |a, f| {
                        let args = (a.read_only_params(p)?, a.ctx(ctx)?);
                        a.lua.set_app_data(bake::BakeState {
                            ml: (s.app.ml)(ctx),
                            cancel: Default::default(),
                        });
                        let r = f.call::<Value>(args);
                        a.lua.remove_app_data::<bake::BakeState>();
                        conv(values::count_from_lua(&r?, "bake_size"))
                    })
                    .unwrap_or(FULL_RESOLUTION_BAKE_SIZE)
                }))
            }
            "inverse" | "forward" => {
                let map: prism_core::tool::MapFn = Arc::new(move |p, ctx, pt| {
                    s.call(hook, |a, f| {
                        let args = (a.read_only_params(p)?, a.ctx(ctx)?, pt_to_lua(pt));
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
                        let args = (a.read_only_params(p)?, a.ctx(ctx)?, values::rect_to_lua(a.lua, rect)?);
                        conv(values::rect_from_lua(&f.call::<Value>(args)?, "bounds"))
                    })
                    .unwrap_or(rect)
                }))
            }
            "handles" => {
                cb.handles = Some(Arc::new(move |p, ctx| {
                    s.call(hook, |a, f| {
                        let r = f.call::<Value>((a.read_only_params(p)?, a.ctx(ctx)?))?;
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
                let key = strokes_param(&s.specs).expect("checked by load_hooks").to_string();
                cb.stroke = Some(Arc::new(move |p, ctx, ev| {
                    let add = s.call(hook, |a, f| {
                        let others = a.read_only_params_without(p, &key)?;
                        let r = f.call::<Value>((others, a.ctx(ctx)?, values::stroke_to_lua(a.lua, ev)?))?;
                        conv(values::stroke_add_from_lua(&r))
                    });
                    let Some(Some(add)) = add else { return };
                    if p.strokes_mut(&key).is_none() {
                        let path = ParamPath::key(&key);
                        s.specs
                            .write_result(p, &path, ParamValue::Strokes(Vec::new()))
                            .expect("load_hooks checked that the key is a strokes param");
                    }
                    let strokes = p.strokes_mut(&key).expect("written above as strokes");
                    match add {
                        StrokeAdd::Stroke(new) => strokes.push(new),
                        StrokeAdd::Point(pt) => {
                            if let Some(last) = strokes.last_mut() {
                                last.points.push(pt);
                            }
                        }
                    }
                }))
            }
            "on_change" => {
                cb.on_change = Some(Arc::new(move |p, ctx, path: &ParamPath| {
                    let proposed = s.try_propose(hook, ON_CHANGE_TIME, p, |a, f, t| {
                        f.call::<()>((t, a.ctx(ctx)?, path.to_string()))
                    })?;
                    Ok(proposed.unwrap_or_else(|| p.clone()))
                }))
            }
            "lens_warp" => {
                cb.lens_warp = Some(Arc::new(move |p| {
                    s.call(hook, |a, f| {
                        let r = f.call::<Value>(a.read_only_params(p)?)?;
                        conv(values::lens_warp_from_lua(&r))
                    })
                    .unwrap_or_default()
                }))
            }
            "identity" => {
                cb.identity = Some(Arc::new(move |p| {
                    s.call(hook, |a, f| match f.call::<Value>(a.read_only_params(p)?)? {
                        Value::Boolean(b) => Ok(b),
                        v => conv(Err(format!("identity: expected a boolean, got {}", values::type_of(&v)))),
                    })
                    .unwrap_or(false)
                }))
            }
            "migrate" => {
                cb.migrate = Some(Arc::new(move |from, p| {
                    s.call(hook, |a, f| match f.call::<Value>((from, a.writable_params(&p)?))? {
                        Value::Table(t) => conv(params_from_lua(&s.specs, &t, &p)),
                        v => conv(Err(format!("migrate: expected the params table, got {}", values::type_of(&v)))),
                    })
                    .ok_or_else(|| format!("{}: migrate failed", s.name))
                }))
            }
            "probe" => {
                let needed: prism_core::tool::ProbeNeededFn = if has.contains(&"probe_needed") {
                    let s = s.clone();
                    Arc::new(move |p, ctx| {
                        s.call("probe_needed", |a, f| match f.call::<Value>((a.read_only_params(p)?, a.ctx(ctx)?))? {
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
                            let img = match pc.input.size.w * pc.input.size.h {
                                0 => Value::Nil,
                                _ => Value::UserData(a.lua.create_userdata(bake::Image::input(pc.input.clone()))?),
                            };
                            let args = (a.read_only_params(p)?, a.ctx(&pc.ctx)?, img);
                            a.lua.set_app_data(bake::Pixels { working: pc.working });
                            let r = f.call::<mlua::MultiValue>(args);
                            a.lua.remove_app_data::<bake::Pixels>();
                            let r = conv(values::probe_from_lua(&r?));
                            return_images_to_budget(a.lua);
                            r
                        })
                        .unwrap_or_default()
                    }),
                });
            }
            "probe_needed" => {}
            "status" => {
                cb.status = Some(Arc::new(move |p, ctx, probe| {
                    s.call(hook, |a, f| {
                        let probe = match probe {
                            Some(v) => values::probe_stat_to_lua(a.lua, v)?,
                            None => Value::Nil,
                        };
                        match f.call::<Value>((a.read_only_params(p)?, a.ctx(ctx)?, probe))? {
                            Value::Nil => Ok(None),
                            Value::String(t) => Ok(Some(t.to_str()?.to_string())),
                            v => conv(Err(format!("status: expected a string or nil, got {}", values::type_of(&v)))),
                        }
                    })
                    .flatten()
                }))
            }
            "pick" => {
                cb.pick = Some(Arc::new(move |p, ctx, xyz, raw| {
                    s.call(hook, |a, f| {
                        let args = (a.writable_params(p)?, a.ctx(ctx)?, values::vec3_to_lua(xyz), raw);
                        let r = f.call::<mlua::MultiValue>(args)?;
                        conv(values::picked_from_lua(&s.specs, &r, p))
                    })
                    .unwrap_or_default()
                }))
            }
            "bake" => {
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

fn round_to_nearest_f32(x: f64) -> f64 {
    x as f32 as f64
}

fn return_images_to_budget(lua: &Lua) {
    let _ = lua.gc_collect();
}

fn conv<T>(r: Conv<T>) -> mlua::Result<T> {
    r.map_err(mlua::Error::runtime)
}

fn describe(e: &mlua::Error, heap_limit_bytes: usize) -> String {
    let s = match e {
        mlua::Error::RuntimeError(m) => m.clone(),
        mlua::Error::CallbackError { cause, traceback } => {
            let m = describe(cause, heap_limit_bytes);
            let line = (traceback.lines().map(str::trim))
                .find_map(|l| l.strip_prefix("tool.luau:"))
                .and_then(|l| l.split(':').next());
            return match line {
                Some(n) if !m.starts_with("tool.luau:") => format!("tool.luau:{n}: {m}"),
                _ => m,
            };
        }
        mlua::Error::MemoryError(_) => format!("used more than {} MB of memory", heap_limit_bytes >> 20),
        e => e.to_string(),
    };
    s.lines().next().unwrap_or_default().to_string()
}

struct Script {
    tool: ToolId,
    name: String,
    specs: ParamSchema,
    pool: Pool,
    luau: LuauScript,
    bake_vm: Mutex<Option<Vm>>,
    bake_limits: Limits,
    app: App,
}

impl Script {
    fn call<R>(&self, hook: &str, f: impl FnOnce(&mut Args, &Function) -> mlua::Result<R>) -> Option<R> {
        self.call_timed(hook, HOOK_TIME, f)
    }

    fn call_timed<R>(
        &self,
        hook: &str,
        time: Duration,
        f: impl FnOnce(&mut Args, &Function) -> mlua::Result<R>,
    ) -> Option<R> {
        self.try_call_timed(hook, time, f).ok().flatten()
    }

    fn try_call_timed<R>(
        &self,
        hook: &str,
        time: Duration,
        f: impl FnOnce(&mut Args, &Function) -> mlua::Result<R>,
    ) -> Result<Option<R>, String> {
        if hooks_off(&self.tool) {
            return Ok(None);
        }
        let mut lease = self.lease().ok_or_else(|| format!("{}'s Luau did not load", self.name))?;
        let vm = lease.vm.as_mut().expect("held until dropped");
        let Some(func) = vm.hooks.get(hook) else {
            return Ok(None);
        };
        let mut args = Args {
            lua: &vm.lua,
            specs: &self.specs,
            cache: &mut vm.cache,
            lens_profile: &self.app.lens_profile,
        };
        match timed(&vm.clock, time, || f(&mut args, func)) {
            Ok(r) => Ok(Some(r)),
            Err(e) => {
                let message = describe(&e, vm.limits.heap_bytes);
                report(&self.tool, &self.name, message.clone());
                Err(message)
            }
        }
    }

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
        return_images_to_budget(lua);
        r.map_err(|e| vm.describe(&e))
    }

    fn mutate(
        &self,
        hook: &str,
        time: Duration,
        p: &mut Params,
        f: impl FnOnce(&mut Args, &Function, Table) -> mlua::Result<()>,
    ) {
        if let Some(new) = self.propose(hook, time, p, f) {
            *p = new;
        }
    }

    fn propose(
        &self,
        hook: &str,
        time: Duration,
        p: &Params,
        f: impl FnOnce(&mut Args, &Function, Table) -> mlua::Result<()>,
    ) -> Option<Params> {
        self.try_propose(hook, time, p, f).ok().flatten()
    }

    fn try_propose(
        &self,
        hook: &str,
        time: Duration,
        p: &Params,
        f: impl FnOnce(&mut Args, &Function, Table) -> mlua::Result<()>,
    ) -> Result<Option<Params>, String> {
        self.try_call_timed(hook, time, |a, func| {
            let t = a.writable_params(p)?;
            f(a, func, t.clone())?;
            conv(params_from_lua(a.specs, &t, p))
        })
    }
}

struct Pool {
    state: Mutex<PoolState>,
    freed: Condvar,
}

struct PoolState {
    idle: Vec<(ThreadId, Vm)>,
    made: usize,
}

impl Pool {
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

#[derive(Default)]
struct Cache {
    params: Option<(BTreeMap<String, ParamValue>, Table)>,
    ctx: Option<(CtxKey, Value)>,
}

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

struct Args<'a> {
    lua: &'a Lua,
    specs: &'a ParamSchema,
    cache: &'a mut Cache,
    lens_profile: &'a LensProfileFor,
}

impl Args<'_> {
    fn read_only_params(&mut self, p: &Params) -> mlua::Result<Table> {
        self.read_only(Box::new(p.iter()))
    }

    fn read_only_params_without(&mut self, p: &Params, hidden: &str) -> mlua::Result<Table> {
        self.read_only(Box::new(p.iter().filter(move |(k, _)| *k != hidden)))
    }

    fn read_only(&mut self, entries: values::Entries) -> mlua::Result<Table> {
        let r = match &mut self.cache.params {
            Some((old, t)) => values::update_params(self.lua, self.specs, old, t, entries).map(|_| t.clone()),
            None => {
                let entries: Vec<_> = entries.collect();
                let seen = entries.iter().map(|(k, v)| (k.to_string(), (*v).clone())).collect();
                values::entries_to_lua(self.lua, self.specs, Box::new(entries.into_iter())).inspect(|t| {
                    values::freeze(&Value::Table(t.clone()));
                    self.cache.params = Some((seen, t.clone()));
                })
            }
        };
        if r.is_err() {
            self.cache.params = None;
        }
        r
    }

    fn writable_params(&self, p: &Params) -> mlua::Result<Table> {
        params_to_lua(self.lua, self.specs, p)
    }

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
