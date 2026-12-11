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
