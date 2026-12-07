//! LiteRT (Google's on-device runtime, formerly TensorFlow Lite) through its C API, loaded at
//! run time from `libLiteRt.so` (on Android, from the APK, next to its GPU accelerator and the
//! NPU vendors' dispatch libraries). A [`Model`] is one `.tflite` file compiled for one
//! [`Accelerator`]; it runs float32 tensors and can be cancelled mid-run.
//!
//! Only the handful of calls Prism needs are bound; their declarations are in the LiteRT C++
//! SDK's `litert/c/*.h` (LiteRT 2.4).

use crate::{MlError, Result};
use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Where a model runs. Saved by name (`cpu`, `gpu`, `npu`) in the app's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accelerator {
    Cpu,
    /// OpenCL (or OpenGL) through LiteRT's GPU accelerator.
    Gpu,
    /// The SoC's NPU through its vendor's dispatch library; the model is compiled for it on
    /// the device (and the result cached).
    Npu,
}

impl Accelerator {
    pub const ALL: [Accelerator; 3] = [Self::Cpu, Self::Gpu, Self::Npu];

    pub fn name(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
            Self::Npu => "NPU",
        }
    }

    /// LiteRT's `LiteRtHwAccelerators` bit.
    fn bit(self) -> c_int {
        match self {
            Self::Cpu => 1,
            Self::Gpu => 2,
            Self::Npu => 4,
        }
    }
}

// ── C types (litert_common.h, litert_layout.h, litert_model_types.h, litert_any.h) ──

type Status = c_int;
type Handle = *mut c_void;
const OK: Status = 0;
const CANCELLED: Status = 100;
const MAX_RANK: usize = 8;
const FLOAT32: c_int = 1;
const FLOAT16: c_int = 10;
const LOCK_READ: c_int = 0;
const LOCK_WRITE: c_int = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct Layout {
    /// `rank: 7` then `has_strides: 1`, packed into one unsigned int.
    bits: u32,
    dimensions: [i32; MAX_RANK],
    strides: [u32; MAX_RANK],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RankedTensorType {
    element_type: c_int,
    layout: Layout,
}

impl RankedTensorType {
    fn dims(&self) -> Vec<usize> {
        let rank = (self.layout.bits & 0x7f) as usize;
        self.layout.dimensions[..rank.min(MAX_RANK)]
            .iter()
            .map(|d| (*d).max(0) as usize)
            .collect()
    }
}

#[repr(C)]
struct Any {
    kind: c_int,
    value: *const c_void,
}

#[repr(C)]
struct EnvOption {
    tag: c_int,
    value: Any,
}

const ANY_INT: c_int = 2;
const ANY_STRING: c_int = 8;
const TAG_COMPILER_PLUGIN_DIR: c_int = 0;
const TAG_DISPATCH_DIR: c_int = 1;
const TAG_COMPILER_CACHE_DIR: c_int = 18;
const TAG_RUNTIME_LIBRARY_DIR: c_int = 22;
const TAG_MIN_LOGGER_SEVERITY: c_int = 25;
/// `kLiteRtLogSeverityWarning`: LiteRT's info lines stay quiet.
const LOG_WARNING: usize = 2;

/// Declares the bound functions: a table of them, looked up once from the library.
macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Api {
            _lib: Library,
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }

        impl Api {
            fn load(lib: Library) -> std::result::Result<Self, String> {
                // SAFETY: the signatures are LiteRT 2.4's C API (litert/c/*.h).
                unsafe {
                    Ok(Self {
                        $($name: *lib
                            .get::<unsafe extern "C" fn($($arg),*) $(-> $ret)?>(
                                concat!(stringify!($name), "\0").as_bytes(),
                            )
                            .map_err(|e| e.to_string())?,)*
                        _lib: lib,
                    })
                }
            }
        }
    };
}

