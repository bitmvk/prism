//! App preferences: how the app behaves, kept across launches in the app's private storage
//! ([`crate::app_data`]) and never part of a photo's edit. A plain struct with defaults, each
//! field stored under its own key: a field missing or unreadable (an older or newer app) takes
//! its default without touching the others. A new field needs its key in [`Settings::load`]
//! and [`Settings::store`].

use crate::{State, ToastKind};
use rune::prefs::{Prefs, PrefsError};
use serde::{Deserialize, Serialize};

/// Stored keys, one per field.
pub(crate) const PHOTO_DRAG: &str = "settings.photo_drag";
const PINNED_TOOLS: &str = "settings.pinned_tools";

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Settings {
    /// What a one-finger drag on the photo does while a tool with sliders is open.
    pub(crate) photo_drag: PhotoDrag,
    /// The tool row's pinned cells, in order: tool ids, or the Masks cell's id. `None` until
    /// the user changes them: the row then shows [`crate::tool_row::DEFAULT_PINS`].
    pub(crate) pinned_tools: Option<Vec<String>>,
}

impl Settings {
    /// The stored settings; defaults for each field missing or unreadable.
    pub(crate) fn load(p: &Prefs) -> Self {
        Self {
            photo_drag: p.get(PHOTO_DRAG).unwrap_or_default(),
            pinned_tools: p.get(PINNED_TOOLS),
        }
    }

    /// Stores every field.
    pub(crate) fn store(&self, p: &mut Prefs) -> Result<(), PrefsError> {
        p.set(PHOTO_DRAG, &self.photo_drag)?;
        match &self.pinned_tools {
            Some(pins) => p.set(PINNED_TOOLS, pins),
            None => p.remove(PINNED_TOOLS),
        }
    }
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
