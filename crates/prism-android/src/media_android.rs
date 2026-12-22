#![allow(unsafe_code)]

use crate::kotlin_bridge::{
    self, ACCESS_FULL, ACCESS_NONE, ACCESS_SELECTED_PHOTOS, ERROR_PREFIX, FD_FAILED, FD_PHOTO_GONE,
    KotlinMethod, PLATFORM_FIELD_END, SIZE_AND_ROW_BYTES_HEADER_BYTES, SIZE_HEADER_BYTES,
};
use jni::objects::JValueOwned;
use jni::objects::{
    GlobalRef, JByteArray, JByteBuffer, JClass, JLongArray, JObject, JObjectArray, JString, JValue,
};
use jni::{JNIEnv, JavaVM};
use prism_editor::editor::platform::{
    Access, Exists, ExportImage, ExportLocation, Media, MediaItem, MemoryWarnings, Thumb, i420,
    media_store_id, parse_media_store, sort_newest_first, unique_name,
};
use rune::{FileHandle, FileHandleProvider};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

static BRIDGE: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

static ACTIVITY_RESUMES: AtomicU64 = AtomicU64::new(0);

static IMAGE_CHANGES: AtomicU64 = AtomicU64::new(0);

static MEMORY_WARNINGS: MemoryWarnings = MemoryWarnings::new();

const ANDROID_UIDS_PER_USER: u32 = 100_000;

const HEIC_ENCODER_OUTPUT_FILE: &str = "export.heic.tmp";

const ACCESS_CACHE_TTL: Duration = Duration::from_millis(500);

struct CachedAccess {
    access: Access,
    checked_at: Instant,
}

static ACCESS_CACHE: Mutex<Option<CachedAccess>> = Mutex::new(None);

fn lock_access_cache() -> MutexGuard<'static, Option<CachedAccess>> {
    ACCESS_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn invalidate_access_cache() {
    *lock_access_cache() = None;
}

fn cached_access() -> Access {
    let fresh = {
        let cache = lock_access_cache();
        cache
            .as_ref()
            .filter(|cached| cached.checked_at.elapsed() < ACCESS_CACHE_TTL)
            .map(|cached| cached.access)
    };
    if let Some(access) = fresh {
        return access;
    }
    let access = query_access();
    *lock_access_cache() = Some(CachedAccess {
        access,
        checked_at: Instant::now(),
    });
    access
}

fn query_access() -> Access {
    match with_bridge(|env, c| call_kotlin(env, c, kotlin_bridge::ACCESS, &[])?.i()) {
        Ok(ACCESS_FULL) => Access::Full,
        Ok(ACCESS_SELECTED_PHOTOS) => Access::Partial,
        Ok(ACCESS_NONE) | Err(_) => Access::None,
        Ok(unknown) => {
            eprintln!("prism: the platform answered the unknown access code {unknown}");
            Access::None
        }
    }
}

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

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_prism_editor_PrismMedia_nativeResumed<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    invalidate_access_cache();
    ACTIVITY_RESUMES.fetch_add(1, Ordering::SeqCst);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_prism_editor_PrismMedia_nativeImagesChanged<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    IMAGE_CHANGES.fetch_add(1, Ordering::SeqCst);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_prism_editor_PrismMedia_nativeMemoryRanLow<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    MEMORY_WARNINGS.memory_ran_low();
}

fn call_kotlin<'local>(
    env: &mut JNIEnv<'local>,
    class: &JClass,
    method: KotlinMethod,
    args: &[JValue],
) -> jni::errors::Result<JValueOwned<'local>> {
    env.call_static_method(class, method.name, method.jvm_signature, args)
}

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

fn files_dir() -> Option<PathBuf> {
    bridge_files_dir().or_else(proc_files_dir)
}

fn proc_files_dir() -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let cmdline = std::fs::read("/proc/self/cmdline").ok()?;
    let name = cmdline.split(|&b| b == 0).next()?;
    let package = std::str::from_utf8(name).ok()?.split(':').next()?;
    if package.is_empty() || package.contains('/') {
        eprintln!("prism: unexpected Android package name {package:?}");
        return None;
    }
    let user = std::fs::metadata("/proc/self").ok()?.uid() / ANDROID_UIDS_PER_USER;
    let data_dir = PathBuf::from(format!("/data/user/{user}/{package}"));
    if !data_dir.is_dir() {
        eprintln!("prism: Android data dir {} not found", data_dir.display());
        return None;
    }
    Some(data_dir.join("files"))
}

