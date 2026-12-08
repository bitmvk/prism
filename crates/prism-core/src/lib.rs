//! Prism core engine: color, parameters, tool registry, edit records and the GPU executor.
//! The core has no tools of its own; every tool is an extension (`ToolDef`).

pub mod color;
mod dng;
pub mod edit;
pub mod engine;
mod exec;
pub mod export;
pub mod geom;
pub mod gpu;
pub mod icc;
mod internal;
pub mod io;
mod makernote;
pub mod package;
pub mod params;
pub mod raw;
pub mod registry;
pub mod tool;
pub mod util;
mod vendor_warp;
mod warp;
pub mod wgsl;

pub use color::{BitDepth, ColorSpace, OutputTarget, Primaries, TransferFn, WorkingSpace};
pub use edit::{
    Blend, Combine, EditRecord, Instance, InstanceId, Mask, MaskLayer, MaskStack, StackEntry,
};
#[cfg(feature = "test-util")]
pub use engine::DebugStats;
pub use export::{
    ExportDepth, ExportImage, ExportPixels, ExportSize, ExportSpace, SharpenAmount, SharpenMedium,
    Sharpening,
};
pub use engine::{
    Engine, ExportFormat, Issue, OutputMap, ProbePoint, RenderRequest, RenderStats, Skip,
    Skipped,
    RenderedPixels,
};
pub use geom::{Pt, Rect, Size};
pub use gpu::{GpuContext, GpuSuspect};
pub use params::{ParamError, ParamKind, ParamPath, ParamSpec, ParamValue, Params, PathSeg};
pub use registry::{DeviceLimits, Extension, RegisterError, Registry};
pub use tool::{ToolDef, ToolId};
