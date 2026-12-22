pub(crate) use prism_editor::editor::platform::PLATFORM_FIELD_END;

#[derive(Clone, Copy, Debug)]
pub(crate) struct KotlinMethod {
    pub(crate) name: &'static str,
    pub(crate) jvm_signature: &'static str,
}

macro_rules! kotlin_methods {
    ($($constant:ident = $name:literal $jvm_signature:literal,)*) => {
        $(pub(crate) const $constant: KotlinMethod = KotlinMethod { name: $name, jvm_signature: $jvm_signature };)*
        #[cfg(test)]
        pub(crate) const EVERY_KOTLIN_METHOD: &[KotlinMethod] = &[$($constant),*];
    };
}

kotlin_methods! {
    FILES_DIR = "filesDir" "()Ljava/lang/String;",
    ACCESS = "access" "()I",
    REQUEST_ACCESS = "requestAccess" "()V",
    OPEN_APP_SETTINGS = "openAppSettings" "()Z",
    QUERY = "query" "()[B",
    THUMBNAIL = "thumbnail" "(Ljava/lang/String;I)Ljava/nio/ByteBuffer;",
    DECODE_IMAGE = "decodeImage" "(Ljava/nio/ByteBuffer;IJ)Ljava/nio/ByteBuffer;",
    CREATE_EXPORT = "createExport" "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
    PICK_EXPORT_FOLDER = "pickExportFolder" "()Z",
    TAKE_PICKED_FOLDER = "takePickedFolder" "()Ljava/lang/String;",
    HEIC_SUPPORTED = "heicSupported" "()Z",
    RELEASE_EXPORT_FOLDER = "releaseExportFolder" "(Ljava/lang/String;)V",
    ENCODE_HEIC = "encodeHeic" "(Ljava/nio/ByteBuffer;III[BLjava/lang/String;)Ljava/lang/String;",
    EXISTING_IDS = "existingIds" "()[J",
    EXPORT_NAMES = "exportNames" "(Ljava/lang/String;)[Ljava/lang/String;",
    OPEN_EXPORT_FD = "openExportFd" "(Ljava/lang/String;)I",
    FINISH_EXPORT = "finishExport" "(Ljava/lang/String;Ljava/lang/String;Z)Ljava/lang/String;",
    OPEN_FD = "openFd" "(Ljava/lang/String;)I",
    DIAGNOSTICS = "diagnostics" "()Ljava/lang/String;",
    SHARE_TEXT = "shareText" "(Ljava/lang/String;Ljava/lang/String;)Z",
}

#[cfg(test)]
pub(crate) struct NativeExport {
    pub(crate) name: &'static str,
    pub(crate) kotlin_forwarder: &'static str,
}

#[cfg(test)]
pub(crate) const EVERY_NATIVE_EXPORT: &[NativeExport] = &[
    NativeExport {
        name: "nativeAttach",
        kotlin_forwarder: "attach",
    },
    NativeExport {
        name: "nativeResumed",
        kotlin_forwarder: "resumed",
    },
    NativeExport {
        name: "nativeMemoryRanLow",
        kotlin_forwarder: "memoryRanLow",
    },
    NativeExport {
        name: "nativeImagesChanged",
        kotlin_forwarder: "watchImages",
    },
];

#[cfg(test)]
pub(crate) const KOTLIN_BRIDGE_CLASS: &str = "app.prism.editor.PrismMedia";

macro_rules! shared_with_kotlin {
    ($($constant:ident: $ty:ty = $value:expr,)*) => {
        $(pub(crate) const $constant: $ty = $value;)*
        #[cfg(test)]
        pub(crate) fn every_constant_shared_with_kotlin() -> Vec<(&'static str, tests::KotlinValue)> {
            let mut every = vec![$((stringify!($constant), tests::KotlinValue::from($constant))),*];
            every.extend([
                ("FIELD_END", tests::KotlinValue::from(PLATFORM_FIELD_END)),
                ("RECORD_END", tests::KotlinValue::from(prism_editor::editor::platform::PLATFORM_RECORD_END)),
            ]);
            every
        }
    };
}

shared_with_kotlin! {
    ACCESS_NONE: i32 = 0,
    ACCESS_SELECTED_PHOTOS: i32 = 1,
    ACCESS_FULL: i32 = 2,
    FD_PHOTO_GONE: i32 = -1,
    FD_FAILED: i32 = -2,
    ERROR_PREFIX: &str = "!",
    SIZE_HEADER_BYTES: usize = 8,
    SIZE_AND_ROW_BYTES_HEADER_BYTES: usize = 12,
}

#[cfg(test)]
mod tests;
