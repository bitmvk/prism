//! App preferences: how the app behaves, kept across launches in the app's private storage
//! ([`crate::app_data`]) and never part of a photo's edit. A plain struct with defaults: a
//! field missing from the stored file (an older app, or a file that can't be read) takes its
//! default.

use crate::{State, ToastKind};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    /// What a one-finger drag on the photo does while a tool with sliders is open.
    pub(crate) photo_drag: PhotoDrag,
    /// The tool row's pinned cells, in order: tool ids, or the Masks cell's id. `None` until
    /// the user changes them: the row then shows [`crate::tool_row::DEFAULT_PINS`].
    pub(crate) pinned_tools: Option<Vec<String>>,
}

/// What a one-finger drag on the photo does while a tool with sliders is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PhotoDrag {
    /// Always adjusts (vertical picks a slider, horizontal changes it); two fingers pan.
    #[default]
    Adjust,
    /// Adjusts only at fit; once zoomed in, one finger pans.
    AdjustWhenNotZoomed,
}

/// Stores `s.settings`. A failure is shown; the settings still apply until the app closes.
pub(crate) fn save(s: &mut State) {
    if let Err(e) = s.app_data.save_settings(&s.settings) {
        s.show_toast(format!("Couldn't save settings: {e}"), ToastKind::Error);
    }
}
