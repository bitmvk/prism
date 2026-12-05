//! Prism for Android: a thin shell over [`prism_editor`]. It brings the Android entry point
//! and the platform's services: the photo library, files folder, export folders and the HEIC
//! encoder and decoder through MediaStore and Prism's Kotlin bridge (`media_android.rs`,
//! `android/app/prism/editor/PrismMedia.kt`). The editor runs in its phone layout.

#[cfg(target_os = "android")]
mod media_android;

use prism_editor::editor::platform::Media;
use prism_editor::{Layout, Shell};
use std::sync::Arc;

/// The Android app as the editor's shell: MediaStore on a phone (elsewhere, as when the
/// workspace builds on a desktop, that computer's Pictures folder), in the phone layout.
pub struct Android;

impl Shell for Android {
    const LAYOUT: Layout = Layout::Phone;
    fn media() -> Arc<dyn Media> {
        #[cfg(target_os = "android")]
        {
            Arc::new(media_android::MediaStore)
        }
        #[cfg(not(target_os = "android"))]
        {
            prism_editor::editor::platform::host_media()
        }
    }
}

/// The Android entry point's body: runs the editor app.
pub fn start() {
    rune::App::new(prism_editor::app::<Android>()).run();
}

rune::android_main!(start);
