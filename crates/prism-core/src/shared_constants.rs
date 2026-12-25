use crate::package::PackageError;
use crate::params::{ParamKind, ParamSpec};
use serde::Deserialize;
use std::collections::BTreeMap;

pub(crate) struct WgslConstant {
    name: String,
    declaration: String,
    declared_by: DeclaredBy,
}

#[derive(Clone)]
pub(crate) enum DeclaredBy {
    TheToolsConstants,
    ThePassConstants { pass: String },
    AnEnumOption { param: String, option: String },
}

impl std::fmt::Display for DeclaredBy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TheToolsConstants => f.write_str("tool.toml's `[constants]`"),
            Self::ThePassConstants { pass } => write!(f, "the `constants` of pass `{pass}`"),
            Self::AnEnumOption { param, option } => {
                write!(f, "option `{option}` of enum param `{param}`")
            }
        }
    }
}

impl WgslConstant {
    fn of_u32(name: String, value: u32, declared_by: DeclaredBy) -> Self {
        Self {
            declaration: format!("const {name}: u32 = {value}u;\n"),
            name,
            declared_by,
        }
    }
}

pub(crate) fn wgsl_declaring_each_once<'c>(
    constants: impl IntoIterator<Item = &'c WgslConstant>,
) -> Result<String, PackageError> {
    let mut declared: BTreeMap<&str, &DeclaredBy> = BTreeMap::new();
    let mut wgsl = String::new();
    for constant in constants {
        if let Some(earlier) = declared.insert(&constant.name, &constant.declared_by) {
            return Err(PackageError::Invalid(format!(
                "constant `{}` is declared twice in WGSL: by {earlier} and by {}",
                constant.name, constant.declared_by
            )));
        }
        wgsl.push_str(&constant.declaration);
    }
    Ok(wgsl)
}

