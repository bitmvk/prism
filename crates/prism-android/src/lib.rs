//! Prism for Android: a thin shell over [`prism_editor`]. It brings the Android entry point
//! and the platform's services: the photo library, files folder, export folders and the HEIC
//! encoder and decoder through MediaStore and Prism's Kotlin bridge (`media_android.rs`,
//! `android/app/prism/editor/PrismMedia.kt`). The editor runs in its phone layout.

#[cfg(target_os = "android")]
mod media_android;

/// What this shell gives the editor: MediaStore on a phone (elsewhere, as when the workspace
/// builds on a desktop, that computer's Pictures folder), in the phone layout.
pub fn platform() -> prism_editor::Platform {
    #[cfg(target_os = "android")]
    {
        prism_editor::Platform {
            media: || std::sync::Arc::new(media_android::MediaStore),
            layout: prism_editor::Layout::Phone,
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        prism_editor::Platform::host(prism_editor::Layout::Phone)
    }
}

/// The Android entry point's body: runs the editor app.
pub fn start() {
    rune::App::new(prism_editor::app(platform())).run();
}

rune::android_main!(start);
