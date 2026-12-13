use crate::installed::Files;
use prism_core::package::PackageError;
use prism_core::tool::ToolDef;

pub struct Package {
    pub dir: &'static str,
    pub id: &'static str,
    pub files: &'static [(&'static str, &'static [u8])],
}

include!(concat!(env!("OUT_DIR"), "/catalogue.rs"));

impl Package {
    pub fn file(&self, name: &str) -> Option<&'static [u8]> {
        self.files
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, bytes)| *bytes)
    }

    pub fn def(&self) -> Result<ToolDef, PackageError> {
        ToolDef::from_files(&|name| self.file(name).map(<[u8]>::to_vec))
    }

    pub fn files(&self) -> Files {
        (self.files.iter())
            .map(|(name, bytes)| (name.to_string(), bytes.to_vec()))
            .collect()
    }
}

pub struct Packed {
    pub def: ToolDef,
    pub zip: Vec<u8>,
    pub sha256: String,
}

impl Package {
    pub fn packed(&self) -> Result<Packed, PackageError> {
        let def = self.def()?;
        let (zip, sha256) = crate::installed::pack(&self.files());
        Ok(Packed { def, zip, sha256 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core::package::PACKAGE_FORMAT;

    #[test]
    fn every_built_in_manifest_states_the_current_package_format() {
        for package in PACKAGES {
            let manifest = std::str::from_utf8(
                package
                    .file("tool.toml")
                    .expect("a built-in has a tool.toml"),
            )
            .unwrap();
            let stated = manifest
                .parse::<toml::Table>()
                .unwrap()
                .get("package")
                .and_then(toml::Value::as_integer);
            assert_eq!(
                stated,
                Some(PACKAGE_FORMAT.into()),
                "tools/{}/tool.toml: PACKAGE_FORMAT is {PACKAGE_FORMAT}; bump `package` in every built-in tool.toml to it",
                package.dir
            );
        }
    }

    #[test]
    fn every_built_in_package_id_is_the_id_its_definition_loads_with() {
        for package in PACKAGES {
            assert_eq!(
                package.def().unwrap().tool.id.0,
                package.id,
                "tools/{}",
                package.dir
            );
        }
    }
}