pub(crate) fn index_of_each_enum_option(params: &[ParamSpec]) -> Vec<WgslConstant> {
    fn walk(path: &str, kind: &ParamKind, out: &mut Vec<WgslConstant>) {
        match kind {
            ParamKind::Enum { options, .. } => {
                out.extend(options.iter().zip(0..).map(|(option, index)| {
                    let name = format!("{path}.{}", option.key);
                    WgslConstant::of_u32(
                        name.replace('.', "_").to_ascii_uppercase(),
                        index,
                        DeclaredBy::AnEnumOption {
                            param: path.to_string(),
                            option: option.key.to_string(),
                        },
                    )
                }));
            }
            ParamKind::Struct { fields } => {
                for field in fields {
                    walk(&format!("{path}.{}", field.key), &field.kind, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for param in params {
        walk(&param.key, &param.kind, &mut out);
    }
    out
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub(crate) enum SharedConstant {
    Count(u32),
    Number(f64),
    Numbers(Vec<f64>),
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(transparent)]
pub(crate) struct SharedConstants(BTreeMap<String, SharedConstant>);

impl SharedConstants {
    pub(crate) fn checked(self) -> Result<Self, PackageError> {
        for (name, value) in &self.0 {
            if !is_a_constant_name(name) {
                return Err(PackageError::Invalid(format!(
                    "constant `{name}`: a shared constant is named in SCREAMING_SNAKE_CASE"
                )));
            }
            if let SharedConstant::Numbers(numbers) = value
                && numbers.is_empty()
            {
                return Err(PackageError::Invalid(format!(
                    "constant `{name}`: a list holds at least one number"
                )));
            }
        }
        Ok(self)
    }

    pub(crate) fn not_declared_again_in_luau(&self, luau: &str) -> Result<(), PackageError> {
        match locals_declared_in(luau)
            .into_iter()
            .find(|local| self.0.contains_key(*local))
        {
            Some(name) => Err(PackageError::Invalid(format!(
                "constant `{name}` in tool.toml's `[constants]` clashes with `local {name}` in tool.luau"
            ))),
            None => Ok(()),
        }
    }

    pub(crate) fn in_wgsl(&self, declared_by: DeclaredBy) -> Vec<WgslConstant> {
        let mut out = Vec::new();
        for (name, value) in &self.0 {
            let of_u32 =
                |name: String, value| WgslConstant::of_u32(name, value, declared_by.clone());
            let with = |declaration| WgslConstant {
                name: name.clone(),
                declaration,
                declared_by: declared_by.clone(),
            };
            match value {
                SharedConstant::Count(n) => out.push(of_u32(name.clone(), *n)),
                SharedConstant::Number(x) => {
                    out.push(with(format!("const {name}: f32 = {};\n", wgsl_f32(*x))));
                }
                SharedConstant::Numbers(xs) => {
                    let items: Vec<String> = xs.iter().map(|x| wgsl_f32(*x)).collect();
                    let n = xs.len();
                    out.push(with(format!(
                        "const {name}: array<f32, {n}> = array<f32, {n}>({});\n",
                        items.join(", ")
                    )));
                    out.push(of_u32(format!("{name}_COUNT"), n as u32));
                }
            }
        }
        out
    }

    pub(crate) fn luau_declarations_on_one_line(&self) -> String {
        let declare = |(name, value): (&String, &SharedConstant)| match value {
            SharedConstant::Count(n) => format!("local {name} = {n} "),
            SharedConstant::Number(x) => format!("local {name} = {} ", luau_f32(*x)),
            SharedConstant::Numbers(xs) => {
                let items: Vec<String> = xs.iter().map(|x| luau_f32(*x)).collect();
                format!("local {name} = table.freeze({{ {} }}) ", items.join(", "))
            }
        };
        self.0.iter().map(declare).collect()
    }
}

fn is_a_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn declaration_after_local(line: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(at) = line[from..].find("local ").map(|at| from + at) {
        if !line[..at].ends_with(is_a_name_char) {
            return Some(&line[at + "local ".len()..]);
        }
        from = at + 1;
    }
    None
}

pub(crate) fn locals_declared_in(luau: &str) -> Vec<&str> {
    let mut declared = Vec::new();
    for rest in luau.lines().filter_map(declaration_after_local) {
        let rest = rest.trim_start();
        let rest = rest.strip_prefix("function ").unwrap_or(rest);
        let names = rest.split(['=', '(']).next().unwrap_or_default();
        for name in names.split(',') {
            let name = name.split(':').next().unwrap_or_default().trim();
            if !name.is_empty() && name.chars().all(is_a_name_char) {
                declared.push(name);
            }
        }
    }
    declared
}

fn is_a_constant_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn as_f32(x: f64) -> f32 {
    x as f32
}

fn wgsl_f32(x: f64) -> String {
    format!("{:?}", as_f32(x))
}

fn luau_f32(x: f64) -> String {
    format!("{:?}", as_f32(x) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(toml_text: &str) -> SharedConstants {
        toml::from_str::<SharedConstants>(toml_text)
            .unwrap()
            .checked()
            .unwrap()
    }

    #[test]
    fn a_number_reaches_wgsl_and_luau_as_the_same_f32_and_wgsl_knows_a_lists_length() {
        let c = parsed("TENTH = 0.1\nSTEPS = 3\nRATIOS = [1.0, 0.8]\n");
        assert_eq!(
            wgsl_declaring_each_once(&c.in_wgsl(DeclaredBy::TheToolsConstants)).unwrap(),
            "const RATIOS: array<f32, 2> = array<f32, 2>(1.0, 0.8);\nconst RATIOS_COUNT: u32 = 2u;\nconst STEPS: u32 = 3u;\nconst TENTH: f32 = 0.1;\n"
        );
        assert_eq!(
            c.luau_declarations_on_one_line(),
            "local RATIOS = table.freeze({ 1.0, 0.800000011920929 }) local STEPS = 3 local TENTH = 0.10000000149011612 "
        );
    }

    #[test]
    fn a_script_local_with_a_constants_name_is_refused_naming_both() {
        let c = parsed("LIMIT = 2\nSTEP = 0.5\n");
        assert!(
            c.not_declared_again_in_luau("local OTHER = 1\nlocal function f() return LIMIT end\n")
                .is_ok()
        );
        for clash in [
            "local LIMIT = 3\n",
            "local A, LIMIT = 1, 2\n",
            "local function LIMIT() end\n",
            "\tlocal STEP: number = 1\n",
        ] {
            let refused = c.not_declared_again_in_luau(clash).unwrap_err().to_string();
            let name = if clash.contains("STEP") {
                "STEP"
            } else {
                "LIMIT"
            };
            assert!(
                refused.contains(&format!("constant `{name}`"))
                    && refused.contains(&format!("`local {name}`")),
                "{clash}: {refused}"
            );
        }
    }

    #[test]
    fn a_constant_name_is_screaming_snake_case_and_a_list_is_not_empty() {
        for bad in ["lower = 1", "Mixed = 1", "_LEADING = 1", "EMPTY = []"] {
            let c = toml::from_str::<SharedConstants>(bad).unwrap();
            assert!(c.checked().is_err(), "{bad}");
        }
    }
}
