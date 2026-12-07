
//! Prism's editor app, shared by the Android shell (`crates/prism-android`, which brings the
//! platform's media as a [`Shell`]) and desktop shells, which build their own layout from
//! the [`editor`] API. `prism-phone` (`src/bin`) runs the phone layout on a desktop.
//!
//! The app starts on the Library of imported photos ([`library_ui`]): Add imports photos from the phone's albums, and tapping one opens it in the
//! editor, where its edits are saved to the library as they are made. In the editor: stack the
//! built-in tools (camera raw, JPEG, PNG, TIFF) and export a JPEG.
//!
//! The phone layout ([`Layout::Phone`]): back to the Library (top left), undo, redo and export (top right), the photo,
//! then a bar of the pinned tools and All at its end ([`tool_row`]) and, only while a tool, the RAW
//! settings, the tools browser or the stack is open, that panel (as tall as its content up to
//! about a third of the screen; slider rows
//! pack tighter to fit, and what still doesn't fit scrolls). Tapping a tool icon opens it for editing; a tool
//! that is not in the stack yet is added on its first real change, so opening and closing a
//! panel leaves the stack untouched. Tapping the active icon again closes it; the round stack
//! button floating over the photo's bottom-right corner while no panel is open lists the stack
//! for reordering (adjustments also drag into and out of masks, [`stack_move`]), toggling and
//! deleting. With a panel open, a tap on the photo or the stage around it closes the panel, as
//! does swiping the panel's header down; with none open, a single tap on the photo hides
//! everything but the photo, and a tap anywhere on it shows them again. Dragging on it adjusts
//! the open tool's sliders ([`photo_adjust`]). Mask mode ([`masks`]) swaps the header for its own and floats the masks
//! over the photo: with a mask selected, the tool row and panels edit its adjustments (another
//! list of tools, [`Place`]); with one of its layers selected, that layer's panel shows over
//! the same row. Undo
//! and redo span both ([`history`]), and an eyedropper button stands by every control that
//! takes a color or tone from the photo ([`eyedropper`]). Controls are generated from each tool's parameter schema, so
//! tools added later as packages get controls without app changes. Rendering runs on worker
//! threads (`rune::Latest`) through the Prism core on its own wgpu device; the preview shows
//! exactly the sRGB pixels the export encodes.

use prism_core::color::{BitDepth, OutputTarget};
use prism_core::edit::{
    EditRecord, InstanceId, MaskStack, RawBlock, SourceId, SourceRef, StackEntry,
};
use prism_core::engine::{Issue, RenderRequest};
use prism_core::geom::{Pt, Rect};
use prism_core::io::{EditStore, IoError, MemorySource, SourcePixels};
use prism_core::params::{
    Curve, ParamKind, ParamPath, ParamSpec, ParamValue, Params, PathSeg, Unit, WheelVal,
};
use prism_core::tool::{
    Category, Ctx, Icon, InputKind, MapFn, ToolDef, ToolId, ToolKind, ToolOutput,
};
use prism_core::{Blend, DeviceLimits, Engine, GpuContext, Instance, Registry};
use prism_tools::GUIDE_MAX;
use rune::tok::{self, TextStyle, type_};
use rune::{
    Anim, AppSpec, Color, Curve as MotionCurve, Cx, Drag, Easing, El, FileDialogOptions,
    FileHandle, GesturePhase, GrowthSpec, HasPopup, ImageFilter, Key, KeyEvent, Latest, Live,
    MagnifyEvent, Phase, Pixels, ScrollSpec, Shadow, Shape, TextEdit, Transition, Tx,
    Waker, WheelEvent, col, el, row, text,
};
use rune_kit::{Kit, Loader};
use std::any::Any;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tool_row::{tool_bar, tool_label};

fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker.clone());
    s.startup.set_waker(waker.clone());
    s.opened.set_waker(waker.clone());
    s.rendered.set_waker(waker.clone());
    s.proxy_upgrade.set_waker(waker.clone());
    s.tile_worker.set_waker(waker.clone());
    s.settle.set_waker(waker.clone());
    s.slow_render.set_waker(waker.clone());
    s.original_rendered.set_waker(waker.clone());
    s.curve_hist_req.set_waker(waker.clone());
    s.masks.set_waker(waker.clone());
    s.ai.set_waker(waker.clone());
    s.ai_bench.set_waker(waker.clone());
    eyedropper::set_waker(s, waker.clone());
    s.exported.set_waker(waker.clone());
    s.lib.set_waker(waker);
    // In the app the engine waits for Rune's device ([`State::gpu_arrived`]); tests draw no
    // frames and build it on their own device now.
    if s.engine.is_none()
        && let Some(gpu) = own_gpu()
    {
        s.start_engine(gpu);
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    s.lib.scale.set(cx.env().scale.max(0.5));
    match s.lib.screen {
        library_ui::Screen::Library => return library_ui::library_view(s, cx.safe_area()),
        library_ui::Screen::Picker => return library_ui::picker_view(s, cx.safe_area()),
        library_ui::Screen::Settings => return library_ui::settings_view(s, cx.safe_area()),
        library_ui::Screen::Editor => {}
    }
    let t = tok::theme(true);
    let k = Kit::neutral(true);
    // Physical pixels per point: baked widgets (the wheel disc) and zoomed ROI renders need it.
    let scale = cx.env().scale.max(0.5);
    // Rune exposes the window's size only through layout, so this is the last frame's: a
    // rotation caps the panel by the old height for one frame.
    if let Some([_, h]) = rune::memo::layout_size("app") {
        s.window_h.set(h);
    }
    let [top, right, bottom, left] = cx.safe_area();
    s.safe_bottom.set(bottom);
    let lay = stage_layout(s, scale);
    let mask_mode = s.masks.open();
    let chrome = !s.chrome_hidden;
    let mut photo = photo_stage(s, &k, &lay, |showing_original| match mask_mode {
        _ if !chrome => None,
        true => masks::canvas(s, &lay, showing_original),
        false => tool_canvas(s, &lay, showing_original),
    });
    // The mask bar floats over the photo: a tap on its background must not reach the photo.
    if chrome && let Some(bar) = masks::top_bar(s) {
        photo = photo.child(takes_presses(bar));
    }
    if let Some(button) = stack_button(s) {
        photo = photo.child(button);
    }
    let open = chrome && panel_view(s) != PanelView::Hidden;
    let content = open.then(|| panel(s, &k, panel_width(), scale));
    let mut body = col()
        .key("app")
        .on_window_focus(pending_guides::on_window_focus)
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pl(left)
        .fill(t.bg);
    // The controls above and below the photo sit in slots as high as they are now, as they
    // move ([`State::chrome_now`]): the top bar slides out of the top one, and the bottom
    // row out of the bottom one, under the panel.
    let [above, below] = s.chrome_now();
    let header = chrome.then(|| {
        if mask_mode {
            masks::header(s)
        } else if s.rec.is_none() && s.open_in_flight {
            // Coming in with a photo opening from the Library.
            library_ui::chrome_in(header(s), -12.0)
        } else {
            header(s)
        }
        .frame_motion(Anim::INSTANT)
    });
    body = body.child(
        col()
            .key("chrome-top")
            .w_full()
            .h(above)
            .justify_end()
            .clip_soft(0.0)
            .frame_motion(Anim::INSTANT)
            .children(header),
    );
    // Mask mode has no bottom row while there is no mask. No row leaves the bottom inset empty.
    let row = match (&s.engine, &s.rec) {
        _ if !chrome || !bottom_row_shown(s) => None,
        // A selected mask's row leads with its Layers cell.
        (Some(eng), Some(rec)) if mask_mode => {
            Some(masks::bottom_bar(s, tool_bar(s, eng, rec, bottom), bottom))
        }
        (Some(eng), Some(rec)) => Some(tool_bar(s, eng, rec, bottom)),
        // Opening: the row's place ([`chrome_target`] counts it), coming in with the header,
        // so the stage the photo flies onto ([`library_ui::stage_photo`]) keeps its size once
        // the tools fill it (the same element, so they show in place).
        _ if s.open_in_flight => Some(library_ui::chrome_in(
            bottom_row("tool-row", row().w_full().h(TOOL_ROW_H), bottom),
            12.0,
        )),
        _ => None,
    };
    let under_panel = chrome_target(s)[1] - desired_panel_height(s);
    let row = row.unwrap_or_else(|| el().key("safe-bottom").h(bottom));
    body = body.child(photo).child(
        col()
            .key("chrome-bottom")
            .w_full()
            .h(below)
            .clip_soft(0.0)
            .frame_motion(Anim::INSTANT)
            .child(panel_shell(s, content, (below - under_panel).max(0.0)))
            .child(row.frame_motion(Anim::INSTANT)),
    );
    // Dialogs with a text field stay clear of the system bars and the on-screen keyboard.
    let keyboard = cx.keyboard_inset();
    let keyboard = if keyboard.is_finite() {
        keyboard.max(0.0)
    } else {
        0.0
    };
    let avoid = [top, bottom.max(keyboard)];
    // A tool cell lifted in the tools browser's edit mode floats over everything.
    if chrome && let Some(eng) = &s.engine {
        body = body.children(tool_row::drag_ghost(s, eng));
    }
    let layers = [
        masks::menu(s),
        masks::picker_dialog(s),
        ai_masks::dialog(s),
        ai_masks::choice_dialog(s),
        instance_menu(s),
        value_entry::dialog(s, avoid),
        rename::dialog(s, avoid),
        export_ui::panel(s, avoid),
        masks::first_layer_dialog(s),
        pending_guides::dialog(s),
        ai_masks::run_dialog(s),
    ];
    for layer in layers.into_iter().flatten() {
        body = body.children(layer);
    }
    body
}

