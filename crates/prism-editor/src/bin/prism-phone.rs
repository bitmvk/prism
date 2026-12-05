//! Runs the phone layout on a desktop (development and snapshots): `cargo run -p prism-editor
//! --bin prism-phone -- --snap out.png --scene photo` (with `PRISM_SNAP_FILE=photo.nef`).

use prism_editor::{Layout, Platform};

fn main() {
    let mut spec = prism_editor::app(Platform::host(Layout::Phone));
    spec.scenes = &[("photo", prism_editor::scene_photo)];
    rune::run(spec);
}
