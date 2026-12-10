macro_rules! option_enum {
    ($vis:vis enum $name:ident default $default:ident { $($variant:ident = $key:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        $vis enum $name {
            $($variant),+
        }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant),+];

            pub const MANIFEST_DEFAULT: Self = Self::$default;

            pub fn key(self) -> &'static str {
                match self {
                    $(Self::$variant => $key),+
                }
            }

            pub fn from_key(key: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|option| option.key() == key)
            }

            pub fn chosen_at(params: &prism_core::Params, path: &prism_core::ParamPath) -> Option<Self> {
                let chosen = params.at_as::<prism_core::params::OptionKey>(path)?;
                Self::from_key(chosen.as_str())
            }
        }
    };
}

#[cfg(test)]
pub(crate) fn assert_matches_manifest<T: Copy>(
    kind: &prism_core::params::ParamKind,
    all: &[T],
    key: impl Fn(T) -> &'static str,
    manifest_default: T,
    what: &str,
) {
    let keys: Vec<&str> = all.iter().map(|&option| key(option)).collect();
    let prism_core::params::ParamKind::Enum { options, default, .. } = kind else {
        panic!("{what} is an enum in the manifest");
    };
    let manifest_keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
    assert_eq!(manifest_keys, keys, "{what} option keys");
    assert_eq!(default.as_str(), key(manifest_default), "{what} default");
}