fn bridge_files_dir() -> Option<PathBuf> {
    with_bridge(|env, c| {
        let obj = call_kotlin(env, c, kotlin_bridge::FILES_DIR, &[])?.l()?;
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

const OPAQUE_ALPHA: u8 = u8::MAX;
const TRANSPARENT_ALPHA: u8 = u8::MIN;
const CHANNELS_PER_PIXEL: usize = 4;
const UNPREMULTIPLY_SCALE_BITS: u32 = 16;
const UNPREMULTIPLY_SCALE: u32 = 1 << UNPREMULTIPLY_SCALE_BITS;
const UNPREMULTIPLY_ROUNDING: u32 = UNPREMULTIPLY_SCALE / 2;

const fn unpremultiply_reciprocals() -> [u32; 256] {
    let mut reciprocals = [0u32; 256];
    let scaled_max = u8::MAX as u32 * UNPREMULTIPLY_SCALE;
    let mut alpha = 1usize;
    while alpha < reciprocals.len() {
        let alpha_u32 = alpha as u32;
        reciprocals[alpha] = (scaled_max + alpha_u32 - 1) / alpha_u32;
        alpha += 1;
    }
    reciprocals
}

const UNPREMULTIPLY_RECIPROCAL: [u32; 256] = unpremultiply_reciprocals();

fn unpremultiply_channel(channel: u8, reciprocal: u32) -> u8 {
    ((channel as u32 * reciprocal + UNPREMULTIPLY_ROUNDING) >> UNPREMULTIPLY_SCALE_BITS)
        .min(u8::MAX as u32) as u8
}

fn straight_rgba_from_premultiplied_rows(bytes: &[u8]) -> Result<Thumb, String> {
    let bad = || "bad image from the platform".to_string();
    let be = |at: usize| -> Option<usize> {
        Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    let width = be(0).ok_or_else(bad)?;
    let height = be(4).ok_or_else(bad)?;
    let stride = be(8).ok_or_else(bad)?;
    let rows = bytes
        .get(SIZE_AND_ROW_BYTES_HEADER_BYTES..)
        .ok_or_else(bad)?;
    let row_bytes = width.checked_mul(CHANNELS_PER_PIXEL).ok_or_else(bad)?;
    let required = stride.checked_mul(height).ok_or_else(bad)?;
    let rgba_len = row_bytes.checked_mul(height).ok_or_else(bad)?;
    if stride == 0 || stride < row_bytes || rows.len() < required {
        return Err(bad());
    }
    let rows_are_opaque = rows.chunks_exact(stride).take(height).all(|row| {
        row[..row_bytes]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == OPAQUE_ALPHA)
    });
    if rows_are_opaque {
        let mut rgba = Vec::with_capacity(rgba_len);
        if stride == row_bytes {
            rgba.extend_from_slice(&rows[..rgba_len]);
        } else {
            for row in rows.chunks_exact(stride).take(height) {
                rgba.extend_from_slice(&row[..row_bytes]);
            }
        }
        return Ok(Thumb {
            width: width as u32,
            height: height as u32,
            rgba,
        });
    }
    let mut rgba = Vec::with_capacity(rgba_len);
    for row in rows.chunks_exact(stride).take(height) {
        for p in row[..row_bytes].as_chunks::<4>().0 {
            let alpha = p[3];
            match alpha {
                OPAQUE_ALPHA => rgba.extend_from_slice(p),
                TRANSPARENT_ALPHA => rgba.extend([0, 0, 0, 0]),
                _ => {
                    let reciprocal = UNPREMULTIPLY_RECIPROCAL[alpha as usize];
                    rgba.extend([
                        unpremultiply_channel(p[0], reciprocal),
                        unpremultiply_channel(p[1], reciprocal),
                        unpremultiply_channel(p[2], reciprocal),
                        alpha,
                    ]);
                }
            }
        }
    }
    Ok(Thumb {
        width: width as u32,
        height: height as u32,
        rgba,
    })
}

fn straight_rgba_after_size_header(bytes: &[u8]) -> Result<Thumb, String> {
    let bad = || "bad image from the platform".to_string();
    let (Some(width_bytes), Some(height_bytes)) =
        (bytes.get(0..4), bytes.get(4..SIZE_HEADER_BYTES))
    else {
        return Err(bad());
    };
    let width = u32::from_be_bytes(width_bytes.try_into().expect("4 bytes"));
    let height = u32::from_be_bytes(height_bytes.try_into().expect("4 bytes"));
    let rgba_bytes = bytes.get(SIZE_HEADER_BYTES..).ok_or_else(bad)?;
    let expected_len = (width as u64)
        .checked_mul(height as u64)
        .and_then(|pixels| pixels.checked_mul(CHANNELS_PER_PIXEL as u64))
        .ok_or_else(bad)?;
    if rgba_bytes.len() as u64 != expected_len {
        return Err(bad());
    }
    Ok(Thumb {
        width,
        height,
        rgba: rgba_bytes.to_vec(),
    })
}

impl Media for MediaStore {
    fn access(&self) -> Access {
        cached_access()
    }

    fn request_access(&self) {
        invalidate_access_cache();
        let _ = with_bridge(|env, c| {
            call_kotlin(env, c, kotlin_bridge::REQUEST_ACCESS, &[]).map(|_| ())
        });
        invalidate_access_cache();
    }

    fn open_app_settings(&self) -> bool {
        invalidate_access_cache();
        let opened =
            with_bridge(|env, c| call_kotlin(env, c, kotlin_bridge::OPEN_APP_SETTINGS, &[])?.z())
                .unwrap_or(false);
        invalidate_access_cache();
        opened
    }

    fn resumes(&self) -> u64 {
        ACTIVITY_RESUMES.load(Ordering::SeqCst)
    }

    fn items_revision(&self) -> Option<u64> {
        let changes = IMAGE_CHANGES.load(Ordering::SeqCst);
        Some(changes + ACTIVITY_RESUMES.load(Ordering::SeqCst))
    }

    fn memory_warnings(&self) -> Option<&MemoryWarnings> {
        Some(&MEMORY_WARNINGS)
    }

    fn files_dir(&self) -> Option<PathBuf> {
        files_dir()
    }

    fn items(&self) -> Result<Vec<MediaItem>, String> {
        let bytes = with_bridge(|env, c| {
            let obj = call_kotlin(env, c, kotlin_bridge::QUERY, &[])?.l()?;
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
        let opened = open_fd(uri)?;
        let name = if name.is_empty() { uri } else { name };
        Ok(FileHandle::from_provider(
            name.to_string(),
            ContentUri::with_opened(uri.to_string(), opened),
        ))
    }

    fn thumbnail(&self, uri: &str, long_edge: u32) -> Result<Option<Thumb>, String> {
        with_bridge(|env, c| {
            let juri = env.new_string(uri)?;
            let obj = call_kotlin(
                env,
                c,
                kotlin_bridge::THUMBNAIL,
                &[
                    JValue::Object(&JObject::from(juri)),
                    JValue::Int(long_edge.min(i32::MAX as u32) as i32),
                ],
            )?
            .l()?;
            if obj.is_null() {
                return Ok(None);
            }
            let out = JByteBuffer::from(obj);
            let at = env.get_direct_buffer_address(&out)?;
            let len = env.get_direct_buffer_capacity(&out)?;
            let px = unsafe { std::slice::from_raw_parts(at, len) };
            Ok(Some(straight_rgba_after_size_header(px)))
        })?
        .transpose()
    }

    fn decode_image(
        &self,
        bytes: &[u8],
        long_edge: Option<u32>,
        max_pixels: u64,
    ) -> Result<Option<Thumb>, String> {
        with_bridge(|env, c| {
            let file =
                unsafe { env.new_direct_byte_buffer(bytes.as_ptr().cast_mut(), bytes.len()) }?;
            let obj = call_kotlin(
                env,
                c,
                kotlin_bridge::DECODE_IMAGE,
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
            let px = unsafe { std::slice::from_raw_parts(at, len) };
            Ok(Some(straight_rgba_from_premultiplied_rows(px)))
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
            let obj = call_kotlin(
                env,
                c,
                kotlin_bridge::CREATE_EXPORT,
                &[
                    JValue::Object(&jtree),
                    JValue::Object(&JObject::from(jname)),
                    JValue::Object(&JObject::from(jmime)),
                ],
            )?
            .l()?;
            Ok(String::from(env.get_string(&JString::from(obj))?))
        })?;
        if let Some(e) = uri.strip_prefix(ERROR_PREFIX) {
            return Err(e.to_string());
        }
        let written = write_fd(&uri, bytes);
        let stored_name = finish_export(&uri, mime, written.is_ok());
        written?;
        match stored_name? {
            Some(n) if !n.is_empty() => Ok(n),
            _ => Ok(name),
        }
    }

    fn pick_export_folder(&self) -> bool {
        with_bridge(|env, c| call_kotlin(env, c, kotlin_bridge::PICK_EXPORT_FOLDER, &[])?.z())
            .unwrap_or(false)
    }

    fn picked_export_folder(&self) -> Option<Option<ExportLocation>> {
        let answer = with_bridge(|env, c| {
            let obj = call_kotlin(env, c, kotlin_bridge::TAKE_PICKED_FOLDER, &[])?.l()?;
            if obj.is_null() {
                return Ok(None);
            }
            Ok(Some(String::from(env.get_string(&JString::from(obj))?)))
        })
        .ok()??;
        Some(
            answer
                .split_once(PLATFORM_FIELD_END)
                .map(|(uri, name)| ExportLocation::Folder {
                    uri: uri.to_string(),
                    name: name.to_string(),
                }),
        )
    }

    fn heic_supported(&self) -> bool {
        static HEIC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *HEIC.get_or_init(|| {
            with_bridge(|env, c| call_kotlin(env, c, kotlin_bridge::HEIC_SUPPORTED, &[])?.z())
                .unwrap_or(false)
        })
    }

    fn release_export_folder(&self, to: &ExportLocation) {
        let ExportLocation::Folder { uri, .. } = to else {
            return;
        };
        let _ = with_bridge(|env, c| {
            let juri = env.new_string(uri)?;
            call_kotlin(
                env,
                c,
                kotlin_bridge::RELEASE_EXPORT_FOLDER,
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
        let path = dir.join(HEIC_ENCODER_OUTPUT_FILE);
        let yuv = i420(img);
        let (w, h) = (img.size.w as i32, img.size.h as i32);
        let path_s = path.to_string_lossy().into_owned();
        let err = with_bridge(|env, c| {
            let jyuv = unsafe { env.new_direct_byte_buffer(yuv.as_ptr().cast_mut(), yuv.len()) }?;
            let jexif = match exif {
                Some(e) => JObject::from(env.byte_array_from_slice(e)?),
                None => JObject::null(),
            };
            let jpath = env.new_string(&path_s)?;
            let obj = call_kotlin(
                env,
                c,
                kotlin_bridge::ENCODE_HEIC,
                &[
                    JValue::Object(&jyuv),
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
        drop(yuv);
        let r = match err {
            Some(e) => Err(format!("HEIC: {e}")),
            None => std::fs::read(&path).map_err(|e| format!("HEIC: {e}")),
        };
        let _ = std::fs::remove_file(&path);
        r
    }

    fn platform_diagnostics(&self) -> Option<String> {
        with_bridge(|env, c| {
            let obj = call_kotlin(env, c, kotlin_bridge::DIAGNOSTICS, &[])?.l()?;
            if obj.is_null() {
                return Ok(None);
            }
            Ok(Some(String::from(env.get_string(&JString::from(obj))?)))
        })
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
    }

    fn share_text(&self, title: &str, text: &str) -> bool {
        with_bridge(|env, c| {
            let jtitle = env.new_string(title)?;
            let jtext = env.new_string(text)?;
            call_kotlin(
                env,
                c,
                kotlin_bridge::SHARE_TEXT,
                &[
                    JValue::Object(&JObject::from(jtitle)),
                    JValue::Object(&JObject::from(jtext)),
                ],
            )?
            .z()
        })
        .unwrap_or(false)
    }

    fn exists(&self, uris: &[String]) -> Vec<Exists> {
        if self.access() != Access::Full {
            return vec![Exists::Unknown; uris.len()];
        }
        let ids = with_bridge(|env, c| {
            let obj = call_kotlin(env, c, kotlin_bridge::EXISTING_IDS, &[])?.l()?;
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
                None => exists_by_opening(uri),
            })
            .collect()
    }
}

fn exists_by_opening(uri: &str) -> Exists {
    match open_fd(uri) {
        Ok(_) => Exists::Present,
        Err(OpenFdError::Gone) => Exists::Gone,
        Err(OpenFdError::Unavailable(_)) => Exists::Unknown,
    }
}

fn export_names(tree: Option<&str>) -> Result<Vec<String>, String> {
    with_bridge(|env, c| {
        let jtree = match tree {
            Some(t) => JObject::from(env.new_string(t)?),
            None => JObject::null(),
        };
        let obj = call_kotlin(
            env,
            c,
            kotlin_bridge::EXPORT_NAMES,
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
            env.delete_local_ref(s)?;
        }
        Ok(Some(names))
    })?
    .ok_or_else(|| "the export location can't be read".into())
}

fn write_fd(uri: &str, bytes: &[u8]) -> Result<(), String> {
    let fd = with_bridge(|env, c| {
        let juri = env.new_string(uri)?;
        call_kotlin(
            env,
            c,
            kotlin_bridge::OPEN_EXPORT_FD,
            &[JValue::Object(&JObject::from(juri))],
        )?
        .i()
    })?;
    let Ok(fd) = fd_from_the_bridge(fd) else {
        return Err("the export file can't be opened".into());
    };
    use std::io::Write;
    let mut f = file_from_detached_fd(fd);
    f.write_all(bytes)
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("write failed: {e}"))
}

fn finish_export(uri: &str, mime: &str, ok: bool) -> Result<Option<String>, String> {
    with_bridge(|env, c| {
        let (juri, jmime) = (env.new_string(uri)?, env.new_string(mime)?);
        let obj = call_kotlin(
            env,
            c,
            kotlin_bridge::FINISH_EXPORT,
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
    .map_or(Ok(None), |n| match n.strip_prefix(ERROR_PREFIX) {
        Some(e) => Err(e.to_string()),
        None => Ok(Some(n)),
    })
}

enum OpenFdError {
    Gone,
    Unavailable(String),
}

impl From<OpenFdError> for String {
    fn from(e: OpenFdError) -> String {
        match e {
            OpenFdError::Gone => "the photo is no longer there".into(),
            OpenFdError::Unavailable(e) => e,
        }
    }
}

fn open_fd(uri: &str) -> Result<std::fs::File, OpenFdError> {
    let fd = with_bridge(|env, c| {
        let juri = env.new_string(uri)?;
        call_kotlin(
            env,
            c,
            kotlin_bridge::OPEN_FD,
            &[JValue::Object(&JObject::from(juri))],
        )?
        .i()
    })
    .map_err(OpenFdError::Unavailable)?;
    match fd_from_the_bridge(fd) {
        Ok(fd) => Ok(file_from_detached_fd(fd)),
        Err(FdRefusal::PhotoGone) => Err(OpenFdError::Gone),
        Err(FdRefusal::Failed) => Err(OpenFdError::Unavailable(
            "the photo can't be opened now".into(),
        )),
    }
}

enum FdRefusal {
    PhotoGone,
    Failed,
}

fn fd_from_the_bridge(code: i32) -> Result<i32, FdRefusal> {
    match code {
        FD_PHOTO_GONE => Err(FdRefusal::PhotoGone),
        FD_FAILED => Err(FdRefusal::Failed),
        fd if fd >= 0 => Ok(fd),
        unknown => {
            eprintln!("prism: the platform answered the unknown fd code {unknown}");
            Err(FdRefusal::Failed)
        }
    }
}

fn file_from_detached_fd(fd: i32) -> std::fs::File {
    use std::os::fd::FromRawFd;
    unsafe { std::fs::File::from_raw_fd(fd) }
}

struct ContentUri {
    uri: String,
    opened: Mutex<Option<std::fs::File>>,
}

impl ContentUri {
    fn with_opened(uri: String, opened: std::fs::File) -> Self {
        Self {
            uri,
            opened: Mutex::new(Some(opened)),
        }
    }
}

impl FileHandleProvider for ContentUri {
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        if let Some(file) = self
            .opened
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            return Ok(Box::new(file));
        }
        match open_fd(&self.uri) {
            Ok(f) => Ok(Box::new(f)),
            Err(OpenFdError::Gone) => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "the photo is no longer there",
            )),
            Err(OpenFdError::Unavailable(e)) => Err(std::io::Error::other(e)),
        }
    }
}
