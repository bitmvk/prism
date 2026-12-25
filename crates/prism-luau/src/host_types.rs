use mlua::{Lua, Value};
use prism_core::tool::Hook;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Field {
    pub key: &'static str,
    pub luau: &'static str,
}

const fn field(key: &'static str, luau: &'static str) -> Field {
    Field { key, luau }
}

#[derive(Debug)]
pub(crate) struct Record<const N: usize> {
    pub name: &'static str,
    pub fields: [Field; N],
}

impl<const N: usize> Record<N> {
    pub(crate) const fn keys(&self) -> [&'static str; N] {
        let mut keys = [""; N];
        let mut i = 0;
        while i < N {
            keys[i] = self.fields[i].key;
            i += 1;
        }
        keys
    }

    pub(crate) fn build(&self, lua: &Lua, values: [Value; N]) -> mlua::Result<Value> {
        let t = lua.create_table_with_capacity(0, N)?;
        for (f, v) in self.fields.iter().zip(values) {
            t.raw_set(f.key, v)?;
        }
        Ok(Value::Table(t))
    }

    fn table_type(&self) -> String {
        table_type(&self.fields)
    }

    fn declaration(&self) -> String {
        format!("type {} = {}", self.name, self.table_type())
    }
}

fn table_type(fields: &[Field]) -> String {
    let fields: Vec<String> = fields
        .iter()
        .map(|f| format!("{}: {}", f.key, f.luau))
        .collect();
    format!("{{ {} }}", fields.join(", "))
}

pub(crate) const RECT: Record<2> = Record {
    name: "Rect",
    fields: [field("min", "vector"), field("max", "vector")],
};

pub(crate) const AS_SHOT: Record<2> = Record {
    name: "AsShot",
    fields: [field("kelvin", "number"), field("tint", "number")],
};

pub(crate) const CTX: Record<4> = Record {
    name: "Ctx",
    fields: [
        field("render_px_per_source_px", "number"),
        field("source_size_px", "vector"),
        field("frame_pt", "Rect"),
        field("as_shot", "AsShot?"),
    ],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CtxOnDemand {
    Lens,
    LensProfile,
    Shading,
    LensWarp,
    LightThatNeutralises,
}

impl CtxOnDemand {
    pub(crate) const ALL: [Self; 5] = [
        Self::Lens,
        Self::LensProfile,
        Self::Shading,
        Self::LensWarp,
        Self::LightThatNeutralises,
    ];

    pub(crate) const fn field(self) -> Field {
        match self {
            Self::Lens => field("lens", "Lens?"),
            Self::LensProfile => field("lens_profile", "LensProfile?"),
            Self::Shading => field("shading", "Shading?"),
            Self::LensWarp => field("lens_warp", "LensWarp?"),
            Self::LightThatNeutralises => field(
                "light_that_neutralises",
                "(developed_xyz_d65: vector) -> (number?, number?)",
            ),
        }
    }

    pub(crate) fn named(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.field().key == key)
    }
}

pub(crate) const LENS: Record<7> = Record {
    name: "Lens",
    fields: [
        field("camera_make", "string"),
        field("camera_model", "string"),
        field("lens_make", "string"),
        field("lens_model", "string"),
        field("focal_length", "number?"),
        field("f_number", "number?"),
        field("crop_factor", "number?"),
    ],
};

pub(crate) const LENS_PROFILE: Record<3> = Record {
    name: "LensProfile",
    fields: [
        field("lens", "string"),
        field("k", "vector"),
        field("imported", "boolean"),
    ],
};

pub(crate) const GAIN_GRID: Record<4> = Record {
    name: "GainGrid",
    fields: [
        field("points", "vector"),
        field("origin", "vector"),
        field("spacing", "vector"),
        field("gains", "{ number }"),
    ],
};

pub(crate) const SHADING: Record<2> = Record {
    name: "Shading",
    fields: [field("period", "vector"), field("grids", "{ GainGrid }")],
};

pub(crate) const LENS_WARP: Record<2> = Record {
    name: "LensWarp",
    fields: [field("centre", "vector"), field("ratios", "{ { number } }")],
};

pub(crate) const LENS_WARP_PARTS: Record<2> = Record {
    name: "LensWarpParts",
    fields: [
        field("distortion", "boolean?"),
        field("chromatic_aberration", "boolean?"),
    ],
};

pub(crate) const GRADIENT_STOP: Record<2> = Record {
    name: "GradientStop",
    fields: [field("pos", "number"), field("color", "vector")],
};

const HUE_ZONES_SHAPE: &str = "\"monochromatic\" | \"analogous\" | \"right_angle\" | \"complementary\" | \"half\" | \"split\" | \"double_split\"";

pub(crate) const HUE_ZONES: Record<2> = Record {
    name: "HueZones",
    fields: [field("shape", HUE_ZONES_SHAPE), field("angle", "number")],
};

pub(crate) const STROKE_POINT: Record<2> = Record {
    name: "StrokePoint",
    fields: [field("at", "vector"), field("pressure", "number")],
};

pub(crate) const STROKE: Record<5> = Record {
    name: "Stroke",
    fields: [
        field("points", "{ StrokePoint }"),
        field("radius", "number"),
        field("hardness", "number"),
        field("flow", "number"),
        field("erase", "boolean"),
    ],
};

