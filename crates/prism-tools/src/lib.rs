#[macro_use]
extern crate prism_core;
use prism_core::registry::{Extension, RegisterError, Registry, ValidatedTool};
use prism_core::tool::{Ctx, ToolDef};
use std::sync::Arc;

#[macro_use]
mod option_enum;
pub mod ai_mask;
pub mod catalogue;
#[cfg(test)]
mod conformance;
pub mod installed;
pub mod lensfun;
pub mod matting;
pub mod sources;
pub mod vignette_correction;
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
    let mut def = package.def().unwrap_or_else(|e| panic!("built-in package {}: {e}", package.dir));
    attach_hooks(&mut def).unwrap_or_else(|e| panic!("built-in package {}: {e}", package.dir));
    def
}

pub fn builtins() -> &'static [ValidatedTool] {
    static BUILTINS: std::sync::OnceLock<Vec<ValidatedTool>> = std::sync::OnceLock::new();
    BUILTINS.get_or_init(|| {
        (catalogue::PACKAGES.iter())
            .map(|package| {
                let def = unregistered(package);
                let id = def.id.clone();
                ValidatedTool::from_the_checked_catalogue(def).unwrap_or_else(|e| panic!("built-in tool {id}: {e}"))
            })
            .collect()
    })
}

pub fn builtin(id: &str) -> &'static ValidatedTool {
    (builtins().iter())
        .find(|t| t.def().id.0 == id)
        .unwrap_or_else(|| panic!("{id} is not a built-in tool"))
}

pub fn builtin_variant(id: &str) -> ToolDef {
    let at = (builtins().iter())
        .position(|t| t.def().id.0 == id)
        .unwrap_or_else(|| panic!("{id} is not a built-in tool"));
    unregistered(&catalogue::PACKAGES[at])
}

pub struct Builtins;

impl Extension for Builtins {
    fn register(&self, reg: &mut Registry) -> Result<(), RegisterError> {
        builtins().iter().try_for_each(|t| reg.add(t.clone()))
    }
}
