use prism_editor::editor::platform::{Media, host_media};
use prism_editor::{Layout, Shell};
use std::sync::Arc;

struct Desktop;

impl Shell for Desktop {
    const LAYOUT: Layout = Layout::Desktop;
    fn media() -> Arc<dyn Media> {
        host_media()
    }
}

fn main() {
    prism_editor::app::<Desktop>().run();
}
