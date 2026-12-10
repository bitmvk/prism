macro_rules! option_enum {
    ($vis:vis enum $name:ident default $default:ident { $($variant:ident = $key:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        $vis enum $name {
            $($variant),+
        }

        impl Default for $name {
            fn default() -> Self {
                Self::$default
            }
        }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant),+];

            pub fn key(self) -> &'static str {
                match self {
                    $(Self::$variant => $key),+
                }
            }

            pub fn from_key(key: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|option| option.key() == key)
            }

            pub fn chosen_at(params: &prism_core::Params, path: &prism_core::ParamPath) -> Self {
                $crate::option_enum::chosen_at(params, path, Self::from_key)
            }
        }
    };
}

pub(crate) fn chosen_at<T: Default>(
    params: &prism_core::Params,
    path: &prism_core::ParamPath,
    from_key: impl Fn(&str) -> Option<T>,
) -> T {
    match params.at_as::<prism_core::params::OptionKey>(path) {
        None => T::default(),
        Some(chosen) => from_key(chosen.as_str()).unwrap_or_else(|| {
            panic!("{path} holds `{chosen}`, which the schema check lets through only as one of its options")
        }),
    }
}

#[cfg(test)]
pub(crate) fn assert_matches_manifest<T: Copy + Default>(
    kind: &prism_core::params::ParamKind,
    all: &[T],
    key: impl Fn(T) -> &'static str,
    what: &str,
) {
    let keys: Vec<&str> = all.iter().map(|&option| key(option)).collect();
    let prism_core::params::ParamKind::Enum { options, default: manifest_default, .. } = kind else {
        panic!("{what} is an enum in the manifest");
    };
    let manifest_keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
    assert_eq!(manifest_keys, keys, "{what} option keys");
    assert_eq!(manifest_default.as_str(), key(T::default()), "{what} default");
}
