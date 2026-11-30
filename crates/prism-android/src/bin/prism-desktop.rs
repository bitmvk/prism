//! Desktop development runner for the Android UI: `cargo run -p prism-android --bin
//! prism-desktop -- --snap out.png --scene photo` (with `PRISM_SNAP_FILE=photo.nef`).

fn main() {
    let mut spec = prism_android::app();
    spec.scenes = &[("photo", prism_android::scene_photo)];
    rune::run(spec);
}
