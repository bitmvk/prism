mod bake;
mod host_types;
mod maths;
mod values;

pub use bake::{MAX_SIDE, MlFor};
use prism_core::host::{HostData, LensProfile};

use mlua::chunk::Compiler;
use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value, VmState};
use prism_core::CameraCalibration;
use prism_core::color::Cct;
use prism_core::geom::{Rect, Size};
use prism_core::io::{GainMap, LensInfo, LensWarp};
use prism_core::params::{
    ParamKind, ParamPath, ParamSchema, ParamSpec, ParamWrites, Params, StrokeEdit,
};
use prism_core::tool::{
    BakeCtx, Baked, Blob, Caller, Ctx, FrameProbe, Handle, Hook, HookError, HookFault, HookResult,
    HostCapability, LuauScript, ProbeCtx, ProbeValue, Recorded, ToolDef,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::ThreadId;
use std::time::{Duration, Instant};
use values::{Conv, Migrations, StrokeAdd, ctx_to_lua, params_to_lua, pt_from_lua, pt_to_lua};

const ROUND_TO_NEAREST_F32: &str = r#"
local vector_holding_f32s = vector.create
return function(x: number): number
  if type(x) ~= "number" then
    error(`prism.f32: expected a number, got {typeof(x)}`, 2)
  end
  return vector_holding_f32s(x, 0, 0).x
end
"#;

const NO_DEADLINE: u64 = u64::MAX;
const STEPS_PER_BACKSTOP_CHECK: u64 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Steps(pub u64);

pub const HOOK_STEPS: Steps = Steps(1_000_000);
pub const PROBE_STEPS: Steps = Steps(10_000_000);
pub const ON_CHANGE_STEPS: Steps = Steps(2_000_000);
pub const MIGRATE_STEPS: Steps = Steps(2_000_000);
pub const BAKE_STEPS: Steps = Steps(1_000_000_000);
pub const A_PLAN_SCRIPT_IS_STOPPED_AT_A_STEP_AFTER: Duration = Duration::from_secs(120);
pub const A_GESTURE_SCRIPT_IS_STOPPED_AT_A_STEP_AFTER: Duration = Duration::from_secs(2);

fn stopped_at_a_step_after(caller: Caller) -> Duration {
    match caller {
        Caller::Plan => A_PLAN_SCRIPT_IS_STOPPED_AT_A_STEP_AFTER,
        Caller::Gesture => A_GESTURE_SCRIPT_IS_STOPPED_AT_A_STEP_AFTER,
    }
}
pub const MEMORY_LIMIT: usize = 16 << 20;
pub const PROBE_BUFFERS: usize = 16 << 20;
pub const BAKE_MEMORY_LIMIT: usize = 64 << 20;
pub const BAKE_BUFFERS: usize = 512 << 20;
pub const MAX_VMS: usize = 4;

fn compiler() -> Compiler {
    Compiler::new()
        .set_optimization_level(2)
        .set_debug_level(1)
        .set_type_info_level(1)
}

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

pub type LensProfileFor = Arc<dyn Fn(&Ctx) -> Option<LensProfile> + Send + Sync>;

#[derive(Clone)]
pub struct Host {
    pub ml: Option<MlFor>,
    pub lens_profiles: Option<LensProfileFor>,
}

impl Host {
    pub fn without_capabilities() -> Self {
        Self {
            ml: None,
            lens_profiles: None,
        }
    }

    fn offers(&self, capability: HostCapability) -> bool {
        match capability {
            HostCapability::Ml => self.ml.is_some(),
            HostCapability::LensProfiles => self.lens_profiles.is_some(),
        }
    }

    fn narrowed_to(&self, tool: &str, needs: &[HostCapability]) -> Result<Self, String> {
        if let Some(missing) = needs.iter().find(|&&c| !self.offers(c)) {
            return Err(format!(
                "{tool} needs the host's `{}`, which this host does not give",
                missing.name()
            ));
        }
        Ok(Self {
            ml: self
                .ml
                .clone()
                .filter(|_| needs.contains(&HostCapability::Ml)),
            lens_profiles: self
                .lens_profiles
                .clone()
                .filter(|_| needs.contains(&HostCapability::LensProfiles)),
        })
    }

    fn ml_for(&self, ctx: &Ctx) -> bake::MlAccess {
        match &self.ml {
            None => bake::MlAccess::Undeclared,
            Some(ml) => bake::MlAccess::Declared(ml(ctx)),
        }
    }
}

const GLOBALS: [&str; 28] = [
    "math",
    "string",
    "table",
    "bit32",
    "buffer",
    "vector",
    "prism",
    "_G",
    "_VERSION",
    "assert",
    "error",
    "getmetatable",
    "ipairs",
    "next",
    "pairs",
    "pcall",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "select",
    "setmetatable",
    "tonumber",
    "tostring",
    "type",
    "typeof",
    "unpack",
    "xpcall",
];

#[derive(Clone, Copy, Debug)]
struct Limits {
    steps_per_call: Steps,
    heap_bytes: usize,
    live_image_bytes: usize,
}

const HOOK_LIMITS: Limits = Limits {
    steps_per_call: HOOK_STEPS,
    heap_bytes: MEMORY_LIMIT,
    live_image_bytes: PROBE_BUFFERS,
};

const BAKE_LIMITS: Limits = Limits {
    steps_per_call: BAKE_STEPS,
    heap_bytes: BAKE_MEMORY_LIMIT,
    live_image_bytes: BAKE_BUFFERS,
};

#[derive(Clone)]
struct Meter {
    steps_left: Arc<AtomicU64>,
    budget: Arc<AtomicU64>,
    stop_at_ns_since_epoch: Arc<AtomicU64>,
    stop_after: Arc<AtomicU64>,
    epoch: Instant,
    cancel: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl Meter {
    fn new() -> Self {
        Self {
            steps_left: Arc::new(AtomicU64::new(u64::MAX)),
            budget: Arc::new(AtomicU64::new(u64::MAX)),
            stop_at_ns_since_epoch: Arc::new(AtomicU64::new(NO_DEADLINE)),
            stop_after: Arc::new(AtomicU64::new(NO_DEADLINE)),
            epoch: Instant::now(),
            cancel: Arc::default(),
        }
    }

    fn stopped_by(&self, cancel: Option<Arc<AtomicBool>>) {
        *self.cancel.lock().unwrap_or_else(|e| e.into_inner()) = cancel;
    }

    fn cancelled(&self) -> bool {
        (self
            .cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref())
        .is_some_and(|c| c.load(Ordering::Relaxed))
    }

    fn metered<R>(&self, budget: Steps, stop_after: Duration, f: impl FnOnce() -> R) -> R {
        let stop_at = self.epoch.elapsed() + stop_after;
        self.budget.store(budget.0, Ordering::Relaxed);
        self.steps_left.store(budget.0, Ordering::Relaxed);
        self.stop_after
            .store(stop_after.as_millis() as u64, Ordering::Relaxed);
        self.stop_at_ns_since_epoch
            .store(stop_at.as_nanos() as u64, Ordering::Relaxed);
        let r = f();
        self.steps_left.store(u64::MAX, Ordering::Relaxed);
        self.stop_at_ns_since_epoch
            .store(NO_DEADLINE, Ordering::Relaxed);
        r
    }

    fn step(&self) -> Result<(), mlua::Error> {
        let left = self.steps_left.fetch_sub(1, Ordering::Relaxed);
        if left == 0 {
            self.steps_left.store(0, Ordering::Relaxed);
            let budget = self.budget.load(Ordering::Relaxed);
            return Err(mlua::Error::external(OverBudget(format!(
                "ran past its budget of {budget} steps"
            ))));
        }
        if !left.is_multiple_of(STEPS_PER_BACKSTOP_CHECK) {
            return Ok(());
        }
        if self.cancelled() {
            return Err(mlua::Error::runtime("cancelled"));
        }
        if self.epoch.elapsed().as_nanos() as u64
            > self.stop_at_ns_since_epoch.load(Ordering::Relaxed)
        {
            let ms = self.stop_after.load(Ordering::Relaxed);
            return Err(mlua::Error::external(TimedOut(format!(
                "ran longer than {ms} ms"
            ))));
        }
        Ok(())
    }
}

struct Vm {
    lua: Lua,
    hooks: HashMap<Hook, Function>,
    migrations: Migrations,
    meter: Meter,
    limits: Limits,
    cache: Cache,
}

impl Vm {
    fn metered<R>(&self, f: impl FnOnce() -> R) -> R {
        self.meter.metered(
            self.limits.steps_per_call,
            A_PLAN_SCRIPT_IS_STOPPED_AT_A_STEP_AFTER,
            f,
        )
    }

    fn describe(&self, e: &mlua::Error) -> String {
        describe(e, self.limits.heap_bytes)
    }
}

enum Compiled {
    Bytecode(Vec<u8>),
    SourceThatDoesNotCompile(String),
}

impl Compiled {
    fn of(script: &LuauScript) -> Self {
        let source = format!("{}{}", host_types::declarations(), script.source);
        match compiler().compile(&source) {
            Ok(bytecode) => Self::Bytecode(bytecode),
            Err(_) => Self::SourceThatDoesNotCompile(source),
        }
    }

    fn chunk(&self) -> &[u8] {
        match self {
            Self::Bytecode(bytecode) => bytecode,
            Self::SourceThatDoesNotCompile(source) => source.as_bytes(),
        }
    }
}

fn load(compiled: &Compiled, schema: &ParamSchema, limits: Limits) -> Result<Vm, String> {
    let err = |e: mlua::Error| format!("tool.luau: {}", describe(&e, limits.heap_bytes));
    let libs = StdLib::MATH
        | StdLib::STRING
        | StdLib::TABLE
        | StdLib::BIT
        | StdLib::BUFFER
        | StdLib::VECTOR;
    let lua = Lua::new_with(libs, LuaOptions::default()).map_err(err)?;
    lua.set_memory_limit(limits.heap_bytes).map_err(err)?;
    lua.set_compiler(compiler());
    note_native_code();
    lua.enable_jit(true);
    let globals = lua.globals();
    let prism = lua.create_table().map_err(err)?;
    let rounds_to_f32: Function = (lua.load(ROUND_TO_NEAREST_F32).set_name("=prism.f32"))
        .eval()
        .map_err(err)?;
    prism.raw_set("f32", rounds_to_f32).map_err(err)?;
    values::register_writes(&lua, &prism, schema).map_err(err)?;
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

    let meter = Meter::new();
    let m = meter.clone();
    lua.set_interrupt(move |_| {
        m.step()?;
        Ok(VmState::Continue)
    });
    lua.set_app_data(bake::Budget::new(limits.live_image_bytes));
    let mut vm = Vm {
        lua,
        hooks: HashMap::new(),
        migrations: Migrations::default(),
        meter,
        limits,
        cache: Cache::default(),
    };
    let chunk = vm.lua.load(compiled.chunk()).set_name("=tool.luau");
    let top = chunk.into_function().map_err(err)?;
    let returned: Value = vm.metered(|| top.call(())).map_err(err)?;
    let Value::Table(table) = returned else {
        return Err(format!(
            "tool.luau must return a table of hooks, not {}",
            values::type_of(&returned)
        ));
    };
    for pair in table.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(err)?;
        let key = match &k {
            Value::String(s) => s.to_str().map(|s| s.to_string()).unwrap_or_default(),
            _ => String::new(),
        };
        let Some(hook) = Hook::named(&key) else {
            let why = match key.as_str() {
                "frame_probe" => " (it is `probe` in Luau)",
                _ => "",
            };
            return Err(format!(
                "tool.luau: unknown hook `{}`{why}",
                if key.is_empty() {
                    format!("{k:?}")
                } else {
                    key
                }
            ));
        };
        if hook == Hook::Migrate {
            vm.migrations = Migrations::from_lua(&v)?;
            continue;
        }
        let Value::Function(f) = v else {
            return Err(format!(
                "tool.luau: hook `{hook}` is a {}, not a function",
                values::type_of(&v)
            ));
        };
        vm.hooks.insert(hook, f);
    }
    if vm.hooks.contains_key(&Hook::ProbeNeeded) && !vm.hooks.contains_key(&Hook::Probe) {
        return Err("tool.luau: `probe_needed` without `probe`".into());
    }
    Ok(vm)
}

fn load_hooks(def: &ToolDef) -> Result<Vm, String> {
    let script = def.luau.as_ref().ok_or("the tool has no tool.luau")?;
    load_hooks_compiled(def, &Compiled::of(script))
}

fn load_hooks_compiled(def: &ToolDef, compiled: &Compiled) -> Result<Vm, String> {
    let vm = load(compiled, &def.params, HOOK_LIMITS)?;
    if vm.hooks.contains_key(&Hook::Stroke) && strokes_param(&def.params).is_none() {
        return Err("tool.luau: `stroke` needs exactly one `strokes` param in tool.toml".into());
    }
    Ok(vm)
}

fn strokes_param(specs: &[ParamSpec]) -> Option<&str> {
    let mut strokes = specs
        .iter()
        .filter(|s| matches!(s.kind, ParamKind::Strokes));
    match (strokes.next(), strokes.next()) {
        (Some(s), None) => Some(&s.key),
        _ => None,
    }
}

pub fn check(def: &ToolDef) -> Result<(), String> {
    load_hooks(def).map(|_| ())
}

pub fn attach(def: &mut ToolDef, host: &Host) -> Result<(), String> {
    attach_limited(def, host, BAKE_LIMITS)
}

fn attach_limited(def: &mut ToolDef, host: &Host, bake_limits: Limits) -> Result<(), String> {
    let Some(luau) = def.luau.clone() else {
        return Ok(());
    };
    let host = host.narrowed_to(&def.name, &luau.needs)?;
    let compiled = Compiled::of(&luau);
    let vm = load_hooks_compiled(def, &compiled)?;
    let mut has: Vec<Hook> = vm.hooks.keys().copied().collect();
    if !vm.migrations.is_empty() {
        has.push(Hook::Migrate);
    }
    let migration_steps_from = vm.migrations.steps_from();
    let s = Arc::new(Script {
        name: def.name.clone(),
        specs: Arc::new(def.params.clone()),
        pool: Pool::new(vm),
        compiled,
        bake_vm: Mutex::new(None),
        bake_limits,
        host,
    });
    let cb = &mut def.callbacks;
    for &hook in &has {
        let s = s.clone();
        match hook {
            Hook::Reach => cb.set_reach(Arc::new(move |caller, p, ctx, pass| {
                s.call(caller, hook, |a, f| {
                    let r = f.call::<Value>((a.read_only_params(p)?, a.ctx(ctx)?, pass))?;
                    conv(values::length_from_lua(&r, "reach"))
                })
            })),
            Hook::BakeSize => cb.set_bake_size(Arc::new(move |p, ctx| {
                let log = values::ReadLog::default();
                let host_reads = bake::HostReadLog::default();
                let value = s.call(Caller::Plan, hook, |a, f| {
                    let args = (
                        values::recording_reads(a.lua, &s.specs, a.read_only_params(p)?, &log)?,
                        a.ctx(ctx)?,
                    );
                    a.lua.set_app_data(bake::BakeState {
                        ml: s.host.ml_for(ctx),
                        host_reads: host_reads.clone(),
                    });
                    let r = f.call::<Value>(args);
                    a.lua.remove_app_data::<bake::BakeState>();
                    conv(values::count_from_lua(&r?, "bake_size"))
                })?;
                Ok(Recorded::new(value, log.reads(), host_reads.reads()))
            })),
            Hook::Inverse | Hook::Forward => {
                let map: prism_core::tool::MapFn = Arc::new(move |caller, p, ctx| {
                    let (built_in, point_map) =
                        s.with_vm_numbered(AnyVm, caller, HOOK_STEPS, |a, hooks, _| {
                            let build = hooks.get(&hook).expect(
                                "a callback is attached only for a hook the script defines",
                            );
                            a.point_map(hook, build, p, ctx)
                        })?;
                    let s = s.clone();
                    let planned: prism_core::tool::PointMap =
                        Arc::new(move |point_caller, points| {
                            let (_, mapped) = s.with_vm_numbered(
                                built_in,
                                point_caller,
                                HOOK_STEPS,
                                |_, _, _| {
                                    (points.iter())
                                        .map(|&pt| {
                                            conv(pt_from_lua(
                                                &point_map.call::<Value>(pt_to_lua(pt))?,
                                                hook.name(),
                                            ))
                                        })
                                        .collect()
                                },
                            )?;
                            Ok(mapped)
                        });
                    Ok(planned)
                });
                if hook == Hook::Inverse {
                    cb.set_inverse(map);
                } else {
                    cb.set_forward(map);
                }
            }
            Hook::Bounds => cb.set_bounds(Arc::new(move |caller, p, ctx, rect| {
                s.call(caller, hook, |a, f| {
                    let args = (
                        a.read_only_params(p)?,
                        a.ctx(ctx)?,
                        values::rect_to_lua(a.lua, rect)?,
                    );
                    conv(values::rect_from_lua(&f.call::<Value>(args)?, "bounds"))
                })
            })),
            Hook::Handles => cb.set_handles(Arc::new(move |caller, p, ctx| {
                s.call(caller, hook, |a, f| {
                    let args = (a.read_only_params(p)?, a.ctx(ctx)?);
                    let seen = a.cache.inputs;
                    if let Some((at, outcome)) = &a.cache.handles
                        && *at == seen
                    {
                        return outcome.clone();
                    }
                    let outcome = f
                        .call::<Value>(args)
                        .and_then(|r| conv(values::handles_from_lua(&r)));
                    if explained_by_its_inputs(&outcome) {
                        a.cache.handles = Some((seen, outcome.clone()));
                    }
                    outcome
                })
            })),
            Hook::Drag => cb.set_drag(Arc::new(move |caller, p, ctx, id, at| {
                s.call(caller, hook, |a, f| {
                    let r =
                        f.call::<Value>((a.read_only_params(p)?, a.ctx(ctx)?, id, pt_to_lua(at)))?;
                    conv(values::writes_from_lua(a.lua, a.specs, &r, p, "drag"))
                })
            })),
            Hook::Stroke => {
                let key = strokes_param(&s.specs)
                    .expect("checked by load_hooks")
                    .to_string();
                cb.set_stroke(Arc::new(move |caller, p, ctx, ev| {
                    let add = s.call(caller, hook, |a, f| {
                        let others = a.read_only_params_without(p, &key)?;
                        let r = f.call::<Value>((
                            others,
                            a.ctx(ctx)?,
                            values::stroke_to_lua(a.lua, ev)?,
                        ))?;
                        conv(values::stroke_add_from_lua(&r))
                    })?;
                    let Some(add) = add else { return Ok(()) };
                    let edit = match add {
                        StrokeAdd::Stroke(new) => StrokeEdit::Begin(new),
                        StrokeAdd::Point(pt) => StrokeEdit::AddPoint(pt),
                    };
                    s.specs
                        .edit_strokes(p, &key, edit)
                        .map_err(|e| format!("stroke: {e}").into())
                }))
            }
            Hook::OnChange => {
                cb.set_on_change(Arc::new(move |caller, p, ctx, path: &ParamPath, was| {
                    s.call_metered(caller, hook, ON_CHANGE_STEPS, |a, f| {
                        let was = values::read_only_value(a.lua, a.specs, path, was)?;
                        let r = f.call::<Value>((
                            a.read_only_params(p)?,
                            a.ctx(ctx)?,
                            path.to_string(),
                            was,
                        ))?;
                        conv(values::writes_from_lua(a.lua, a.specs, &r, p, "on_change"))
                    })
                }))
            }
            Hook::LensWarp => cb.set_lens_warp(Arc::new(move |caller, p| {
                s.call(caller, hook, |a, f| {
                    let r = f.call::<Value>(a.read_only_params(p)?)?;
                    conv(values::lens_warp_from_lua(&r))
                })
            })),
            Hook::Identity => cb.set_identity(Arc::new(move |caller, p| {
                s.call(caller, hook, |a, f| {
                    match f.call::<Value>(a.read_only_params(p)?)? {
                        Value::Boolean(b) => Ok(b),
                        v => conv(Err(format!(
                            "identity: expected a boolean, got {}",
                            values::type_of(&v)
                        ))),
                    }
                })
            })),
            Hook::Migrate => cb.set_migrate(prism_core::tool::Migrations {
                steps_from: migration_steps_from.clone(),
                run: Arc::new(move |from, p| {
                    s.with_vm(Caller::Plan, MIGRATE_STEPS, |a, _, migrations| {
                        let tree = params_to_lua(a.lua, a.specs, &p)?;
                        migrations.run(a.lua, from, &tree)?;
                        conv(values::migrated_params_from_lua(a.specs, &tree, &p))
                    })
                }),
            }),
            Hook::Probe => {
                let needed: Option<prism_core::tool::ProbeNeededFn> =
                    has.contains(&Hook::ProbeNeeded).then(|| {
                        let s = s.clone();
                        let needed: prism_core::tool::ProbeNeededFn = Arc::new(move |p, ctx| {
                            s.call(Caller::Plan, Hook::ProbeNeeded, |a, f| {
                                match f.call::<Value>((a.read_only_params(p)?, a.ctx(ctx)?))? {
                                    Value::Boolean(b) => Ok(b),
                                    v => conv(Err(format!(
                                        "probe_needed: expected a boolean, got {}",
                                        values::type_of(&v)
                                    ))),
                                }
                            })
                        });
                        needed
                    });
                cb.set_frame_probe(FrameProbe {
                    needed,
                    compute: Arc::new(move |p, pc: &ProbeCtx| {
                        let log = values::ReadLog::default();
                        let value = s.call_metered(Caller::Plan, hook, PROBE_STEPS, |a, f| {
                            let img = match pc.input.size.w * pc.input.size.h {
                                0 => Value::Nil,
                                _ => Value::UserData(
                                    a.lua
                                        .create_userdata(bake::Image::input(pc.input.clone()))?,
                                ),
                            };
                            let params = values::recording_reads(
                                a.lua,
                                &s.specs,
                                a.read_only_params(p)?,
                                &log,
                            )?;
                            let args = (params, a.ctx(&pc.ctx)?, img);
                            a.lua.set_app_data(bake::Pixels {
                                working: pc.working,
                            });
                            let r = f.call::<mlua::MultiValue>(args);
                            a.lua.remove_app_data::<bake::Pixels>();
                            let r = conv(values::probe_from_lua(&r?));
                            return_images_to_budget(a.lua);
                            r
                        });
                        Recorded::new(value, log.reads(), Default::default())
                    }),
                });
            }
            Hook::ProbeNeeded => {}
            Hook::Status => cb.set_status(Arc::new(move |caller, p, ctx, probe| {
                s.call(caller, hook, |a, f| {
                    let args = (a.read_only_params(p)?, a.ctx(ctx)?);
                    let seen = a.cache.inputs;
                    if let Some((at, at_probe, outcome)) = &a.cache.status
                        && *at == seen
                        && at_probe.as_ref() == probe
                    {
                        return outcome.clone();
                    }
                    let probe_value = match probe {
                        Some(v) => values::probe_stat_to_lua(a.lua, v)?,
                        None => Value::Nil,
                    };
                    let outcome = f
                        .call::<Value>((args.0, args.1, probe_value))
                        .and_then(|r| match r {
                            Value::Nil => Ok(None),
                            Value::String(t) => Ok(Some(t.to_str()?.to_string())),
                            v => conv(Err(format!(
                                "status: expected a string or nil, got {}",
                                values::type_of(&v)
                            ))),
                        });
                    if explained_by_its_inputs(&outcome) {
                        a.cache.status = Some((seen, probe.cloned(), outcome.clone()));
                    }
                    outcome
                })
            })),
            Hook::Pick => cb.set_pick(Arc::new(move |caller, p, ctx, xyz, raw| {
                s.call(caller, hook, |a, f| {
                    let args = (
                        a.read_only_params(p)?,
                        a.ctx(ctx)?,
                        values::vec3_to_lua(xyz),
                        raw,
                    );
                    let r = f.call::<mlua::MultiValue>(args)?;
                    conv(values::picked_from_lua(a.lua, a.specs, &r, p))
                })
            })),
            Hook::Uncropped => cb.set_uncropped(Arc::new(move |caller, p| {
                s.call(caller, hook, |a, f| {
                    let args = a.read_only_params(p)?;
                    a.cached_crop_writes(hook, |a| {
                        let r = f.call::<Value>(args)?;
                        conv(values::writes_from_lua(a.lua, a.specs, &r, p, hook.name()))
                    })
                })
            })),
            Hook::Cropping => cb.set_cropping(Arc::new(move |caller, p, ctx| {
                s.call(caller, hook, |a, f| {
                    let args = (a.read_only_params(p)?, a.ctx(ctx)?);
                    a.cached_crop_writes(hook, |a| {
                        let r = f.call::<Value>(args)?;
                        conv(values::writes_from_lua(a.lua, a.specs, &r, p, hook.name()))
                    })
                })
            })),
            Hook::Cropped | Hook::OnCtxChange => {
                let writes: prism_core::tool::WritesFn = Arc::new(move |caller, p, ctx| {
                    s.call(caller, hook, |a, f| {
                        let r = f.call::<Value>((a.read_only_params(p)?, a.ctx(ctx)?))?;
                        conv(values::writes_from_lua(a.lua, a.specs, &r, p, hook.name()))
                    })
                });
                match hook {
                    Hook::Cropped => cb.set_cropped(writes),
                    _ => cb.set_on_ctx_change(writes),
                }
            }
            Hook::FillBlocked => cb.set_fill_blocked(Arc::new(move |caller, p, ctx| {
                s.call(caller, hook, |a, f| {
                    match f.call::<Value>((a.read_only_params(p)?, a.ctx(ctx)?))? {
                        Value::Nil => Ok(None),
                        Value::String(t) => Ok(Some(t.to_str()?.to_string())),
                        v => conv(Err(format!(
                            "fill_blocked: expected a string or nil, got {}",
                            values::type_of(&v)
                        ))),
                    }
                })
            })),
            Hook::Framings => cb.set_framings(Arc::new(move |caller, p, ctx| {
                s.call(caller, hook, |a, f| {
                    let r = f.call::<Value>((a.read_only_params(p)?, a.ctx(ctx)?))?;
                    conv(values::framings_from_lua(&r))
                })
            })),
            Hook::Bake => cb.set_bake(Arc::new(move |cx: BakeCtx| {
                let s = s.clone();
                Box::pin(async move { s.bake(cx) })
            })),
        }
    }
    Ok(())
}

fn return_images_to_budget(lua: &Lua) {
    let _ = lua.gc_collect();
}

fn explained_by_its_inputs<T>(outcome: &mlua::Result<T>) -> bool {
    outcome
        .as_ref()
        .err()
        .is_none_or(|e| fault_of(e).explained_by_its_inputs())
}

fn conv<T>(r: Conv<T>) -> mlua::Result<T> {
    r.map_err(mlua::Error::runtime)
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct TimedOut(String);

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct OverBudget(String);

fn fault_of(e: &mlua::Error) -> HookFault {
    match e {
        mlua::Error::ExternalError(e) if e.downcast_ref::<TimedOut>().is_some() => {
            HookFault::TimedOut
        }
        mlua::Error::ExternalError(e) if e.downcast_ref::<OverBudget>().is_some() => {
            HookFault::OverBudget
        }
        mlua::Error::CallbackError { cause, .. } => fault_of(cause),
        mlua::Error::MemoryError(_) => HookFault::OutOfMemory,
        _ => HookFault::Errored,
    }
}

fn hook_error(e: &mlua::Error, heap_limit_bytes: usize) -> HookError {
    HookError {
        reason: describe(e, heap_limit_bytes),
        fault: fault_of(e),
    }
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
        mlua::Error::MemoryError(_) => {
            format!("used more than {} MB of memory", heap_limit_bytes >> 20)
        }
        e => e.to_string(),
    };
    s.lines().next().unwrap_or_default().to_string()
}

struct Script {
    name: String,
    specs: Arc<ParamSchema>,
    pool: Pool,
    compiled: Compiled,
    bake_vm: Mutex<Option<Vm>>,
    bake_limits: Limits,
    host: Host,
}

impl Script {
    fn call<R>(
        &self,
        caller: Caller,
        hook: Hook,
        f: impl FnOnce(&mut Args, &Function) -> mlua::Result<R>,
    ) -> HookResult<R> {
        self.call_metered(caller, hook, HOOK_STEPS, f)
    }

    fn call_metered<R>(
        &self,
        caller: Caller,
        hook: Hook,
        budget: Steps,
        f: impl FnOnce(&mut Args, &Function) -> mlua::Result<R>,
    ) -> HookResult<R> {
        self.with_vm(caller, budget, |a, hooks, _| {
            f(
                a,
                hooks
                    .get(&hook)
                    .expect("a callback is attached only for a hook the script defines"),
            )
        })
    }

    fn with_vm<R>(
        &self,
        caller: Caller,
        budget: Steps,
        f: impl FnOnce(&mut Args, &HashMap<Hook, Function>, &Migrations) -> mlua::Result<R>,
    ) -> HookResult<R> {
        let lease = self.lease(AnyVm)?;
        Self::in_lease(lease, &self.specs, &self.host, caller, budget, f).map(|(_, r)| r)
    }

    fn with_vm_numbered<R>(
        &self,
        which: impl WhichVm,
        caller: Caller,
        budget: Steps,
        f: impl FnOnce(&mut Args, &HashMap<Hook, Function>, &Migrations) -> mlua::Result<R>,
    ) -> HookResult<(VmNumber, R)> {
        let lease = self.lease(which)?;
        Self::in_lease(lease, &self.specs, &self.host, caller, budget, f)
    }

    fn in_lease<R>(
        mut lease: VmLease<'_>,
        specs: &ParamSchema,
        host: &Host,
        caller: Caller,
        budget: Steps,
        f: impl FnOnce(&mut Args, &HashMap<Hook, Function>, &Migrations) -> mlua::Result<R>,
    ) -> HookResult<(VmNumber, R)> {
        let number = lease.number;
        let vm = lease.vm.as_mut().expect("held until dropped");
        let mut args = Args {
            lua: &vm.lua,
            specs,
            cache: &mut vm.cache,
            lens_profiles: &host.lens_profiles,
        };
        let (hooks, migrations) = (&vm.hooks, &vm.migrations);
        vm.meter
            .metered(budget, stopped_at_a_step_after(caller), || {
                f(&mut args, hooks, migrations)
            })
            .map(|r| (number, r))
            .map_err(|e| hook_error(&e, vm.limits.heap_bytes))
    }

    fn lease(&self, which: impl WhichVm) -> HookResult<VmLease<'_>> {
        self.pool
            .lease(which, || load(&self.compiled, &self.specs, HOOK_LIMITS))
            .map_err(|refused| match refused {
                LeaseRefused::DidNotLoad(e) => HookError {
                    reason: format!("{}'s Luau did not load: {e}", self.name),
                    fault: HookFault::DidNotLoad,
                },
                LeaseRefused::NeverLoaded(n) => HookError {
                    reason: format!("{}'s Luau VM {} did not load", self.name, n.0),
                    fault: HookFault::DidNotLoad,
                },
            })
    }

    fn bake(&self, cx: BakeCtx) -> Baked {
        let log = values::ReadLog::default();
        let host_reads = bake::HostReadLog::default();
        let value = self.bake_reading(cx, &log, &host_reads);
        Recorded::new(value, log.reads(), host_reads.reads())
    }

    fn bake_reading(
        &self,
        cx: BakeCtx,
        log: &values::ReadLog,
        host_reads: &bake::HostReadLog,
    ) -> Result<Vec<(String, Blob)>, String> {
        let mut slot = self.bake_vm.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(load(&self.compiled, &self.specs, self.bake_limits)?);
        }
        let vm = slot.as_ref().expect("loaded above");
        let func = vm.hooks.get(&Hook::Bake).ok_or("tool.luau has no bake")?;
        let lua = &vm.lua;
        lua.set_app_data(bake::Pixels {
            working: cx.working,
        });
        lua.set_app_data(bake::BakeState {
            ml: self.host.ml_for(&cx.ctx),
            host_reads: host_reads.clone(),
        });
        vm.meter.stopped_by(Some(cx.cancel.clone()));
        let r = vm.metered(|| {
            let input = lua.create_userdata(bake::Image::input(cx.input))?;
            let p = values::recording_reads(
                lua,
                &self.specs,
                params_to_lua(lua, &self.specs, &cx.params)?,
                log,
            )?;
            let ctx = ctx_to_lua(lua, &cx.ctx, &self.host.lens_profiles)?;
            let out = func.call::<Value>((input, p, ctx))?;
            conv(bake::blobs_from_lua(&self.specs, &out))
        });
        vm.meter.stopped_by(None);
        lua.remove_app_data::<bake::BakeState>();
        lua.remove_app_data::<bake::Pixels>();
        return_images_to_budget(lua);
        r.map_err(|e| vm.describe(&e))
    }
}

