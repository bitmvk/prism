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
#[cfg(test)]
mod reference;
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

#[cfg(test)]
mod tests {
    use super::*;

    use prism_core::color::Cct;
    use prism_core::params::ParamKind;

    #[test]
    fn white_balance_ranges_match_the_as_shot_clamp() {
        let def = builtin_variant("builtin.white_balance");
        let range = |key: &str| match def.params.iter().find(|p| p.key == key).map(|p| &p.kind) {
            Some(ParamKind::Float { min, max, .. }) => (f64::from(*min), f64::from(*max)),
            other => panic!("{key}: {other:?}"),
        };
        assert_eq!(range("temperature"), Cct::KELVIN_RANGE);
        assert_eq!(range("tint"), Cct::TINT_RANGE);
        let d = def.default_params();
        assert_eq!(
            (d.at_as::<f32>(param_path!("temperature")), d.at_as::<f32>(param_path!("tint"))),
            (
                Some(Cct::NEUTRAL.kelvin as f32),
                Some(Cct::NEUTRAL.tint as f32)
            )
        );
    }

    fn float_range(def: &ToolDef, group: Option<&str>, key: &str) -> (f32, f32) {
        let specs = match group {
            None => &def.params[..],
            Some(g) => match &def.params.iter().find(|p| p.key == g).unwrap().kind {
                ParamKind::Struct { fields } => fields,
                other => panic!("{g}: {other:?}"),
            },
        };
        match &specs.iter().find(|p| p.key == key).unwrap().kind {
            ParamKind::Float { min, max, .. } => (*min, *max),
            other => panic!("{key}: {other:?}"),
        }
    }

    fn builtin(id: &str) -> ToolDef {
        builtin_variant(id)
    }

    #[test]
    fn slider_ranges_in_code_match_the_tool_tomls() {
        let radial = builtin("builtin.mask.radial");
        assert_eq!(float_range(&radial, None, "radius_x"), crate::reference::RADIUS_RANGE);
        assert_eq!(float_range(&radial, None, "radius_y"), crate::reference::RADIUS_RANGE);
    }
}
