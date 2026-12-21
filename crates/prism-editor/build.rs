fn main() {
    prism_lint::deny_comments_in_build_script(&["src", "build.rs", "Cargo.toml"]);
}