enum Slot {
    Empty,
    Loading,
    Idle {
        last_used_by: Option<ThreadId>,
        vm: Box<Vm>,
        returned: u64,
    },
    Leased,
}

struct PoolState {
    slots: [Slot; MAX_VMS],
    returns: u64,
}

impl PoolState {
    fn lease_idle(&mut self, number: VmNumber) -> Vm {
        match std::mem::replace(&mut self.slots[number.0], Slot::Leased) {
            Slot::Idle { vm, .. } => *vm,
            _ => unreachable!("a VM is leased only from an idle slot"),
        }
    }

    fn idle_of(&self, thread: ThreadId) -> Option<VmNumber> {
        self.numbers_where(
            |slot| matches!(slot, Slot::Idle { last_used_by: Some(t), .. } if *t == thread),
        )
    }

    fn loaded_and_never_leased(&self) -> Option<VmNumber> {
        self.numbers_where(|slot| {
            matches!(
                slot,
                Slot::Idle {
                    last_used_by: None,
                    ..
                }
            )
        })
    }

    fn most_recently_returned(&self) -> Option<VmNumber> {
        let returned = |n: &usize| match self.slots[*n] {
            Slot::Idle { returned, .. } => Some(returned),
            _ => None,
        };
        (0..MAX_VMS)
            .filter(|n| returned(n).is_some())
            .max_by_key(returned)
            .map(VmNumber)
    }

