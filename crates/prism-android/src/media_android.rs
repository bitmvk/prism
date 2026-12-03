//! Android's MediaStore as the picker's [`Media`], through `android/app/prism/editor/PrismMedia.kt`
//! (Prism's activity attaches it at start, handing over the JavaVM). Rune exposes no JNI of its
//! own to apps, so this bridge is Prism's.

#![allow(unsafe_code)]

use crate::media::{Access, Media, MediaItem, MediaKind, Thumb};
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::{JNIEnv, JavaVM};
use rune::{FileHandle, FileHandleProvider};
use std::sync::OnceLock;

/// The JavaVM and `PrismMedia`'s class: looked up once on the UI thread, since a native worker
/// thread's class loader cannot find app classes.
static BRIDGE: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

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

/// Runs `f` with a JNIEnv for this thread and `PrismMedia`'s class. A Java exception becomes
/// an error (and is cleared).
fn with_bridge<R>(
    f: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<R>,
) -> Result<R, String> {
    let (vm, class) = BRIDGE.get().ok_or("the media bridge is not attached")?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let class: &JClass = class.as_obj().into();
    let r = f(&mut env, class);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    r.map_err(|e| e.to_string())
}

/// Fields per image in `PrismMedia.query()`'s flat array.
const FIELDS: usize = 6;

pub(crate) struct MediaStore;

impl Media for MediaStore {
    fn access(&self) -> Access {
        match with_bridge(|env, c| env.call_static_method(c, "access", "()I", &[])?.i()) {
            Ok(1) => Access::Granted,
            _ => Access::NotGranted,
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

    fn items(&self) -> Result<Vec<MediaItem>, String> {
        with_bridge(|env, c| {
            let arr: JObjectArray = env
                .call_static_method(c, "query", "()[Ljava/lang/String;", &[])?
                .l()?
                .into();
            let n = env.get_array_length(&arr)? as usize;
            let mut fields = Vec::with_capacity(FIELDS);
            let mut out = Vec::with_capacity(n / FIELDS);
            for i in 0..n {
                let obj = env.get_object_array_element(&arr, i as i32)?;
                let s: String = env.get_string(&JString::from(obj))?.into();
                fields.push(s);
                if fields.len() == FIELDS {
                    let [uri, name, album_id, album, mime, date]: [String; FIELDS] =
                        std::mem::take(&mut fields)
                            .try_into()
                            .expect("FIELDS strings");
                    out.push(MediaItem {
                        kind: MediaKind::of(&mime, &name),
                        uri,
                        name,
                        album_id,
                        album,
                        date: date.parse().unwrap_or(0),
                    });
                }
            }
            Ok(out)
        })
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

    fn thumbnail(&self, uri: &str, long_edge: u32) -> Result<Thumb, String> {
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
        match bytes {
            Some(b) if b.len() >= 8 => {
                let width = u32::from_be_bytes(b[0..4].try_into().expect("4 bytes"));
                let height = u32::from_be_bytes(b[4..8].try_into().expect("4 bytes"));
                let rgba = b[8..].to_vec();
                if rgba.len() as u64 != width as u64 * height as u64 * 4 {
                    return Err("bad thumbnail".into());
                }
                Ok(Thumb {
                    width,
                    height,
                    rgba,
                })
            }
            // No system thumbnail (some raw formats): decode the file itself.
            _ => crate::media::decode_thumbnail(&self.open(uri, "")?, long_edge),
        }
    }

    fn exists(&self, uri: &str) -> bool {
        open_fd(uri).is_ok()
    }
}

/// Opens `uri` for reading through the content resolver.
fn open_fd(uri: &str) -> Result<std::fs::File, String> {
    let fd = with_bridge(|env, c| {
        let juri = env.new_string(uri)?;
        env.call_static_method(
            c,
            "openFd",
            "(Ljava/lang/String;)I",
            &[JValue::Object(&JObject::from(juri))],
        )?
        .i()
    })?;
    if fd < 0 {
        return Err("the photo is no longer there".into());
    }
    use std::os::fd::FromRawFd;
    // SAFETY: `detachFd()` handed this process sole ownership of the open descriptor.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// A photo read by its content URI, opened afresh for every read.
struct ContentUri(String);

impl FileHandleProvider for ContentUri {
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        open_fd(&self.0)
            .map(|f| Box::new(f) as Box<dyn std::io::Read + Send>)
            .map_err(std::io::Error::other)
    }
}
