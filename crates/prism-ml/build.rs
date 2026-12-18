const SYSTEMS_THAT_RUN_LITERT_MODELS_INSTEAD: [&str; 2] = ["android", "ios"];

fn main() {
    prism_lint::deny_comments_in_build_script(&["."]);
    println!("cargo::rustc-check-cfg=cfg(onnx_runs_here)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").expect("cargo names the target system");
    if !SYSTEMS_THAT_RUN_LITERT_MODELS_INSTEAD.contains(&os.as_str()) {
        println!("cargo::rustc-cfg=onnx_runs_here");
    }
}
