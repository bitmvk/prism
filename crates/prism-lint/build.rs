#[path = "src/lib.rs"]
mod lint;

fn main() {
    lint::deny_comments_in_build_script(&lint::WORKSPACE_PATHS_OUTSIDE_THE_CRATES);
}
