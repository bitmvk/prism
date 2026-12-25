#[cfg(any(target_os = "android", test))]
mod encoder_output;
#[cfg(any(target_os = "android", test))]
mod kotlin_bridge;
#[cfg(target_os = "android")]
mod media_android;

use prism_editor::editor::platform::Media;
use prism_editor::{Layout, Shell};
use std::sync::Arc;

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

pub fn start() {
    prism_editor::app::<Android>().run();
}

rune::android_main!(start);
