//! Android's MediaStore as the library's [`Media`], through `android/app/prism/editor/PrismMedia.kt`.
//! Prism's activity attaches it before Rune builds the app's state, handing over the JavaVM.
//!
//! A stopgap: Rune exposes no media access (nor JNI) to apps yet, so this bridge is Prism's
//! own (`PrismActivity`, `PrismMedia.kt`, this file). When Rune offers media access, Prism
//! switches to it by replacing this implementation of [`Media`]; nothing else uses the bridge.

#![allow(unsafe_code)]

use jni::objects::{
    GlobalRef, JByteArray, JByteBuffer, JClass, JLongArray, JObject, JObjectArray, JString, JValue,
};
use jni::{JNIEnv, JavaVM};
use prism_editor::editor::platform::{
    Access, Exists, ExportImage, ExportLocation, Media, MediaItem, Thumb, i420, media_store_id,
    parse_media_store, sort_newest_first, unique_name,
};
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

/// A decoded image as `PrismMedia.decodeImage` lays it out: width, height and row bytes
/// (big-endian), then rows of premultiplied RGBA, made straight RGBA.
fn bridge_pixels(b: &[u8]) -> Result<Thumb, String> {
    let bad = || "bad image from the platform".to_string();
    let be = |at: usize| -> Option<usize> {
        Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    let (width, height, stride) = (
        be(0).ok_or_else(bad)?,
        be(4).ok_or_else(bad)?,
        be(8).ok_or_else(bad)?,
    );
    let rows = b.get(12..).ok_or_else(bad)?;
    if stride < width * 4 || rows.len() < stride * height {
        return Err(bad());
    }
    let mut rgba = Vec::with_capacity(width * height * 4);
    for row in rows.chunks_exact(stride).take(height) {
        for p in row[..width * 4].as_chunks::<4>().0 {
            let a = p[3];
            let un = |c: u8| match a {
                255 => c,
                0 => 0,
                _ => ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8,
            };
            rgba.extend([un(p[0]), un(p[1]), un(p[2]), a]);
        }
    }
    Ok(Thumb {
        width: width as u32,
        height: height as u32,
        rgba,
    })
}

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
        sort_newest_first(&mut items);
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

    /// The file goes to Kotlin as a direct buffer over `bytes` and the pixels come back in
    /// one (`PrismMedia.decodeImage`): neither is copied onto the Java heap.
    fn decode_image(
        &self,
        bytes: &[u8],
        long_edge: Option<u32>,
        max_pixels: u64,
    ) -> Result<Option<Thumb>, String> {
        with_bridge(|env, c| {
            // SAFETY: the buffer lives for this call only, and Kotlin only reads it.
            let file =
                unsafe { env.new_direct_byte_buffer(bytes.as_ptr().cast_mut(), bytes.len()) }?;
            let obj = env
                .call_static_method(
                    c,
                    "decodeImage",
                    "(Ljava/nio/ByteBuffer;IJ)Ljava/nio/ByteBuffer;",
                    &[
                        JValue::Object(&file),
                        JValue::Int(long_edge.map_or(0, |l| l.min(i32::MAX as u32) as i32)),
                        JValue::Long(max_pixels.min(i64::MAX as u64) as i64),
                    ],
                )?
                .l()?;
            if obj.is_null() {
                return Ok(None);
            }
            let out = JByteBuffer::from(obj);
            let at = env.get_direct_buffer_address(&out)?;
            let len = env.get_direct_buffer_capacity(&out)?;
            // SAFETY: the buffer is Kotlin's, alive (referenced from this local frame).
            let px = unsafe { std::slice::from_raw_parts(at, len) };
            Ok(Some(bridge_pixels(px)))
        })?
        .transpose()
    }

    fn write_export(
        &self,
        to: &ExportLocation,
        name: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<String, String> {
        let tree = match to {
            ExportLocation::PrismAlbum => None,
            ExportLocation::Folder { uri, .. } => Some(uri.as_str()),
        };
        let taken = export_names(tree).map_err(|e| match tree {
            Some(_) => format!("{e}: pick it again in Settings › Export location"),
            None => e,
        })?;
        let name = unique_name(name, &taken);
        let uri = with_bridge(|env, c| {
            let jtree = match tree {
                Some(t) => JObject::from(env.new_string(t)?),
                None => JObject::null(),
            };
            let (jname, jmime) = (env.new_string(&name)?, env.new_string(mime)?);
            let obj = env
                .call_static_method(
                    c,
                    "createExport",
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                    &[
                        JValue::Object(&jtree),
                        JValue::Object(&JObject::from(jname)),
                        JValue::Object(&JObject::from(jmime)),
                    ],
                )?
                .l()?;
            Ok(String::from(env.get_string(&JString::from(obj))?))
        })?;
        if let Some(e) = uri.strip_prefix('!') {
            return Err(e.to_string());
        }
        let written = write_fd(&uri, bytes);
        let finished = finish_export(&uri, mime, written.is_ok());
        written?;
        // The name the storage gave it (MediaStore renames a name another app holds), or ours
        // when it can't tell.
        match finished? {
            Some(n) if !n.is_empty() => Ok(n),
            _ => Ok(name),
        }
    }

    fn pick_export_folder(&self) -> bool {
        with_bridge(|env, c| {
            env.call_static_method(c, "pickExportFolder", "()Z", &[])?
                .z()
        })
        .unwrap_or(false)
    }

    fn picked_export_folder(&self) -> Option<Option<ExportLocation>> {
        let answer = with_bridge(|env, c| {
            let obj = env
                .call_static_method(c, "takePickedFolder", "()Ljava/lang/String;", &[])?
                .l()?;
            if obj.is_null() {
                return Ok(None);
            }
            Ok(Some(String::from(env.get_string(&JString::from(obj))?)))
        })
        .ok()??;
        Some(
            answer
                .split_once('\u{1f}')
                .map(|(uri, name)| ExportLocation::Folder {
                    uri: uri.to_string(),
                    name: name.to_string(),
                }),
        )
    }

    /// Asked once per process: walking the codec list is slow, and views ask on every build.
    fn heic_supported(&self) -> bool {
        static HEIC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *HEIC.get_or_init(|| {
            with_bridge(|env, c| env.call_static_method(c, "heicSupported", "()Z", &[])?.z())
                .unwrap_or(false)
        })
    }

    fn release_export_folder(&self, to: &ExportLocation) {
        let ExportLocation::Folder { uri, .. } = to else {
            return;
        };
        let _ = with_bridge(|env, c| {
            let juri = env.new_string(uri)?;
            env.call_static_method(
                c,
                "releaseExportFolder",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&JObject::from(juri))],
            )?;
            Ok(())
        });
    }

    fn encode_heic(
        &self,
        img: &ExportImage,
        quality: u8,
        exif: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        let dir = files_dir().ok_or("no app folder for the HEIC encoder")?;
        let path = dir.join("export.heic.tmp");
        let yuv = i420(img);
        let (w, h) = (img.size.w as i32, img.size.h as i32);
        let path_s = path.to_string_lossy().into_owned();
        let err = with_bridge(|env, c| {
            let jyuv = env.byte_array_from_slice(&yuv)?;
            let jexif = match exif {
                Some(e) => JObject::from(env.byte_array_from_slice(e)?),
                None => JObject::null(),
            };
            let jpath = env.new_string(&path_s)?;
            let obj = env
                .call_static_method(
                    c,
                    "encodeHeic",
                    "([BIII[BLjava/lang/String;)Ljava/lang/String;",
                    &[
                        JValue::Object(&JObject::from(jyuv)),
                        JValue::Int(w),
                        JValue::Int(h),
                        JValue::Int(quality as i32),
                        JValue::Object(&jexif),
                        JValue::Object(&JObject::from(jpath)),
                    ],
                )?
                .l()?;
            if obj.is_null() {
                return Ok(None);
            }
            Ok(Some(String::from(env.get_string(&JString::from(obj))?)))
        })?;
        let r = match err {
            Some(e) => Err(format!("HEIC: {e}")),
            None => std::fs::read(&path).map_err(|e| format!("HEIC: {e}")),
        };
        let _ = std::fs::remove_file(&path);
        r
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

/// The names in the export location (`tree`, or the Prism album).
fn export_names(tree: Option<&str>) -> Result<Vec<String>, String> {
    with_bridge(|env, c| {
        let jtree = match tree {
            Some(t) => JObject::from(env.new_string(t)?),
            None => JObject::null(),
        };
        let obj = env
            .call_static_method(
                c,
                "exportNames",
                "(Ljava/lang/String;)[Ljava/lang/String;",
                &[JValue::Object(&jtree)],
            )?
            .l()?;
        if obj.is_null() {
            return Ok(None);
        }
        let arr = JObjectArray::from(obj);
        let mut names = Vec::new();
        for i in 0..env.get_array_length(&arr)? {
            let s = JString::from(env.get_object_array_element(&arr, i)?);
            names.push(String::from(env.get_string(&s)?));
            // A folder may hold more names than the local frame has room for.
            env.delete_local_ref(s)?;
        }
        Ok(Some(names))
    })?
    .ok_or_else(|| "the export location can't be read".into())
}

/// Writes `bytes` to the export file `uri`.
fn write_fd(uri: &str, bytes: &[u8]) -> Result<(), String> {
    let fd = with_bridge(|env, c| {
        let juri = env.new_string(uri)?;
        env.call_static_method(
            c,
            "openExportFd",
            "(Ljava/lang/String;)I",
            &[JValue::Object(&JObject::from(juri))],
        )?
        .i()
    })?;
    if fd < 0 {
        return Err("the export file can't be opened".into());
    }
    use std::io::Write;
    use std::os::fd::FromRawFd;
    // SAFETY: `detachFd()` handed this process sole ownership of the open descriptor.
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    f.write_all(bytes)
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("write failed: {e}"))
}

/// Publishes (or, when not `ok`, deletes) the export file `uri`; its name when published.
/// Ends the export `uri` ([`PrismMedia.finishExport`]): when `ok`, publishes it and gives its
/// name (`Some("")` when that can't be read) or why it couldn't be published; else deletes it.
fn finish_export(uri: &str, mime: &str, ok: bool) -> Result<Option<String>, String> {
    with_bridge(|env, c| {
        let (juri, jmime) = (env.new_string(uri)?, env.new_string(mime)?);
        let obj = env
            .call_static_method(
                c,
                "finishExport",
                "(Ljava/lang/String;Ljava/lang/String;Z)Ljava/lang/String;",
                &[
                    JValue::Object(&JObject::from(juri)),
                    JValue::Object(&JObject::from(jmime)),
                    JValue::Bool(ok as u8),
                ],
            )?
            .l()?;
        if obj.is_null() {
            return Ok(None);
        }
        Ok(Some(String::from(env.get_string(&JString::from(obj))?)))
    })?
    .map_or(Ok(None), |n| match n.strip_prefix('!') {
        Some(e) => Err(e.to_string()),
        None => Ok(Some(n)),
    })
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