    fn give_back(&mut self, number: VmNumber, vm: Vm) {
        self.returns += 1;
        self.slots[number.0] = Slot::Idle {
            last_used_by: Some(std::thread::current().id()),
            vm: Box::new(vm),
            returned: self.returns,
        };
    }

    fn empty(&self) -> Option<VmNumber> {
        self.numbers_where(|slot| matches!(slot, Slot::Empty))
    }

    fn numbers_where(&self, mut pick: impl FnMut(&Slot) -> bool) -> Option<VmNumber> {
        self.slots.iter().position(&mut pick).map(VmNumber)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VmNumber(usize);

enum Pick {
    Lease(VmNumber),
    Load(VmNumber),
    Wait,
    NeverLoaded(VmNumber),
}

trait WhichVm {
    fn pick(&self, st: &PoolState) -> Pick;
}

struct AnyVm;

impl WhichVm for AnyVm {
    fn pick(&self, st: &PoolState) -> Pick {
        let mine =
            (st.idle_of(std::thread::current().id())).or_else(|| st.loaded_and_never_leased());
        match (mine, st.empty(), st.most_recently_returned()) {
            (Some(n), _, _) => Pick::Lease(n),
            (None, Some(n), _) => Pick::Load(n),
            (None, None, Some(n)) => Pick::Lease(n),
            (None, None, None) => Pick::Wait,
        }
    }
}

impl WhichVm for VmNumber {
    fn pick(&self, st: &PoolState) -> Pick {
        match st.slots[self.0] {
            Slot::Idle { .. } => Pick::Lease(*self),
            Slot::Empty => Pick::NeverLoaded(*self),
            Slot::Loading | Slot::Leased => Pick::Wait,
        }
    }
}

#[derive(Debug)]
enum LeaseRefused {
    DidNotLoad(String),
    NeverLoaded(VmNumber),
}

struct Pool {
    state: Mutex<PoolState>,
    freed: Condvar,
}

impl Pool {
    fn new(vm: Vm) -> Self {
        let mut slots = std::array::from_fn(|_| Slot::Empty);
        slots[0] = Slot::Idle {
            last_used_by: None,
            vm: Box::new(vm),
            returned: 0,
        };
        Self {
            state: Mutex::new(PoolState { slots, returns: 0 }),
            freed: Condvar::new(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lease(
        &self,
        which: impl WhichVm,
        load: impl FnOnce() -> Result<Vm, String>,
    ) -> Result<VmLease<'_>, LeaseRefused> {
        let mut st = self.state();
        loop {
            match which.pick(&st) {
                Pick::Lease(number) => {
                    let vm = st.lease_idle(number);
                    return Ok(VmLease {
                        pool: self,
                        number,
                        vm: Some(vm),
                    });
                }
                Pick::Load(number) => {
                    st.slots[number.0] = Slot::Loading;
                    drop(st);
                    return self.load_into(number, load);
                }
                Pick::NeverLoaded(number) => return Err(LeaseRefused::NeverLoaded(number)),
                Pick::Wait => st = self.freed.wait(st).unwrap_or_else(|e| e.into_inner()),
            }
        }
    }

    fn load_into(
        &self,
        number: VmNumber,
        load: impl FnOnce() -> Result<Vm, String>,
    ) -> Result<VmLease<'_>, LeaseRefused> {
        let loading = LoadingSlot {
            pool: self,
            number,
            filled: false,
        };
        match load() {
            Ok(vm) => Ok(loading.filled_with(vm)),
            Err(e) => Err(LeaseRefused::DidNotLoad(e)),
        }
    }
}

struct LoadingSlot<'a> {
    pool: &'a Pool,
    number: VmNumber,
    filled: bool,
}

impl<'a> LoadingSlot<'a> {
    fn filled_with(mut self, vm: Vm) -> VmLease<'a> {
        self.pool.state().slots[self.number.0] = Slot::Leased;
        self.filled = true;
        VmLease {
            pool: self.pool,
            number: self.number,
            vm: Some(vm),
        }
    }
}

impl Drop for LoadingSlot<'_> {
    fn drop(&mut self) {
        if !self.filled {
            self.pool.state().slots[self.number.0] = Slot::Empty;
            self.pool.freed.notify_all();
        }
    }
}

