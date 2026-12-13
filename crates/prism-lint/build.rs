#[path = "src/lib.rs"]
mod lint;

fn main() {
    lint::deny_comments_in_build_script(&[
        ".",
        "../../Cargo.toml",
        "../../rust-toolchain.toml",
        "../../scripts",
        "../../models",
    ]);
}
