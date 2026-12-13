use crate::edit::{InstanceId, SourceId};
use crate::export::ExportError;
use crate::gpu::GpuError;
use crate::io::IoError;
use crate::tool::ToolId;
use crate::wgsl::ShaderError;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Io(#[from] IoError),
    #[error(transparent)]
    Record(#[from] crate::edit::RecordError),
    #[error(transparent)]
    Gpu(#[from] GpuError),
    #[error("shader: {0}")]
    Shader(#[from] ShaderError),
    #[error(transparent)]
    Export(#[from] ExportError),
    #[error("edit record is invalid:\n{}", .0.iter().map(|i| format!("  {i}")).collect::<Vec<_>>().join("\n"))]
    Invalid(Vec<Issue>),
    #[error("unknown source `{}`; open it first", .0.0)]
    UnknownSource(SourceId),
    #[error("unknown tool `{0}`")]
    UnknownTool(ToolId),
    #[error("unknown instance {0:?}")]
    UnknownInstance(InstanceId),
    #[error(transparent)]
    Param(#[from] crate::params::ParamError),
    #[error("no demosaic tool supports the {}×{} CFA", .0.width, .0.height)]
    NoDemosaicFor(CfaSize),
    #[error("the source is not a raw mosaic")]
    NotRawSource,
    #[error("`{0}` has no bake callback")]
    NoBake(ToolId),
    #[error("{0}")]
    TooLargeToTile(TooLargeToTile),
    #[error("render: the requested region is empty")]
    EmptyRegion,
    #[error("`{tool}` {failure}")]
    Tool { tool: ToolId, failure: ToolFailure },
    #[error("`{tool}` {failure}")]
    InstanceFailed {
        at: InstanceId,
        tool: ToolId,
        failure: ToolFailure,
    },
    #[error("{label} {failure}")]
    DemosaicFailed {
        at: InstanceId,
        tool: ToolId,
        label: String,
        failure: ToolFailure,
    },
    #[error("render abandoned: no longer wanted")]
    Abandoned,
    #[error("not exported, a tool failed: {0}")]
    ToolsFailedInExport(FailedTools),
}

impl ToolFailure {
    pub fn explained_by_its_inputs(&self) -> bool {
        match self {
            ToolFailure::Hook(f) => f.fault.explained_by_its_inputs(),
            _ => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FailedTools(pub Vec<(ToolId, ToolFailure)>);

impl std::fmt::Display for FailedTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let each: Vec<String> = self
            .0
            .iter()
            .map(|(tool, failure)| format!("`{tool}` {failure}"))
            .collect();
        f.write_str(&each.join("; "))
    }
}

pub type Result<T> = std::result::Result<T, EngineError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CfaSize {
    pub width: u32,
    pub height: u32,
}

impl CfaSize {
    pub fn of(cfa: &crate::io::Cfa) -> Self {
        Self {
            width: cfa.width,
            height: cfa.height,
        }
    }
}

impl std::fmt::Display for CfaSize {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}×{}", self.width, self.height)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileBound {
    TextureSize,
    SourceRead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("cannot {} within {limit_px} px: even {tile_px} px tiles need {need_px} px {}", self.doing(), self.needing())]
pub struct TooLargeToTile {
    pub bound: TileBound,
    pub limit_px: i32,
    pub tile_px: i32,
    pub need_px: i32,
}

impl TooLargeToTile {
    fn doing(&self) -> &'static str {
        match self.bound {
            TileBound::TextureSize => "tile",
            TileBound::SourceRead => "develop the preview",
        }
    }

    fn needing(&self) -> &'static str {
        match self.bound {
            TileBound::TextureSize => "textures (tool halos)",
            TileBound::SourceRead => "source",
        }
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum ToolFailure {
    #[error("frame probe returned {got} values; the limit is {limit}")]
    ProbeTooLarge { got: usize, limit: usize },
    #[error("bake failed: {0}")]
    Bake(String),
    #[error(
        "pass `{pass}` reads `{texture}`, which no pass left available (its writer was skipped)"
    )]
    PassInputSkipped { pass: String, texture: String },
    #[error(
        "pass `{pass}` falls back to `{texture}`, which no pass left available (its writer was skipped)"
    )]
    FallbackSkipped { pass: String, texture: String },
    #[error("did not produce its `out` texture")]
    NoOutput,
    #[error(transparent)]
    Hook(#[from] crate::tool::HookFailure),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Issue {
    Error {
        at: Option<InstanceId>,
        problem: Problem,
    },
    Advisory {
        at: InstanceId,
        advice: Advice,
    },
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Issue::Error { problem, .. } => problem.fmt(f),
            Issue::Advisory { advice, .. } => advice.fmt(f),
        }
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum Problem {
    #[error("unknown tool `{0}`")]
    UnknownTool(ToolId),
    #[error("saved with newer `{tool}` v{saved}")]
    SavedByNewerTool { tool: ToolId, saved: u32 },
    #[error("`{0}` can't read this edit's settings")]
    Unmigrated(ToolId),
    #[error("unknown param `{0}`")]
    UnknownParam(String),
    #[error("param `{0}` has the wrong type")]
    WrongParamType(String),
    #[error("`{tool}` does not support the {cfa} CFA of this source")]
    CfaUnsupported { tool: ToolId, cfa: CfaSize },
    #[error("`{0}` is not a demosaic tool")]
    NotDemosaic(ToolId),
    #[error("`{0}` is not a Mosaic tool; it can't be in the raw block")]
    NotRawTool(ToolId),
    #[error("`{0}` is not a mask source")]
    NotMaskSource(ToolId),
    #[error("`{0}` is not a mask modifier")]
    NotMaskModifier(ToolId),
    #[error("`{0}` needs mosaic input; put it in the raw block")]
    NeedsMosaic(ToolId),
    #[error("`{0}` is a mask tool; use it inside a mask")]
    MaskToolInStack(ToolId),
    #[error("`{0}` is a mask modifier; use it inside a mask")]
    MaskModifierInStack(ToolId),
    #[error("`{0}` changes the frame; not allowed inside a mask")]
    ChangesFrameInMask(ToolId),
    #[error("blob `{blob}` is malformed ({width}×{height}×{channels}, {values} values)")]
    MalformedBlob {
        blob: String,
        width: u32,
        height: u32,
        channels: u8,
        values: usize,
    },
    #[error("raw block present iff the source is a raw mosaic")]
    RawBlockMismatch,
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum Advice {
    #[error("`{tool}` usually goes before `{other}`")]
    UsuallyBefore { tool: ToolId, other: ToolId },
    #[error("`{tool}` usually goes after `{other}`")]
    UsuallyAfter { tool: ToolId, other: ToolId },
    #[error("`{tool}` {failure}")]
    Failed { tool: ToolId, failure: ToolFailure },
}

#[derive(Default)]
pub(crate) struct ToolFailures(
    crate::lock::Leaf<std::collections::HashMap<(SourceId, InstanceId), Advice>>,
);

impl ToolFailures {
    pub(crate) fn remember(&self, at: (SourceId, InstanceId), tool: ToolId, failure: ToolFailure) {
        self.0.lock().insert(at, Advice::Failed { tool, failure });
    }

    pub(crate) fn forget(&self, at: &(SourceId, InstanceId)) {
        self.0.lock().remove(at);
    }

    pub(crate) fn at(&self, at: &(SourceId, InstanceId)) -> Option<ToolFailure> {
        match self.0.lock().get(at)? {
            Advice::Failed { failure, .. } => Some(failure.clone()),
            Advice::UsuallyBefore { .. } | Advice::UsuallyAfter { .. } => None,
        }
    }

    pub(crate) fn forget_source(&self, source: &str) {
        self.0.lock().retain(|(s, _), _| s.0 != source);
    }

    pub(crate) fn of(&self, source: &SourceId, present: impl Fn(InstanceId) -> bool) -> Vec<Issue> {
        let failures = self.0.lock();
        failures
            .iter()
            .filter(|((s, at), _)| s == source && present(*at))
            .map(|((_, at), advice)| Issue::Advisory {
                at: *at,
                advice: advice.clone(),
            })
            .collect()
    }
}