api! {
    LiteRtCreateEnvironment: fn(c_int, *const EnvOption, *mut Handle) -> Status;
    LiteRtDestroyEnvironment: fn(Handle);
    LiteRtCreateModelFromFile: fn(Handle, *const c_char, *mut Handle) -> Status;
    LiteRtDestroyModel: fn(Handle);
    LiteRtGetModelSignature: fn(Handle, usize, *mut Handle) -> Status;
    LiteRtGetNumSignatureInputs: fn(Handle, *mut usize) -> Status;
    LiteRtGetNumSignatureOutputs: fn(Handle, *mut usize) -> Status;
    LiteRtGetSignatureInputTensorByIndex: fn(Handle, usize, *mut Handle) -> Status;
    LiteRtGetSignatureInputName: fn(Handle, usize, *mut *const c_char) -> Status;
    LiteRtGetSignatureOutputTensorByIndex: fn(Handle, usize, *mut Handle) -> Status;
    LiteRtGetRankedTensorType: fn(Handle, *mut RankedTensorType) -> Status;
    LiteRtCreateOptions: fn(*mut Handle) -> Status;
    LiteRtDestroyOptions: fn(Handle);
    LiteRtSetOptionsHardwareAccelerators: fn(Handle, c_int) -> Status;
    LiteRtCreateOpaqueOptions:
        fn(*const c_char, *mut c_void, Option<unsafe extern "C" fn(*mut c_void)>, *mut Handle) -> Status;
    LiteRtAddOpaqueOptions: fn(Handle, Handle) -> Status;
    LiteRtCreateCompiledModel: fn(Handle, Handle, Handle, *mut Handle) -> Status;
    LiteRtDestroyCompiledModel: fn(Handle);
    LiteRtCompiledModelIsFullyAccelerated: fn(Handle, *mut bool) -> Status;
    LiteRtSetCompiledModelCancellationFunction:
        fn(Handle, *mut c_void, Option<unsafe extern "C" fn(*mut c_void) -> bool>) -> Status;
    LiteRtGetCompiledModelInputBufferRequirements: fn(Handle, usize, usize, *mut Handle) -> Status;
    LiteRtGetCompiledModelOutputBufferRequirements: fn(Handle, usize, usize, *mut Handle) -> Status;
    LiteRtCreateManagedTensorBufferFromRequirements:
        fn(Handle, *const RankedTensorType, Handle, *mut Handle) -> Status;
    LiteRtDestroyTensorBuffer: fn(Handle);
    LiteRtLockTensorBuffer: fn(Handle, *mut *mut c_void, c_int) -> Status;
    LiteRtUnlockTensorBuffer: fn(Handle) -> Status;
    LiteRtRunCompiledModel: fn(Handle, usize, usize, *mut Handle, usize, *mut Handle) -> Status;
}

/// The runtime library: `libLiteRt.so` from the APK on Android; elsewhere the file
/// `PRISM_LITERT_LIB` names (tests, benchmarks on the host).
fn library_path() -> PathBuf {
    match std::env::var_os("PRISM_LITERT_LIB") {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from("libLiteRt.so"),
    }
}

fn api() -> Result<&'static Api> {
    static API: OnceLock<std::result::Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| {
        let path = library_path();
        // SAFETY: loading LiteRT runs no initialisers with preconditions.
        let lib = unsafe { Library::new(&path) }
            .map_err(|e| format!("LiteRT isn't available ({}): {e}", path.display()))?;
        Api::load(lib)
    })
    .as_ref()
    .map_err(|e| MlError::Runtime(e.clone()))
}

/// Whether LiteRT can be loaded here.
pub fn available() -> bool {
    api().is_ok()
}

/// The folder `libLiteRt.so` was loaded from: where the accelerators and NPU dispatch
/// libraries sit beside it.
fn library_dir(api: &Api) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
        // SAFETY: `dladdr` only reads the address of a function in the loaded library.
        let found =
            unsafe { libc::dladdr(api.LiteRtCreateEnvironment as *const c_void, &mut info) };
        if found != 0 && !info.dli_fname.is_null() {
            let file = unsafe { CStr::from_ptr(info.dli_fname) }.to_string_lossy();
            return Path::new(file.as_ref()).parent().map(Path::to_path_buf);
        }
    }
    let _ = api;
    None
}

/// A folder under `cache` with links to only this phone's NPU vendor's dispatch library
/// and compiler plugin from `lib` (the APK packs MediaTek's and Google Tensor's side by
/// side). `None` off Android or on an SoC we pack no NPU libraries for.
fn vendor_npu_dir(lib: &Path, cache: &Path) -> Option<PathBuf> {
    let (name, files) = match soc_vendor()? {
        SocVendor::MediaTek => (
            "mediatek",
            [
                "libLiteRtDispatch_MediaTek.so",
                "libLiteRtCompilerPlugin_MediaTek.so",
            ],
        ),
        SocVendor::GoogleTensor => (
            "google_tensor",
            [
                "libLiteRtDispatch_GoogleTensor.so",
                "libLiteRtCompilerPlugin_google_tensor.so",
            ],
        ),
    };
    let dir = cache.join("npu-libs").join(name);
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    for f in files {
        // Relinked every time: the app's library folder moves with each update.
        let link = dir.join(f);
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(lib.join(f), &link).ok()?;
    }
    Some(dir)
}

