use super::{StoredPreset, empty_record};
use crate::shelf::BuiltIn;
use prism_core::edit::{EditRecord, Place, PresetId, StackEntry};
use prism_core::geom::Pt;
use prism_core::params::{Curve, OptionKey, ParamPath, ParamValue, WheelVal};
use prism_core::{Engine, ToolId};

const HARMONY: &str = "Harmony";
const BASICS: &str = "Basics";
const ID_PREFIX: &str = "built-in-";

#[derive(Clone, Copy)]
pub(super) struct ToolName {
    pub(super) id: &'static str,
    pub(super) name: &'static str,
}

const TONE: ToolName = ToolName {
    id: "bitmvk.tone",
    name: "Tone",
};
const PRESENCE: ToolName = ToolName {
    id: "bitmvk.presence",
    name: "Presence",
};
const GRADING: ToolName = ToolName {
    id: "bitmvk.color_grading",
    name: "Color Grading",
};
const CURVE: ToolName = ToolName {
    id: "bitmvk.tone_curve",
    name: "Tone Curve",
};
const MONOCHROME: ToolName = ToolName {
    id: "bitmvk.monochrome",
    name: "Monochrome",
};
const GRAIN: ToolName = ToolName {
    id: "bitmvk.grain",
    name: "Grain",
};

#[derive(Clone, Copy)]
pub(super) enum Setting {
    Number(f32),
    Option(&'static str),
    Tint { hue: f32, sat: f32 },
    Curve(&'static [(f32, f32)]),
}

impl Setting {
    pub(super) fn value(self) -> ParamValue {
        match self {
            Self::Number(x) => ParamValue::Float(x),
            Self::Option(key) => ParamValue::Enum(OptionKey::new(key)),
            Self::Tint { hue, sat } => ParamValue::Wheel(WheelVal { hue, sat, lum: 0.0 }),
            Self::Curve(points) => ParamValue::Curve(Curve {
                points: points.iter().map(|&(x, y)| Pt::new(x, y)).collect(),
            }),
        }
    }
}

pub(super) type Settings = &'static [(&'static str, Setting)];

pub(super) struct Recipe {
    pub(super) key: &'static str,
    name: &'static str,
    category: &'static str,
    pub(super) tools: &'static [(ToolName, Settings)],
}

const fn tint(hue: f32, sat: f32) -> Setting {
    Setting::Tint { hue, sat }
}

use Setting::{Number, Option as Choice};

