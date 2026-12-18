#[cfg(target_os = "ios")]
mod image_io;
#[cfg(target_os = "ios")]
mod photo_library;

use prism_editor::editor::platform::Media;
use prism_editor::{Layout, Shell};
use std::sync::Arc;

struct Ipad;

impl Shell for Ipad {
    const LAYOUT: Layout = Layout::Tablet;
    fn media() -> Arc<dyn Media> {
        #[cfg(target_os = "ios")]
        {
            Arc::new(photo_library::PhotoLibrary)
        }
        #[cfg(not(target_os = "ios"))]
        {
            prism_editor::editor::platform::host_media()
        }
    }
}

fn main() {
    prism_editor::app::<Ipad>().run();
}