struct VmLease<'a> {
    pool: &'a Pool,
    number: VmNumber,
    vm: Option<Vm>,
}

impl Drop for VmLease<'_> {
    fn drop(&mut self) {
        if let Some(vm) = self.vm.take() {
            self.pool.state().give_back(self.number, vm);
            self.pool.freed.notify_all();
        }
    }
}

#[derive(Default)]
struct Cache {
    params: Option<(values::ShownParams, Table)>,
    ctx: Option<(CtxKey, Value)>,
    inputs: InputsSeen,
    point_maps: HashMap<Hook, (InputsSeen, Function)>,
    handles: Option<(InputsSeen, mlua::Result<Vec<Handle>>)>,
    status: Option<(InputsSeen, Option<ProbeValue>, mlua::Result<Option<String>>)>,
    crop_writes: HashMap<Hook, (InputsSeen, mlua::Result<ParamWrites>)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct InputsSeen(u64);

impl InputsSeen {
    fn changed(&mut self) {
        self.0 += 1;
    }
}

struct CtxKey {
    scale: f32,
    source_size: Size,
    frame: Rect,
    as_shot: Option<Cct>,
    camera: Option<Weak<CameraCalibration>>,
    lens: Option<Weak<LensInfo>>,
    shading: Option<Weak<GainMap>>,
    lens_warp: Option<Weak<LensWarp>>,
    host: HostData,
}

impl CtxKey {
    fn of(ctx: &Ctx) -> Self {
        Self {
            scale: ctx.scale,
            source_size: ctx.source_size,
            frame: ctx.frame,
            as_shot: ctx.as_shot,
            camera: ctx.camera.as_ref().map(Arc::downgrade),
            lens: ctx.lens.as_ref().map(Arc::downgrade),
            shading: ctx.shading.as_ref().map(Arc::downgrade),
            lens_warp: ctx.lens_warp.as_ref().map(Arc::downgrade),
            host: ctx.host.clone(),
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
            && same(&self.camera, &ctx.camera)
            && same(&self.lens, &ctx.lens)
            && same(&self.shading, &ctx.shading)
            && same(&self.lens_warp, &ctx.lens_warp)
            && self.host == ctx.host
    }
}

struct Args<'a> {
    lua: &'a Lua,
    specs: &'a ParamSchema,
    cache: &'a mut Cache,
    lens_profiles: &'a Option<LensProfileFor>,
}

impl Args<'_> {
    fn read_only_params(&mut self, p: &Params) -> mlua::Result<Table> {
        self.read_only(values::ShownParams {
            params: p.clone(),
            hidden: None,
        })
    }

