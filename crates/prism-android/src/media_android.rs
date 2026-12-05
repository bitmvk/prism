//! Android's MediaStore as the library's [`Media`], through `android/app/prism/editor/PrismMedia.kt`.
//! Prism's activity attaches it before Rune builds the app's state, handing over the JavaVM.
//!
//! A stopgap: Rune exposes no media access (nor JNI) to apps yet, so this bridge is Prism's
//! own (`PrismActivity`, `PrismMedia.kt`, this file). When Rune offers media access, Prism
//! switches to it by replacing this implementation of [`Media`]; nothing else uses the bridge.

#![allow(unsafe_code)]

use crate::media::{Access, Exists, Media, MediaItem, Thumb, media_store_id, parse_media_store};
use jni::objects::{GlobalRef, JByteArray, JClass, JLongArray, JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};
use rune::{FileHandle, FileHandleProvider};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// The JavaVM and `PrismMedia`'s class: looked up once on the UI thread, since a native worker
/// thread's class loader cannot find app classes.
static BRIDGE: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

/// How many times the activity resumed.
static RESUMES: AtomicU64 = AtomicU64::new(0);

/// `PrismMedia.nativeAttach()`: keeps the VM and the class for later calls from any thread.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_prism_editor_PrismMedia_nativeAttach<'local>(
    env: JNIEnv<'local>,
    class: JClass<'local>,
) {
    if BRIDGE.get().is_some() {
        return;
    }
    let (Ok(vm), Ok(class)) = (env.get_java_vm(), env.new_global_ref(class)) else {
        eprintln!("prism: media bridge failed to attach");
        return;
    };
    let _ = BRIDGE.set((vm, class));
}

/// `PrismMedia.nativeResumed()`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_prism_editor_PrismMedia_nativeResumed<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    RESUMES.fetch_add(1, Ordering::SeqCst);
}

/// Runs `f` with a JNIEnv for this thread and `PrismMedia`'s class. A native thread is
/// attached to the VM once and stays attached (detached when it ends). A Java exception
/// becomes an error (and is cleared). Every local reference `f` makes is freed on return.
fn with_bridge<R>(
    f: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<R>,
) -> Result<R, String> {
    let (vm, class) = BRIDGE.get().ok_or("the media bridge is not attached")?;
    let mut env = vm
        .attach_current_thread_permanently()
        .map_err(|e| e.to_string())?;
    let class: &JClass = class.as_obj().into();
    let r = env.with_local_frame(16, |env| f(env, class));
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    r.map_err(|e| e.to_string())
}

/// `Context.getFilesDir()`; without the bridge (not attached yet, or attaching failed), the
/// usual internal-storage path, [`proc_files_dir`].
fn files_dir() -> Option<PathBuf> {
    bridge_files_dir().or_else(proc_files_dir)
}

/// `/data/user/<user>/<package>/files`: the process name is the package, and an app's uid is
/// `user * 100000 + app id`. Misses apps moved to adoptable storage (`/mnt/expand/...`).
fn proc_files_dir() -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let cmdline = std::fs::read("/proc/self/cmdline").ok()?;
    let name = cmdline.split(|&b| b == 0).next()?;
    let package = std::str::from_utf8(name).ok()?.split(':').next()?;
    if package.is_empty() || package.contains('/') {
        eprintln!("prism: unexpected Android package name {package:?}");
        return None;
    }
    let user = std::fs::metadata("/proc/self").ok()?.uid() / 100_000;
    let data_dir = PathBuf::from(format!("/data/user/{user}/{package}"));
    if !data_dir.is_dir() {
        eprintln!("prism: Android data dir {} not found", data_dir.display());
        return None;
    }
    Some(data_dir.join("files"))
}

/// `Context.getFilesDir()`, or `None` when the bridge isn't attached or has none.
fn bridge_files_dir() -> Option<PathBuf> {
    with_bridge(|env, c| {
        let obj = env
            .call_static_method(c, "filesDir", "()Ljava/lang/String;", &[])?
            .l()?;
        if obj.is_null() {
            return Ok(None);
        }
        let s: String = env.get_string(&JString::from(obj))?.into();
        Ok(Some(PathBuf::from(s)))
    })
    .ok()
    .flatten()
}

pub(crate) struct MediaStore;

/// An image the Kotlin side returned (`PrismMedia.rgba`): width and height (big-endian u32),
/// then RGBA.
fn bridge_rgba(b: &[u8]) -> Result<Thumb, String> {
    let (Some(w), Some(h), Some(rgba)) = (b.get(0..4), b.get(4..8), b.get(8..)) else {
        return Err("bad image from the platform".into());
    };
    let width = u32::from_be_bytes(w.try_into().expect("4 bytes"));
    let height = u32::from_be_bytes(h.try_into().expect("4 bytes"));
    if rgba.len() as u64 != width as u64 * height as u64 * 4 {
        return Err("bad image from the platform".into());
    }
    Ok(Thumb {
        width,
        height,
        rgba: rgba.to_vec(),
    })
}

impl Media for MediaStore {
    fn access(&self) -> Access {
        match with_bridge(|env, c| env.call_static_method(c, "access", "()I", &[])?.i()) {
            Ok(2) => Access::Full,
            Ok(1) => Access::Partial,
            _ => Access::None,
        }
    }

    fn request_access(&self) {
        let _ = with_bridge(|env, c| {
            env.call_static_method(c, "requestAccess", "()V", &[])
                .map(|_| ())
        });
    }

    fn open_app_settings(&self) -> bool {
        with_bridge(|env, c| {
            env.call_static_method(c, "openAppSettings", "()Z", &[])?
                .z()
        })
        .unwrap_or(false)
    }

