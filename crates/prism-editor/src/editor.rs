use crate::State;
use prism_core::tool::ToolId;

#[cfg(test)]
mod for_tests;
#[cfg(test)]
pub use for_tests::*;

pub mod platform {
    pub use crate::export::{ExportLocation, i420, unique_name};
    pub use crate::media::host as host_media;
    pub use crate::media::{
        Access, Exists, Media, MediaItem, MediaKind, MemoryWarnings, PLATFORM_FIELD_END,
        PLATFORM_RECORD_END, Thumb, media_store_id, parse_media_store, sort_newest_first,
    };
    pub use prism_core::ExportImage;
}

const THE_BUILT_IN_CROPPING_TOOL: &str = "bitmvk.geometry";

pub fn cropping_tool_id(s: &State) -> Option<ToolId> {
    let registry = s.engine.get()?.registry();
    let crops = |t: &&prism_core::tool::ToolDef| t.crop_controls().is_some();
    let built_in = registry
        .tool(&ToolId::new(THE_BUILT_IN_CROPPING_TOOL))
        .filter(crops);
    built_in
        .or_else(|| registry.tools().find(crops))
        .map(|t| t.id.clone())
}

pub(crate) fn the_cropping_tool_is_open(s: &State) -> bool {
    crate::stage::the_open_crop_tool(s)
        .is_some_and(|(_, def)| Some(&def.id) == cropping_tool_id(s).as_ref())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    pub red: [u32; 256],
    pub green: [u32; 256],
    pub blue: [u32; 256],
    pub luma: [u32; 256],
}

fn nearest_byte(v: f32) -> u8 {
    (v + 0.5) as u8
}

pub(crate) fn histogram_of(w: u32, h: u32, rgba: &[u8]) -> Histogram {
    let mut hist = Histogram {
        red: [0; 256],
        green: [0; 256],
        blue: [0; 256],
        luma: [0; 256],
    };
    let pixels = rgba.as_chunks::<4>().0;
    let shown = pixels.len().min(w as usize * h as usize);
    for &[r, g, b, _] in &pixels[..shown] {
        hist.red[usize::from(r)] += 1;
        hist.green[usize::from(g)] += 1;
        hist.blue[usize::from(b)] += 1;
        let y = crate::export::bt709_luma(f32::from(r), f32::from(g), f32::from(b));
        hist.luma[usize::from(nearest_byte(y))] += 1;
    }
    hist
}