    fn read_only_params_without(&mut self, p: &Params, hidden: &str) -> mlua::Result<Table> {
        self.read_only(values::ShownParams {
            params: p.clone(),
            hidden: Some(hidden.to_string()),
        })
    }

    fn read_only(&mut self, shown: values::ShownParams) -> mlua::Result<Table> {
        let r = match &mut self.cache.params {
            Some((old, t)) => {
                values::update_params(self.lua, self.specs, old, t, shown).map(|table| {
                    if table == values::ParamsTable::Updated {
                        self.cache.inputs.changed();
                    }
                    t.clone()
                })
            }
            None => {
                self.cache.inputs.changed();
                values::entries_to_lua(self.lua, self.specs, shown.entries()).inspect(|t| {
                    values::freeze(&Value::Table(t.clone()));
                    self.cache.params = Some((shown, t.clone()));
                })
            }
        };
        if r.is_err() {
            self.cache.params = None;
        }
        r
    }

    fn params_owned_by_the_planned_map(&self, p: &Params) -> mlua::Result<Table> {
        let t = params_to_lua(self.lua, self.specs, p)?;
        values::freeze(&Value::Table(t.clone()));
        Ok(t)
    }

    fn ctx(&mut self, ctx: &Ctx) -> mlua::Result<Value> {
        if let Some((k, v)) = &self.cache.ctx
            && k.holds(ctx)
        {
            return Ok(v.clone());
        }
        let v = ctx_to_lua(self.lua, ctx, self.lens_profiles)?;
        self.cache.ctx = Some((CtxKey::of(ctx), v.clone()));
        self.cache.inputs.changed();
        Ok(v)
    }

