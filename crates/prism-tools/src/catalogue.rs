use crate::installed::Files;
use prism_core::package::PackageError;
use prism_core::tool::ToolDef;

pub struct Package {
    pub dir: &'static str,
    pub files: &'static [(&'static str, &'static [u8])],
}

include!(concat!(env!("OUT_DIR"), "/catalogue.rs"));

impl Package {
    pub fn file(&self, name: &str) -> Option<&'static [u8]> {
        self.files.iter().find(|(n, _)| *n == name).map(|(_, bytes)| *bytes)
    }

    pub fn def(&self) -> Result<ToolDef, PackageError> {
        ToolDef::from_files(&|name| self.file(name).map(<[u8]>::to_vec))
    }

    pub fn files(&self) -> Files {
        (self.files.iter()).map(|(name, bytes)| (name.to_string(), bytes.to_vec())).collect()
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