/// Whether the phone has an NPU this app packs a dispatch library for (MediaTek's or Google
/// Tensor's). Whether it compiles a given model is only known by trying.
pub fn npu_available() -> bool {
    soc_vendor().is_some()
}

/// Whether the phone's NPU runs this app's 8-bit files (16-bit activations, 8-bit
/// weights) correctly. Only MediaTek's is confirmed (Dimensity 9400): unknown NPUs say no.
pub fn npu_runs_a16w8() -> bool {
    matches!(soc_vendor(), Some(SocVendor::MediaTek))
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
enum SocVendor {
    MediaTek,
    GoogleTensor,
}

/// The phone's SoC maker, from its system properties.
fn soc_vendor() -> Option<SocVendor> {
    #[cfg(target_os = "android")]
    {
        let prop = |name: &CStr| {
            let mut buf = [0 as c_char; 92]; // PROP_VALUE_MAX
            // SAFETY: `buf` is PROP_VALUE_MAX long, as the call requires.
            let n = unsafe { libc::__system_property_get(name.as_ptr(), buf.as_mut_ptr()) };
            let v = unsafe { CStr::from_ptr(buf.as_ptr()) };
            (n > 0).then(|| v.to_string_lossy().to_ascii_lowercase())
        };
        // ro.soc.manufacturer is Android 12+; older phones name the platform (mt6xxx).
        let maker = prop(c"ro.soc.manufacturer").unwrap_or_default();
        let platform = prop(c"ro.board.platform").unwrap_or_default();
        if maker.contains("mediatek") || platform.starts_with("mt") {
            return Some(SocVendor::MediaTek);
        }
        if maker == "google" {
            return Some(SocVendor::GoogleTensor);
        }
    }
    None
}

fn check(api: &Api, status: Status, what: &str) -> Result<()> {
    if status == OK {
        return Ok(());
    }
    if status == CANCELLED {
        return Err(MlError::Cancelled);
    }
    let _ = api;
    // litert_common.h's LiteRtStatus (the library does not export its names).
    let text = match status {
        1 => "invalid argument",
        2 => "out of memory",
        3 => "runtime failure",
        4 => "missing input tensor",
        5 => "unsupported",
        6 => "not found",
        7 => "timed out",
        8 => "wrong version",
        11 => "failed precondition",
        500 => "file error",
        501 => "not a valid model file",
        502 => "a library failed to load",
        504 => "compilation failed",
        _ => "error",
    };
    Err(MlError::Runtime(format!("{what}: {text} ({status})")))
}

/// Appends this app's last warnings and errors from the Android log to a failed compile or
/// run. LiteRT's NPU compiler plugins and dispatch libraries log the real reason there (a
/// vendor library that failed to load, an op the NPU rejects) and return only a generic
/// status.
fn with_recent_log(e: MlError) -> MlError {
    #[cfg(target_os = "android")]
    if let MlError::Runtime(msg) = &e {
        let out = std::process::Command::new("logcat")
            .args(["-d", "-v", "brief", "-t", "400", "--pid"])
            .arg(std::process::id().to_string())
            .arg("*:W")
            .output();
        if let Ok(out) = out {
            let text = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<&str> = text
                .lines()
                .filter(|l| !l.starts_with("---------"))
                .collect();
            // Prefer LiteRT's and the NPU vendors' lines over the app's own warnings.
            const KEYS: [&str; 7] = [
                "litert", "tflite", "neuron", "mtk", "apu", "npu", "dispatch",
            ];
            let ours: Vec<&str> = lines
                .iter()
                .copied()
                .filter(|l| {
                    let l = l.to_ascii_lowercase();
                    KEYS.iter().any(|k| l.contains(k))
                })
                .collect();
            let lines = if ours.is_empty() { lines } else { ours };
            let tail = &lines[lines.len().saturating_sub(15)..];
            if !tail.is_empty() {
                return MlError::Runtime(format!("{msg}\nLog:\n{}", tail.join("\n")));
            }
        }
    }
    e
}

/// What a run in flight checks to stop: set by [`Model::set_cancel`].
type CancelSlot = Mutex<Option<Arc<AtomicBool>>>;

unsafe extern "C" fn is_cancelled(data: *mut c_void) -> bool {
    // SAFETY: `data` is the `CancelSlot` boxed in the `Model` that owns the compiled model.
    let slot = unsafe { &*(data as *const CancelSlot) };
    let slot = slot.lock().unwrap_or_else(|p| p.into_inner());
    slot.as_ref().is_some_and(|t| t.load(Ordering::Relaxed))
}

/// One `.tflite` model compiled for one accelerator, with its input and output buffers.
pub struct Model {
    api: &'static Api,
    env: Handle,
    model: Handle,
    compiled: Handle,
    inputs: Vec<(Handle, RankedTensorType)>,
    /// The inputs' names in the model's signature, in `inputs`' order.
    input_names: Vec<String>,
    outputs: Vec<(Handle, RankedTensorType)>,
    cancel: Box<CancelSlot>,
    pub accelerator: Accelerator,
    /// Every op runs on `accelerator` (none fell back to the CPU).
    pub fully_accelerated: bool,
}

// SAFETY: LiteRT handles may move between threads; a `Model` is used by one at a time.
unsafe impl Send for Model {}

impl Model {
    /// Loads `path` and compiles it for `accelerator`. `cache` keeps NPU compilations
    /// between loads.
    pub fn open(path: &Path, accelerator: Accelerator, cache: Option<&Path>) -> Result<Self> {
        let api = api()?;
        let lib = library_dir(api);
        // The NPU plugins and dispatch libraries come from a folder holding only this
        // phone's vendor's: given several, LiteRT loads the first one it finds.
        let npu = lib
            .as_deref()
            .zip(cache)
            .and_then(|(l, c)| vendor_npu_dir(l, c));
        let cstr = |d: &Path| {
            CString::new(d.to_string_lossy().as_bytes())
                .map_err(|e| MlError::Runtime(e.to_string()))
        };
        let dir = lib.as_deref().map(cstr).transpose()?;
        let npu = npu.as_deref().map(cstr).transpose()?;
        let cache = cache
            .map(|c| {
                let _ = std::fs::create_dir_all(c);
                CString::new(c.to_string_lossy().as_bytes())
            })
            .transpose()
            .map_err(|e| MlError::Runtime(e.to_string()))?;
        let opt = |tag, s: &CString| EnvOption {
            tag,
            value: Any {
                kind: ANY_STRING,
                value: s.as_ptr().cast(),
            },
        };
        let mut env_opts = vec![EnvOption {
            tag: TAG_MIN_LOGGER_SEVERITY,
            value: Any {
                kind: ANY_INT,
                value: LOG_WARNING as *const c_void,
            },
        }];
        if let Some(d) = &dir {
            let n = npu.as_ref().unwrap_or(d);
            env_opts.extend([
                opt(TAG_RUNTIME_LIBRARY_DIR, d),
                opt(TAG_DISPATCH_DIR, n),
                opt(TAG_COMPILER_PLUGIN_DIR, n),
            ]);
        }
        if let Some(c) = &cache {
            env_opts.push(opt(TAG_COMPILER_CACHE_DIR, c));
        }
        let mut m = Model {
            api,
            env: std::ptr::null_mut(),
            model: std::ptr::null_mut(),
            compiled: std::ptr::null_mut(),
            inputs: Vec::new(),
            input_names: Vec::new(),
            outputs: Vec::new(),
            cancel: Box::default(),
            accelerator,
            fully_accelerated: false,
        };
        let file = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|e| MlError::Runtime(e.to_string()))?;
        // SAFETY: every handle is created here and destroyed once in `Drop`; out-pointers
        // point at live fields.
        unsafe {
            check(
                api,
                (api.LiteRtCreateEnvironment)(
                    env_opts.len() as c_int,
                    env_opts.as_ptr(),
                    &mut m.env,
                ),
                "creating LiteRT",
            )?;
            check(
                api,
                (api.LiteRtCreateModelFromFile)(m.env, file.as_ptr(), &mut m.model),
                "reading the model",
            )?;
            let mut opts = std::ptr::null_mut();
            check(api, (api.LiteRtCreateOptions)(&mut opts), "options")?;
            let compiled = check(
                api,
                (api.LiteRtSetOptionsHardwareAccelerators)(opts, accelerator.bit()),
                "options",
            )
            .and_then(|()| cpu_options(api, opts))
            .and_then(|()| {
                check(
                    api,
                    (api.LiteRtCreateCompiledModel)(m.env, m.model, opts, &mut m.compiled),
                    &format!("compiling for the {}", accelerator.name()),
                )
            });
            (api.LiteRtDestroyOptions)(opts);
            compiled.map_err(with_recent_log)?;
            let mut full = false;
            if (api.LiteRtCompiledModelIsFullyAccelerated)(m.compiled, &mut full) == OK {
                m.fully_accelerated = full;
            }
            check(
                api,
                (api.LiteRtSetCompiledModelCancellationFunction)(
                    m.compiled,
                    (&*m.cancel as *const CancelSlot).cast_mut().cast(),
                    Some(is_cancelled),
                ),
                "cancellation",
            )?;
            let mut sig = std::ptr::null_mut();
            check(
                api,
                (api.LiteRtGetModelSignature)(m.model, 0, &mut sig),
                "signature",
            )?;
            let (mut n_in, mut n_out) = (0, 0);
            check(
                api,
                (api.LiteRtGetNumSignatureInputs)(sig, &mut n_in),
                "inputs",
            )?;
            check(
                api,
                (api.LiteRtGetNumSignatureOutputs)(sig, &mut n_out),
                "outputs",
            )?;
            for i in 0..n_in {
                let mut t = std::ptr::null_mut();
                check(
                    api,
                    (api.LiteRtGetSignatureInputTensorByIndex)(sig, i, &mut t),
                    "input",
                )?;
                let mut req = std::ptr::null_mut();
                check(
                    api,
                    (api.LiteRtGetCompiledModelInputBufferRequirements)(m.compiled, 0, i, &mut req),
                    "input buffer",
                )?;
                m.inputs.push(m.buffer(t, req)?);
                let mut name = std::ptr::null();
                let named = (api.LiteRtGetSignatureInputName)(sig, i, &mut name) == OK;
                m.input_names.push(if named && !name.is_null() {
                    CStr::from_ptr(name).to_string_lossy().into_owned()
                } else {
                    String::new()
                });
            }
            for i in 0..n_out {
                let mut t = std::ptr::null_mut();
                check(
                    api,
                    (api.LiteRtGetSignatureOutputTensorByIndex)(sig, i, &mut t),
                    "output",
                )?;
                let mut req = std::ptr::null_mut();
                check(
                    api,
                    (api.LiteRtGetCompiledModelOutputBufferRequirements)(
                        m.compiled, 0, i, &mut req,
                    ),
                    "output buffer",
                )?;
                m.outputs.push(m.buffer(t, req)?);
            }
        }
        Ok(m)
    }

    /// A buffer for tensor `t` meeting the compiled model's requirements `req`.
    unsafe fn buffer(&self, t: Handle, req: Handle) -> Result<(Handle, RankedTensorType)> {
        let api = self.api;
        let mut ty: RankedTensorType = unsafe { std::mem::zeroed() };
        check(
            api,
            unsafe { (api.LiteRtGetRankedTensorType)(t, &mut ty) },
            "tensor type",
        )?;
        if ty.element_type != FLOAT32 && ty.element_type != FLOAT16 {
            return Err(MlError::Runtime(format!(
                "the model's inputs and outputs must be float32 or float16 (type {})",
                ty.element_type
            )));
        }
        let mut buf = std::ptr::null_mut();
        check(
            api,
            unsafe {
                (api.LiteRtCreateManagedTensorBufferFromRequirements)(self.env, &ty, req, &mut buf)
            },
            "tensor buffer",
        )?;
        Ok((buf, ty))
    }

    /// The input tensor's shape.
    pub fn input_shape(&self) -> Vec<usize> {
        self.inputs
            .first()
            .map(|(_, t)| t.dims())
            .unwrap_or_default()
    }

    /// Makes `token` the one runs check: setting it stops a run mid-graph.
    pub fn set_cancel(&self, token: Option<Arc<AtomicBool>>) {
        *self.cancel.lock().unwrap_or_else(|p| p.into_inner()) = token;
    }

    fn cancelled(&self) -> bool {
        let slot = self.cancel.lock().unwrap_or_else(|p| p.into_inner());
        slot.as_ref().is_some_and(|t| t.load(Ordering::Relaxed))
    }

    /// The inputs' names in the model's signature, in order.
    pub fn input_names(&self) -> &[String] {
        &self.input_names
    }

    /// Runs the model on `input` (the first input's values, in its layout) and returns
    /// output `index`'s shape and values.
    pub fn run(&mut self, input: &[f32], index: usize) -> Result<(Vec<usize>, Vec<f32>)> {
        if self.inputs.is_empty() {
            return Err(MlError::Runtime("the model has no input".into()));
        }
        self.run_inputs(&[(0, input)], index)
    }

    /// Runs the model on several inputs, each named as in its signature, and returns output
    /// `index`'s shape and values. Every input must be given.
    pub fn run_named(
        &mut self,
        inputs: &[(&str, &[f32])],
        index: usize,
    ) -> Result<(Vec<usize>, Vec<f32>)> {
        let mut by_index = Vec::new();
        for (name, data) in inputs {
            let i = (self.input_names.iter().position(|n| n == name))
                .ok_or_else(|| MlError::Runtime(format!("the model has no input `{name}`")))?;
            by_index.push((i, *data));
        }
        if by_index.len() != self.inputs.len() {
            return Err(MlError::Runtime(format!(
                "the model takes inputs {:?}",
                self.input_names
            )));
        }
        self.run_inputs(&by_index, index)
    }

    /// Writes each `(input index, values)` and runs; see [`Self::run`].
    fn run_inputs(
        &mut self,
        inputs: &[(usize, &[f32])],
        index: usize,
    ) -> Result<(Vec<usize>, Vec<f32>)> {
        let api = self.api;
        for (i, data) in inputs {
            let (_, ty) = self.inputs[*i];
            let want: usize = ty.dims().iter().product();
            if want != data.len() {
                return Err(MlError::Runtime(format!(
                    "the model takes {:?}, given {} values",
                    ty.dims(),
                    data.len()
                )));
            }
        }
        let (out_buf, out_ty) = *self
            .outputs
            .get(index)
            .ok_or_else(|| MlError::Runtime(format!("no output {index}")))?;
        if self.cancelled() {
            return Err(MlError::Cancelled);
        }
        // SAFETY: the buffers hold `dims` float32 values; locked while written or read.
        unsafe {
            for (i, data) in inputs {
                let (buf, ty) = self.inputs[*i];
                write(api, buf, ty.element_type, data)?;
            }
            let mut ins: Vec<Handle> = self.inputs.iter().map(|b| b.0).collect();
            let mut outs: Vec<Handle> = self.outputs.iter().map(|b| b.0).collect();
            check(
                api,
                (api.LiteRtRunCompiledModel)(
                    self.compiled,
                    0,
                    ins.len(),
                    ins.as_mut_ptr(),
                    outs.len(),
                    outs.as_mut_ptr(),
                ),
                "running the model",
            )
            // A cancelled run fails as a plain runtime failure.
            .map_err(|e| {
                if self.cancelled() {
                    MlError::Cancelled
                } else {
                    with_recent_log(e)
                }
            })?;
            let dims = out_ty.dims();
            let values = read(api, out_buf, out_ty.element_type, dims.iter().product())?;
            Ok((dims, values))
        }
    }
}