/// Android's Back (and Escape). In the editor: closes the export panel, else shows hidden
/// controls, else answers the first-layer warning with Cancel, else closes the mask type
/// dialog (and the AI mask dialogs, cancelling a running model), else puts an armed eyedropper away, else puts Add guide away, else returns from the
/// Guided panel to Geometry, else from a mask layer or the mask's feather panel to its Layers
/// panel, else leaves Mask mode (with its Layers panel open too); then (and on the other
/// screens) closes the open panel or goes back toward the Library ([`library_ui::on_back`]).
/// Text-entry dialogs take the key themselves.
fn on_key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    if ev.key != Key::Escape {
        return false;
    }
    if s.lib.screen == library_ui::Screen::Editor
        && (export_ui::close(s)
            || std::mem::take(&mut s.chrome_hidden)
            || masks::cancel_first_layer_dialog(s)
            || pending_guides::cancel_dialog(s)
            || masks::close_picker(s)
            || ai_masks::close_dialog(s)
            || ai_masks::cancel_choice(s)
            || ai_masks::cancel_run(s)
            || eyedropper::disarm(s)
            || std::mem::take(&mut s.guide_armed)
            || back_from_guided(s)
            || masks::back_to_mask(s)
            || masks::leave(s))
    {
        s.pending_chrome_toggle = None;
        s.photo_last_tap = None;
        return true;
    }
    library_ui::on_back(s)
}

/// The editor app for shell `S` ([`Shell`]: the Android app, `prism-phone`, a desktop app),
/// ready to `run`. Its compositor draws the photo from the engine's GPU textures
/// ([`gpu_image`]); `--scene photo` opens `$PRISM_SNAP_FILE` ([`scene_photo`]).
pub fn app<S: Shell>() -> rune::App<State> {
    rune::App::new(app_spec::<S>()).compositor(PhotoCompositor::default())
}

/// [`app`]'s definition without the compositor: tests run it headless, where no frame is
/// drawn, and override its fields.
pub(crate) fn app_spec<S: Shell>() -> AppSpec<State> {
    AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        scenes: &[("photo", scene_photo)],
        ..AppSpec::new("Prism", (390.0, 844.0), State::new::<S>, view)
    }
}

pub mod editor;

// The editor's areas. Their items are glob-imported here, so `crate::` paths (and `use super::*`
// in every module) reach them as before the split; `pub` items stay public.
mod chrome;
mod gpu_image;
mod guided;
mod open;
mod params;
mod raw_panel;
mod render;
mod scenes;
mod stack;
mod stack_panel;
mod stage;
mod state;
mod tool_panel;
use gpu_image::PhotoCompositor;
pub use scenes::*;
use gpu_image::GpuImage;
pub use state::*;
use chrome::*;
use guided::*;
use open::*;
use params::*;
use raw_panel::*;
use render::*;
use stack::*;
use stack_panel::*;
use stage::*;
use tool_panel::*;

mod ai_bench;
mod ai_masks;
mod spinner;
mod app_data;
mod bento;
mod crop_frame;
mod exif;
mod eyedropper;
mod history;
mod jobs;
mod library;
mod library_batch;
mod library_ui;
mod masks;
mod media;
mod export;
mod export_ui;
mod nd_export;
mod pending_guides;
mod photo_adjust;
mod rename;
mod settings;
mod stack_move;
mod tiles;
mod tool_row;
mod value_entry;
mod white_balance;
mod widgets;

#[cfg(test)]
mod editor_ui_tests;
#[cfg(test)]
mod library_tests;
#[cfg(test)]
mod tests;