    fn cached_crop_writes(
        &mut self,
        hook: Hook,
        call: impl FnOnce(&mut Self) -> mlua::Result<ParamWrites>,
    ) -> mlua::Result<ParamWrites> {
        let seen = self.cache.inputs;
        if let Some((at, outcome)) = self.cache.crop_writes.get(&hook)
            && *at == seen
        {
            return outcome.clone();
        }
        let outcome = call(self);
        if explained_by_its_inputs(&outcome) {
            self.cache.crop_writes.insert(hook, (seen, outcome.clone()));
        }
        outcome
    }

    fn point_map(
        &mut self,
        hook: Hook,
        build: &Function,
        p: &Params,
        ctx: &Ctx,
    ) -> mlua::Result<Function> {
        self.read_only_params(p)?;
        let ctx = self.ctx(ctx)?;
        let seen = self.cache.inputs;
        if let Some((at, built)) = self.cache.point_maps.get(&hook)
            && *at == seen
        {
            return Ok(built.clone());
        }
        match build.call::<Value>((self.params_owned_by_the_planned_map(p)?, ctx))? {
            Value::Function(built) => {
                self.cache.point_maps.insert(hook, (seen, built.clone()));
                Ok(built)
            }
            v => conv(Err(format!(
                "{hook}: expected the function that maps one point, got {}",
                values::type_of(&v)
            ))),
        }
    }
}

#[cfg(test)]
mod tests;
