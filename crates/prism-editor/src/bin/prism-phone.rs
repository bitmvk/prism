use prism_editor::editor::platform::{Media, host_media};
use prism_editor::{Layout, Shell};
use std::sync::Arc;

struct PhoneOnHost;

impl Shell for PhoneOnHost {
    const LAYOUT: Layout = Layout::Phone;
    fn media() -> Arc<dyn Media> {
        host_media()
    }
}

fn main() {
    prism_editor::app::<PhoneOnHost>().run();
}
