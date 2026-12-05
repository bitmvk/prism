//! Runs the phone layout on a desktop (development and snapshots): `cargo run -p prism-editor
//! --bin prism-phone -- --snap out.png --scene photo` (with `PRISM_SNAP_FILE=photo.nef`).

use prism_editor::editor::platform::{Media, host_media};
use prism_editor::{Layout, Shell};
use std::sync::Arc;

/// This computer's Pictures folder, in the phone layout.
struct PhoneOnHost;

impl Shell for PhoneOnHost {
    const LAYOUT: Layout = Layout::Phone;
    fn media() -> Arc<dyn Media> {
        host_media()
    }
}

fn main() {
    let mut spec = prism_editor::app::<PhoneOnHost>();
    spec.scenes = &[("photo", prism_editor::scene_photo)];
    rune::run(spec);
}