/// Writes `values` into `buf`, whose elements are `ty` (float32 or float16).
unsafe fn write(api: &Api, buf: Handle, ty: c_int, values: &[f32]) -> Result<()> {
    let mut ptr = std::ptr::null_mut();
    check(
        api,
        unsafe { (api.LiteRtLockTensorBuffer)(buf, &mut ptr, LOCK_WRITE) },
        "input",
    )?;
    unsafe {
        if ty == FLOAT16 {
            let dst = std::slice::from_raw_parts_mut(ptr.cast::<u16>(), values.len());
            dst.iter_mut()
                .zip(values)
                .for_each(|(d, v)| *d = f16_bits(*v));
        } else {
            std::ptr::copy_nonoverlapping(values.as_ptr(), ptr.cast::<f32>(), values.len());
        }
        check(api, (api.LiteRtUnlockTensorBuffer)(buf), "input")
    }
}

/// Reads `n` elements of `ty` (float32 or float16) from `buf`.
unsafe fn read(api: &Api, buf: Handle, ty: c_int, n: usize) -> Result<Vec<f32>> {
    let mut ptr = std::ptr::null_mut();
    check(
        api,
        unsafe { (api.LiteRtLockTensorBuffer)(buf, &mut ptr, LOCK_READ) },
        "output",
    )?;
    let values = unsafe {
        if ty == FLOAT16 {
            (std::slice::from_raw_parts(ptr.cast::<u16>(), n).iter())
                .map(|b| f16_value(*b))
                .collect()
        } else {
            std::slice::from_raw_parts(ptr.cast::<f32>(), n).to_vec()
        }
    };
    check(
        api,
        unsafe { (api.LiteRtUnlockTensorBuffer)(buf) },
        "output",
    )?;
    Ok(values)
}