    fn resumes(&self) -> u64 {
        RESUMES.load(Ordering::SeqCst)
    }

    fn files_dir(&self) -> Option<PathBuf> {
        files_dir()
    }

    fn items(&self) -> Result<Vec<MediaItem>, String> {
        let bytes = with_bridge(|env, c| {
            let obj = env.call_static_method(c, "query", "()[B", &[])?.l()?;
            if obj.is_null() {
                return Ok(None);
            }
            env.convert_byte_array(JByteArray::from(obj)).map(Some)
        })?
        .ok_or("the photos can't be listed")?;
        let mut items = parse_media_store(&String::from_utf8_lossy(&bytes));
        crate::media::sort_newest_first(&mut items);
        Ok(items)
    }

    fn open(&self, uri: &str, name: &str) -> Result<FileHandle, String> {
        // Opening once checks the photo is still there; the handle opens it again per read.
        drop(open_fd(uri)?);
        let name = if name.is_empty() { uri } else { name };
        Ok(FileHandle::from_provider(
            name.to_string(),
            ContentUri(uri.to_string()),
        ))
    }

    fn thumbnail(&self, uri: &str, long_edge: u32) -> Result<Option<Thumb>, String> {
        let bytes = with_bridge(|env, c| {
            let juri = env.new_string(uri)?;
            let obj = env
                .call_static_method(
                    c,
                    "thumbnail",
                    "(Ljava/lang/String;I)[B",
                    &[
                        JValue::Object(&JObject::from(juri)),
                        JValue::Int(long_edge as i32),
                    ],
                )?
                .l()?;
            if obj.is_null() {
                return Ok(None);
            }
            env.convert_byte_array(JByteArray::from(obj)).map(Some)
        })?;
        bytes.map(|b| bridge_rgba(&b)).transpose()
    }

    fn decode_image(&self, bytes: &[u8], long_edge: Option<u32>) -> Result<Option<Thumb>, String> {
        let out = with_bridge(|env, c| {
            let jbytes = env.byte_array_from_slice(bytes)?;
            let obj = env
                .call_static_method(
                    c,
                    "decodeImage",
                    "([BI)[B",
                    &[
                        JValue::Object(&JObject::from(jbytes)),
                        JValue::Int(long_edge.map_or(0, |l| l.min(i32::MAX as u32) as i32)),
                    ],
                )?
                .l()?;
            if obj.is_null() {
                return Ok(None);
            }
            env.convert_byte_array(JByteArray::from(obj)).map(Some)
        })?;
        out.map(|b| bridge_rgba(&b)).transpose()
    }

    /// One query of every image's `_ID`. Only with full access: with none, or only the
    /// selected photos, a photo missing from the list may just be one the app can't see.
    fn exists(&self, uris: &[String]) -> Vec<Exists> {
        if self.access() != Access::Full {
            return vec![Exists::Unknown; uris.len()];
        }
        let ids = with_bridge(|env, c| {
            let obj = env.call_static_method(c, "existingIds", "()[J", &[])?.l()?;
            if obj.is_null() {
                return Ok(None);
            }
            let arr = JLongArray::from(obj);
            let mut ids = vec![0i64; env.get_array_length(&arr)? as usize];
            env.get_long_array_region(&arr, 0, &mut ids)?;
            Ok(Some(ids.into_iter().collect::<HashSet<i64>>()))
        });
        let Ok(Some(ids)) = ids else {
            return vec![Exists::Unknown; uris.len()];
        };
        uris.iter()
            .map(|uri| match media_store_id(uri) {
                Some(id) if ids.contains(&id) => Exists::Present,
                Some(_) => Exists::Gone,
                // Not a MediaStore image URI: open it to see.
                None => match open_fd(uri) {
                    Ok(_) => Exists::Present,
                    Err(OpenFdError::Gone) => Exists::Gone,
                    Err(OpenFdError::Other(_)) => Exists::Unknown,
                },
            })
            .collect()
    }
}

enum OpenFdError {
    /// The photo is no longer there.
    Gone,
    /// It can't be opened now (no bridge, no permission, I/O).
    Other(String),
}

impl From<OpenFdError> for String {
    fn from(e: OpenFdError) -> String {
        match e {
            OpenFdError::Gone => "the photo is no longer there".into(),
            OpenFdError::Other(e) => e,
        }
    }
}

/// Opens `uri` for reading through the content resolver.
fn open_fd(uri: &str) -> Result<std::fs::File, OpenFdError> {
    let fd = with_bridge(|env, c| {
        let juri = env.new_string(uri)?;
        env.call_static_method(
            c,
            "openFd",
            "(Ljava/lang/String;)I",
            &[JValue::Object(&JObject::from(juri))],
        )?
        .i()
    })
    .map_err(OpenFdError::Other)?;
    match fd {
        -1 => Err(OpenFdError::Gone),
        fd if fd < 0 => Err(OpenFdError::Other("the photo can't be opened now".into())),
        fd => {
            use std::os::fd::FromRawFd;
            // SAFETY: `detachFd()` handed this process sole ownership of the open descriptor.
            Ok(unsafe { std::fs::File::from_raw_fd(fd) })
        }
    }
}

/// A photo read by its content URI, opened afresh for every read.
struct ContentUri(String);

impl FileHandleProvider for ContentUri {
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        match open_fd(&self.0) {
            Ok(f) => Ok(Box::new(f)),
            Err(OpenFdError::Gone) => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "the photo is no longer there",
            )),
            Err(OpenFdError::Other(e)) => Err(std::io::Error::other(e)),
        }
    }
}