pub(crate) const STROKE_EVENT: Record<3> = Record {
    name: "StrokeEvent",
    fields: [
        field("phase", "\"begin\" | \"move\" | \"end\""),
        field("at", "vector"),
        field("pressure", "number"),
    ],
};

pub(crate) const SHAPE_POINT: &str = "point";

pub(crate) const SHAPE: Record<3> = Record {
    name: "Shape",
    fields: [
        field("line", "vector?"),
        field("ellipse", "vector?"),
        field("rect", "Rect?"),
    ],
};

pub(crate) const HANDLE: Record<3> = Record {
    name: "Handle",
    fields: [
        field("id", "string"),
        field("at", "vector"),
        field("shape", "Shape"),
    ],
};

pub(crate) const FRAMING: Record<2> = Record {
    name: "Framing",
    fields: [
        field("width_over_height", "number?"),
        field("landscape", "boolean"),
    ],
};

pub(crate) const LENGTH: Record<2> = Record {
    name: "Length",
    fields: [field("render_px", "number?"), field("source_px", "number?")],
};

pub(crate) const ML_REQUEST: Record<5> = Record {
    name: "MlRequest",
    fields: [
        field("model", "string?"),
        field("quality", "(\"fast\" | \"balanced\" | \"best\")?"),
        field("second_pass", "boolean?"),
        field("matting", "boolean?"),
        field("matting_model", "string?"),
    ],
};

const ALIASES: [(&str, &str); 3] = [
    ("Matrix", "{ { number } }"),
    ("Writes", "{ [string]: any }"),
    ("Image", "any"),
];

fn hook_type(hook: Hook) -> &'static str {
    match hook {
        Hook::Runs => "(P, Ctx, string) -> boolean",
        Hook::Reach => "(P, Ctx, string) -> Length",
        Hook::Inverse | Hook::Forward => "(P, Ctx) -> (vector) -> vector",
        Hook::Bounds => "(P, Ctx, Rect) -> Rect",
        Hook::Handles => "(P, Ctx) -> { Handle }",
        Hook::Drag => "(P, Ctx, string, vector) -> Writes?",
        Hook::Stroke => "(P, Ctx, StrokeEvent) -> (Stroke | StrokePoint)?",
        Hook::Migrate => "{ [number]: (any) -> Writes }",
        Hook::OnChange => "(P, Ctx, string, any) -> Writes?",
        Hook::Identity => "(P) -> boolean",
        Hook::BakeSize => "(P, Ctx) -> number",
        Hook::Bake => "(Image, P, Ctx) -> { [string]: Image }",
        Hook::Probe => "(P, Ctx, Image?) -> ({ number }, { number }?)",
        Hook::ProbeNeeded => "(P, Ctx) -> boolean",
        Hook::LensWarp => "(P) -> LensWarpParts",
        Hook::Status => "(P, Ctx, { number }?) -> string?",
        Hook::Pick => "(P, Ctx, vector, boolean) -> (Writes?, string?)",
        Hook::Uncropped => "(P) -> Writes",
        Hook::Cropping | Hook::Cropped | Hook::OnCtxChange => "(P, Ctx) -> Writes?",
        Hook::Framings => "(P, Ctx) -> { [string]: Framing }",
        Hook::FillBlocked => "(P, Ctx) -> string?",
    }
}

fn hooks_declaration() -> String {
    let fields: Vec<String> = Hook::ALL
        .iter()
        .map(|&h| format!("{}: ({})?", h.name(), hook_type(h)))
        .collect();
    format!("type Hooks<P> = {{ {} }}", fields.join(", "))
}

fn ctx_declaration() -> String {
    let fields: Vec<Field> = CTX
        .fields
        .into_iter()
        .chain(CtxOnDemand::ALL.map(CtxOnDemand::field))
        .collect();
    format!("type {} = {}", CTX.name, table_type(&fields))
}

pub(crate) fn declarations() -> &'static str {
    static DECLARATIONS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DECLARATIONS.get_or_init(declared)
}

const ROUNDED_TO_F32: &str =
    "local function f32(x: number): number return vector.create(x, 0, 0).x end ";

fn declared() -> String {
    let records = [
        RECT.declaration(),
        AS_SHOT.declaration(),
        ctx_declaration(),
        LENS.declaration(),
        LENS_PROFILE.declaration(),
        GAIN_GRID.declaration(),
        SHADING.declaration(),
        LENS_WARP.declaration(),
        LENS_WARP_PARTS.declaration(),
        GRADIENT_STOP.declaration(),
        HUE_ZONES.declaration(),
        STROKE_POINT.declaration(),
        STROKE.declaration(),
        STROKE_EVENT.declaration(),
        format!(
            "type {} = \"{SHAPE_POINT}\" | {}",
            SHAPE.name,
            SHAPE.table_type()
        ),
        HANDLE.declaration(),
        LENGTH.declaration(),
        FRAMING.declaration(),
        ML_REQUEST.declaration(),
        hooks_declaration(),
    ];
    let aliases = ALIASES
        .iter()
        .map(|(name, luau)| format!("type {name} = {luau}"));
    records
        .into_iter()
        .chain(aliases)
        .map(|d| d + " ")
        .chain([ROUNDED_TO_F32.to_string()])
        .collect()
}