/// IEEE half-precision bits of `v`, rounded to nearest even.
fn f16_bits(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let man = x & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (man | 0x80_0000) >> (1 - e);
        let round = (m & 0x1fff) > 0x1000 || ((m & 0x1fff) == 0x1000 && (m & 0x2000) != 0);
        return sign | ((m >> 13) as u16 + round as u16);
    }
    let round = (man & 0x1fff) > 0x1000 || ((man & 0x1fff) == 0x1000 && (man & 0x2000) != 0);
    // A carry out of the mantissa bumps the exponent, as it should.
    sign | (((e as u32) << 10 | (man >> 13)) as u16 + round as u16)
}

fn f16_value(b: u16) -> f32 {
    let sign = if b & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((b >> 10) & 0x1f) as i32;
    let man = (b & 0x3ff) as f32;
    sign * match exp {
        0 => man * 2f32.powi(-24),
        0x1f if man == 0.0 => f32::INFINITY,
        0x1f => f32::NAN,
        _ => (1.0 + man / 1024.0) * 2f32.powi(exp - 15),
    }
}

/// Runs CPU work (all of it on the CPU, the ops the GPU or NPU can't take elsewhere) on up
/// to 8 threads; LiteRT's default is one. `cpu_options` are TOML, as LiteRT's SDK encodes
/// them (litert_cpu_options.cc).
unsafe fn cpu_options(api: &Api, opts: Handle) -> Result<()> {
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    let toml = CString::new(format!("num_threads = {threads}\n")).expect("no NUL");
    unsafe extern "C" fn free_payload(p: *mut c_void) {
        // SAFETY: the payload was made by `CString::into_raw` below.
        drop(unsafe { CString::from_raw(p.cast()) });
    }
    let mut opaque = std::ptr::null_mut();
    // SAFETY: LiteRT owns the payload from here and frees it with `free_payload`; the
    // opaque options then belong to `opts`.
    unsafe {
        check(
            api,
            (api.LiteRtCreateOpaqueOptions)(
                c"cpu_options".as_ptr(),
                toml.into_raw().cast(),
                Some(free_payload),
                &mut opaque,
            ),
            "CPU options",
        )?;
        check(
            api,
            (api.LiteRtAddOpaqueOptions)(opts, opaque),
            "CPU options",
        )
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        let api = self.api;
        // SAFETY: each handle was created by `open` and is destroyed once, buffers before the
        // compiled model, the model and the environment they belong to.
        unsafe {
            for (b, _) in self.inputs.drain(..).chain(self.outputs.drain(..)) {
                (api.LiteRtDestroyTensorBuffer)(b);
            }
            if !self.compiled.is_null() {
                (api.LiteRtDestroyCompiledModel)(self.compiled);
            }
            if !self.model.is_null() {
                (api.LiteRtDestroyModel)(self.model);
            }
            if !self.env.is_null() {
                (api.LiteRtDestroyEnvironment)(self.env);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_precision_round_trips() {
        for v in [0.0f32, 1.0, -2.5, 0.5, 65504.0, 1e-5, -0.333, 1e9] {
            let back = f16_value(f16_bits(v));
            let want = if v > 65504.0 { f32::INFINITY } else { v };
            assert!(
                (back - want).abs() <= want.abs() * 1e-3 + 1e-7 || back == want,
                "{v} → {back}"
            );
        }
    }
}
