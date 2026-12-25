#[path = "../build/package_files.rs"]
mod package_files;

use package_files::{files_with_shared_modules, package_dirs, slash_path};
use prism_core::tool::ToolDef;
use std::path::{Path, PathBuf};

struct ToolsRepo(PathBuf);

impl ToolsRepo {
    fn holding(name: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!("prism-packed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (file, text) in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().expect("a file lies in the repo")).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Self(root)
    }

    fn packed_files(&self, package: &str) -> Vec<String> {
        files_with_shared_modules(&self.0, &self.0.join(package))
            .into_keys()
            .collect()
    }
}

impl Drop for ToolsRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const LUMA: &str = "fn luma(c: vec3f) -> f32 { return dot(c, vec3f(0.25, 0.5, 0.25)); }\n";
const SHARED_PASS: &str = "#include \"shared/luma.wgsl\"\n\
    fn run(ctx: PassCtx, p: Params) -> vec4f {\n\
    \x20   return vec4f(luma(textureLoad(core_input, ctx.px, 0).rgb));\n}\n";
const SHARED_PIXEL: &str = "#include \"shared/luma.wgsl\"\n\
    fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return vec4f(luma(px.rgb)); }\n";

fn grey_filter() -> String {
    prism_core::package::in_this_package_format(
        "id = \"test.grey\"\nversion = 1\nname = \"Grey\"\nicon = \"icon.svg\"\n\n\
         [kind]\ntype = \"filter\"\noutput = \"out\"\n\
         pixel = { wgsl = \"./shared//pixel.wgsl\", covers = [\"grey\"] }\n\n\
         [[kind.passes]]\nname = \"grey\"\nwgsl = \"shared/pass.wgsl\"\n\
         writes = { name = \"out\", format = \"rgba32f\" }\n",
    )
}

#[test]
fn a_package_holds_the_shared_shaders_its_manifest_names_and_what_they_include_once() {
    let manifest = grey_filter();
    let repo = ToolsRepo::holding(
        "named",
        &[
            ("grey/tool.toml", &manifest),
            ("grey/icon.svg", "<svg/>"),
            ("shared/pass.wgsl", SHARED_PASS),
            ("shared/pixel.wgsl", SHARED_PIXEL),
            ("shared/luma.wgsl", LUMA),
            ("shared/unused.wgsl", LUMA),
        ],
    );
    assert_eq!(
        repo.packed_files("grey"),
        [
            "icon.svg",
            "shared/luma.wgsl",
            "shared/pass.wgsl",
            "shared/pixel.wgsl",
            "tool.toml",
        ]
    );
    let files = files_with_shared_modules(&repo.0, &repo.0.join("grey"));
    let def = ToolDef::from_files(&|name| files.get(name).and_then(|p| std::fs::read(p).ok()))
        .expect("the packed files load by themselves");
    prism_core::registry::ValidatedTool::new(def).expect("the shared shaders assemble");
}

#[test]
fn two_packages_each_hold_the_pass_they_share_from_a_folder_of_the_shared_dir() {
    let manifest = grey_filter().replace("shared/pass.wgsl", "shared/passes/cover.wgsl");
    let repo = ToolsRepo::holding(
        "two",
        &[
            ("grey/tool.toml", &manifest),
            (
                "grain/tool.toml",
                &manifest.replace("test.grey", "test.grain"),
            ),
            ("shared/passes/cover.wgsl", SHARED_PASS),
            ("shared/pixel.wgsl", SHARED_PIXEL),
            ("shared/luma.wgsl", LUMA),
        ],
    );
    for package in ["grey", "grain"] {
        assert_eq!(
            repo.packed_files(package),
            [
                "shared/luma.wgsl",
                "shared/passes/cover.wgsl",
                "shared/pixel.wgsl",
                "tool.toml",
            ],
            "{package}"
        );
    }
}

#[test]
#[should_panic(expected = "`shared/missing.wgsl` not found")]
fn a_manifest_naming_a_shared_shader_that_is_not_there_fails_the_build() {
    let manifest = grey_filter().replace("shared/pass.wgsl", "shared/missing.wgsl");
    let repo = ToolsRepo::holding(
        "missing",
        &[
            ("grey/tool.toml", &manifest),
            ("shared/pixel.wgsl", "fn pixel() {}\n"),
        ],
    );
    repo.packed_files("grey");
}

#[test]
fn the_shared_dir_is_no_package() {
    let manifest = grey_filter();
    let repo = ToolsRepo::holding(
        "dirs",
        &[
            ("grey/tool.toml", &manifest),
            ("mask/deep/tool.toml", &manifest),
            ("shared/pass.wgsl", SHARED_PASS),
        ],
    );
    let found: Vec<String> = package_dirs(&repo.0)
        .iter()
        .map(|dir| slash_path(dir.strip_prefix(Path::new(&repo.0)).unwrap()))
        .collect();
    assert_eq!(found, ["grey", "mask/deep"]);
}
