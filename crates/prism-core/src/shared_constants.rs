use crate::package::PackageError;
use serde::Deserialize;
use std::collections::BTreeMap;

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
                return Err(PackageError::Invalid(format!("constant `{name}`: a list holds at least one number")));
            }
        }
        Ok(self)
    }

    pub(crate) fn wgsl_declarations(&self) -> String {
        let declare = |(name, value): (&String, &SharedConstant)| match value {
            SharedConstant::Count(n) => format!("const {name}: u32 = {n}u;\n"),
            SharedConstant::Number(x) => format!("const {name}: f32 = {};\n", wgsl_f32(*x)),
            SharedConstant::Numbers(xs) => {
                let items: Vec<String> = xs.iter().map(|x| wgsl_f32(*x)).collect();
                format!(
                    "const {name}: array<f32, {n}> = array<f32, {n}>({});\nconst {name}_COUNT: u32 = {n}u;\n",
                    items.join(", "),
                    n = xs.len()
                )
            }
        };
        self.0.iter().map(declare).collect()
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

fn is_a_constant_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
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
        toml::from_str::<SharedConstants>(toml_text).unwrap().checked().unwrap()
    }

    #[test]
    fn a_number_reaches_wgsl_and_luau_as_the_same_f32_and_wgsl_knows_a_lists_length() {
        let c = parsed("TENTH = 0.1\nSTEPS = 3\nRATIOS = [1.0, 0.8]\n");
        assert_eq!(
            c.wgsl_declarations(),
            "const RATIOS: array<f32, 2> = array<f32, 2>(1.0, 0.8);\nconst RATIOS_COUNT: u32 = 2u;\nconst STEPS: u32 = 3u;\nconst TENTH: f32 = 0.1;\n"
        );
        assert_eq!(
            c.luau_declarations_on_one_line(),
            "local RATIOS = table.freeze({ 1.0, 0.800000011920929 }) local STEPS = 3 local TENTH = 0.10000000149011612 "
        );
    }

    #[test]
    fn a_constant_name_is_screaming_snake_case_and_a_list_is_not_empty() {
        for bad in ["lower = 1", "Mixed = 1", "_LEADING = 1", "EMPTY = []"] {
            let c = toml::from_str::<SharedConstants>(bad).unwrap();
            assert!(c.checked().is_err(), "{bad}");
        }
    }
}
