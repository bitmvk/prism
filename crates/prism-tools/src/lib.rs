#[macro_use]
extern crate prism_core;
use prism_core::registry::{Extension, RegisterError, Registry, ValidatedTool};
use prism_core::tool::{Ctx, ToolDef};
use std::sync::Arc;

#[macro_use]
mod option_enum;
pub mod ai_mask;
pub mod catalogue;
pub mod installed;
pub mod lensfun;
pub mod matting;
pub mod sha256;
pub mod sources;
pub use prism_luau as luau;

pub fn attach_hooks(def: &mut ToolDef) -> Result<(), String> {
    prism_luau::attach(def, &luau_host())?;
    def.check_hooks()
}

pub fn luau_host() -> prism_luau::Host {
    prism_luau::Host {
        ml: Some(Arc::new(luau_ml)),
        lens_profiles: Some(Arc::new(lensfun::profile_for)),
    }
}

pub fn luau_ml(ctx: &Ctx) -> Option<Arc<dyn prism_core::host::Ml>> {
    ctx.host.ml().cloned()
}

fn unregistered(package: &catalogue::Package) -> ToolDef {
    let mut def = package
        .def()
        .unwrap_or_else(|e| panic!("built-in package {}: {e}", package.dir));
    attach_hooks(&mut def).unwrap_or_else(|e| panic!("built-in package {}: {e}", package.dir));
    def
}

fn validated(package: &catalogue::Package) -> ValidatedTool {
    let def = unregistered(package);
    let id = def.id.clone();
    ValidatedTool::from_the_checked_catalogue(def)
        .unwrap_or_else(|e| panic!("built-in tool {id}: {e}"))
}

pub fn builtins() -> &'static [ValidatedTool] {
    static BUILTINS: std::sync::OnceLock<Vec<ValidatedTool>> = std::sync::OnceLock::new();
    BUILTINS.get_or_init(|| {
        let packages = catalogue::PACKAGES;
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let per_thread = packages.len().div_ceil(threads).max(1);
        std::thread::scope(|scope| {
            let workers: Vec<_> = (packages.chunks(per_thread))
                .map(|chunk| scope.spawn(|| chunk.iter().map(validated).collect::<Vec<_>>()))
                .collect();
            (workers.into_iter())
                .flat_map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                .collect()
        })
    })
}

pub fn builtin(id: &str) -> &'static ValidatedTool {
    (builtins().iter())
        .find(|t| t.def().id.0 == id)
        .unwrap_or_else(|| panic!("{id} is not a built-in tool"))
}

pub struct Builtins;

impl Extension for Builtins {
    fn register(&self, reg: &mut Registry) -> Result<(), RegisterError> {
        builtins().iter().try_for_each(|t| reg.add(t.clone()))
    }
}
