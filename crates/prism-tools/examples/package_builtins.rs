use prism_tools::catalogue::PACKAGES;
use std::path::PathBuf;

fn main() {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("usage: package_builtins <out dir>"),
    );
    std::fs::create_dir_all(&out).expect("the out dir can be made");
    for package in PACKAGES {
        let packed = package
            .packed()
            .unwrap_or_else(|e| panic!("built-in package {}: {e}", package.dir));
        let id = packed.def.id.0.clone();
        std::fs::write(out.join(format!("{id}.zip")), &packed.zip).expect("the zip is written");
        let line = serde_json::json!({
            "id": id,
            "name": packed.def.name,
            "category": packed.def.category,
            "requires": { "package": prism_core::package::PACKAGE_FORMAT },
            "sha256": packed.sha256,
            "bytes": packed.zip.len(),
        });
        println!("{line}");
    }
}