pub(super) const RECIPES: &[Recipe] = &[
    Recipe {
        key: "teal_and_orange",
        name: "Teal and orange",
        category: HARMONY,
        tools: &[
            (TONE, &[("tone.contrast", Number(10.0))]),
            (
                GRADING,
                &[
                    ("harmony", Choice("complementary")),
                    ("highlights", tint(42.0, 0.32)),
                    ("midtones", tint(42.0, 0.15)),
                    ("shadows", tint(222.0, 0.45)),
                ],
            ),
        ],
    },
    Recipe {
        key: "golden_analogous",
        name: "Golden analogous",
        category: HARMONY,
        tools: &[
            (PRESENCE, &[("presence.vibrance", Number(10.0))]),
            (
                GRADING,
                &[
                    ("harmony", Choice("analogous")),
                    ("highlights", tint(50.0, 0.4)),
                    ("midtones", tint(20.0, 0.2)),
                    ("shadows", tint(350.0, 0.2)),
                ],
            ),
        ],
    },
    Recipe {
        key: "blue_mono",
        name: "Blue mono",
        category: HARMONY,
        tools: &[
            (TONE, &[("tone.contrast", Number(10.0))]),
            (PRESENCE, &[("presence.saturation", Number(-60.0))]),
            (
                GRADING,
                &[
                    ("harmony", Choice("monochromatic")),
                    ("highlights", tint(215.0, 0.2)),
                    ("midtones", tint(215.0, 0.35)),
                    ("shadows", tint(215.0, 0.45)),
                ],
            ),
        ],
    },
    Recipe {
        key: "sunset_split",
        name: "Sunset split",
        category: HARMONY,
        tools: &[(
            GRADING,
            &[
                ("harmony", Choice("split_complementary")),
                ("highlights", tint(38.0, 0.42)),
                ("midtones", tint(188.0, 0.08)),
                ("shadows", tint(248.0, 0.4)),
            ],
        )],
    },
    Recipe {
        key: "triadic_pop",
        name: "Triadic pop",
        category: HARMONY,
        tools: &[
            (TONE, &[("tone.contrast", Number(12.0))]),
            (PRESENCE, &[("presence.vibrance", Number(30.0))]),
            (
                GRADING,
                &[
                    ("harmony", Choice("triadic")),
                    ("highlights", tint(48.0, 0.3)),
                    ("midtones", tint(168.0, 0.12)),
                    ("shadows", tint(288.0, 0.3)),
                ],
            ),
        ],
    },
    Recipe {
        key: "soft_contrast",
        name: "Soft contrast",
        category: BASICS,
        tools: &[(
            TONE,
            &[
                ("tone.contrast", Number(18.0)),
                ("tone.highlights", Number(-25.0)),
                ("tone.shadows", Number(20.0)),
            ],
        )],
    },
    Recipe {
        key: "punchy",
        name: "Punchy",
        category: BASICS,
        tools: &[
            (
                TONE,
                &[
                    ("tone.contrast", Number(25.0)),
                    ("tone.highlights", Number(-15.0)),
                    ("tone.blacks", Number(-12.0)),
                ],
            ),
            (
                PRESENCE,
                &[
                    ("presence.clarity", Number(18.0)),
                    ("presence.vibrance", Number(30.0)),
                ],
            ),
        ],
    },
    Recipe {
        key: "matte_fade",
        name: "Matte fade",
        category: BASICS,
        tools: &[
            (PRESENCE, &[("presence.saturation", Number(-18.0))]),
            (
                CURVE,
                &[(
                    "master",
                    Setting::Curve(&[(0.0, 0.11), (0.25, 0.26), (0.7, 0.71), (1.0, 0.94)]),
                )],
            ),
        ],
    },
    Recipe {
        key: "clean_black_and_white",
        name: "Clean black and white",
        category: BASICS,
        tools: &[
            (
                TONE,
                &[
                    ("tone.contrast", Number(12.0)),
                    ("tone.highlights", Number(-20.0)),
                ],
            ),
            (MONOCHROME, &[("blue", Number(-15.0))]),
        ],
    },
    Recipe {
        key: "grainy_black_and_white",
        name: "Grainy black and white",
        category: BASICS,
        tools: &[
            (
                TONE,
                &[
                    ("tone.contrast", Number(30.0)),
                    ("tone.highlights", Number(-20.0)),
                    ("tone.blacks", Number(-10.0)),
                ],
            ),
            (
                MONOCHROME,
                &[("red", Number(12.0)), ("blue", Number(-25.0))],
            ),
            (GRAIN, &[("amount", Number(45.0)), ("size", Number(2.0))]),
        ],
    },
];

impl Recipe {
    pub(super) fn id(&self) -> PresetId {
        PresetId(format!("{ID_PREFIX}{}", self.key))
    }

    pub(super) fn record(&self, eng: &Engine) -> Result<EditRecord, String> {
        let mut made = empty_record();
        made.edit(eng.registry(), |made| {
            for (tool, settings) in self.tools {
                let tool_id = ToolId::new(tool.id);
                let def = (eng.registry().tool(&tool_id))
                    .ok_or_else(|| format!("{} is not installed", tool.name))?;
                let mut inst = made.instance(def);
                for (path, setting) in *settings {
                    let path = ParamPath::parse(path).map_err(|e| e.to_string())?;
                    inst.write_param(def, &path, setting.value())
                        .map_err(|e| e.to_string())?;
                }
                made.push(Place::Stack, StackEntry::Tool(inst));
            }
            Ok(())
        })
        .map(|()| made)
    }
}

pub(super) fn recipe_of(preset: &PresetId) -> Option<&'static Recipe> {
    RECIPES.iter().find(|r| r.id() == *preset)
}

pub(super) fn on_the_shelf() -> Vec<BuiltIn<StoredPreset>> {
    let recipes = RECIPES.iter().map(|recipe| BuiltIn {
        key: recipe.key,
        name: recipe.name,
        category: recipe.category,
        content: StoredPreset {
            id: recipe.id(),
            tools: (recipe.tools.iter())
                .map(|(tool, _)| tool.name.to_string())
                .collect(),
        },
    });
    recipes.collect()
}
