#[macro_use]
extern crate prism_core;
use prism_core::edit::{
    EditRecord, InstanceId, MaskStack, Node, RawBlock, Role, SourceId, SourceRef,
    StackEntry, index_of_entry, walk_entries, Place, RecordEdit,
};
use prism_core::Issue;
use prism_core::engine::RenderRequest;
use prism_core::geom::{Pt, Rect};
use prism_core::io::{EditStore, IoError, MemorySource, SourcePixels};
use prism_core::params::{
    Curve, ParamKind, ParamPath, ParamSpec, ParamValue, Params, PathSeg, ParamUnit, WheelVal,
};
use prism_core::tool::{
    Category, Ctx, HookOutcome, Icon, InputKind, Hook, LineGuides, ToolDef, ToolId, ToolKind, ToolOutput,
};
use prism_core::{Engine, GpuContext, Instance, Registry};
#[cfg(test)]
use prism_core::DeviceLimits;
use prism_core::util::ContentHash;
use prism_core::ParamError;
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
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tool_row::{tool_bar, tool_label};
use document::{Change, Document, Progress};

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
    s.bakes.set_waker(waker.clone());
    s.ai_bench.set_waker(waker.clone());
    s.sources.set_waker(waker.clone());
    eyedropper::set_waker(s, waker.clone());
    s.exported.set_waker(waker.clone());
    s.lib.set_waker(waker);
    if !cfg!(test) {
        tool_sources::check_due(s);
    }
    if s.engine.is_none()
        && let Some(gpu) = own_gpu()
    {
        s.start_engine(gpu);
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    s.lib.scale.set(cx.env().scale.max(0.5));
    match s.lib.screen {
        library_ui::Screen::Library if !s.phone() => {
            return library_ui::desk::view(s, cx.safe_area());
        }
        library_ui::Screen::Library => return library_ui::library_view(s, cx.safe_area()),
        library_ui::Screen::Picker => return library_ui::picker_view(s, cx.safe_area()),
        library_ui::Screen::Settings => return settings_ui::view(s, cx.safe_area()),
        library_ui::Screen::Editor if !s.phone() => return desktop::view(s, cx),
        library_ui::Screen::Editor => {}
    }
    let t = tok::theme(true);
    let k = Kit::neutral(true);
    let scale = cx.env().scale.max(0.5);
    if let Some([_, h]) = rune::memo::layout_size("app") {
        s.last_layout_window_h.set(h);
    }
    let [top, right, bottom, left] = cx.safe_area();
    s.safe_bottom_pt.set(bottom);
    let lay = stage_layout(s, scale);
    let mask_mode = s.masks.open();
    let chrome = !s.chrome_hidden;
    let photo = photo_stage(s, &k, &lay, |showing_original| match mask_mode {
        _ if !chrome => None,
        true => masks::canvas(s, &lay, showing_original),
        false => tool_canvas(s, &lay, showing_original),
    });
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
    let [above, below] = s.chrome_now();
    let header = chrome.then(|| {
        if mask_mode {
            masks::header(s)
        } else if s.doc.rec().is_none() && s.open_in_flight {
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
    let row = match (&s.engine, s.doc.rec()) {
        _ if !chrome => None,
        (Some(eng), Some(rec)) if mask_mode => {
            let tools = tool_row_shown(s).then(|| tool_bar(s, eng, rec, 0.0));
            Some(masks::bottom_bar(s, tools, bottom))
        }
        (Some(eng), Some(rec)) => Some(tool_bar(s, eng, rec, bottom)),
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
    let keyboard = cx.keyboard_inset();
    let keyboard = if keyboard.is_finite() {
        keyboard.max(0.0)
    } else {
        0.0
    };
    let avoid = [top, bottom.max(keyboard)];
    if chrome && let Some(eng) = &s.engine {
        body = body.children(tool_row::drag_ghost(s, eng));
    }
    let layers = [
        masks::menu(s),
        masks::picker_dialog(s),
        ai_masks::popup(s),
        instance_menu(s),
        value_entry::dialog(s, avoid),
        rename::dialog(s, avoid),
        export_ui::panel(s, avoid),
        masks::first_layer_dialog(s),
        pending_guides::dialog(s),
        ai_masks::run_dialog(s),
        tool_sources_ui::missing_dialog(s),
    ];
    for layer in layers.into_iter().flatten() {
        body = body.children(layer);
    }
    body
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let desk_editor = !s.phone() && s.lib.screen == library_ui::Screen::Editor;
    if desk_editor && desktop::on_key(s, ev, tx) {
        return true;
    }
    if !s.phone()
        && s.lib.screen == library_ui::Screen::Library
        && library_ui::desk::on_key(s, ev, tx)
    {
        return true;
    }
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
            || ai_masks::cancel_run(s)
            || eyedropper::disarm(s)
            || std::mem::take(&mut s.guide_armed)
            || back_from_guided(s)
            || masks::back(s)
            || (desk_editor && desktop::close_on_escape(s)))
    {
        s.pending_chrome_toggle = None;
        s.photo_last_tap = None;
        return true;
    }
    library_ui::on_back(s)
}

pub fn app<S: Shell>() -> rune::App<State> {
    rune::App::new(app_spec::<S>())
        .compositor(PhotoCompositor::default())
        .on_popup_menu(desktop::on_popup_menu)
}

pub(crate) fn app_spec<S: Shell>() -> AppSpec<State> {
    AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        scenes: &[("photo", scene_photo), ("library", scene_library)],
        ..AppSpec::new("Prism", S::LAYOUT.window_size(), State::new::<S>, view)
    }
}

pub mod editor;

mod chrome;
mod desktop;
mod gpu_image;
mod gpu_loss;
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
mod bakes;
mod spinner;
mod app_data;
mod bento;
mod crop_frame;
mod exif;
mod jpeg;
mod eyedropper;
mod autosave;
mod document;
mod follow_context;
mod history;
mod hook_failures;
mod jobs;
mod library;
mod library_batch;
mod library_ui;
mod masks;
mod media;
mod export;
mod export_ui;
mod pending_guides;
mod photo_adjust;
mod rename;
mod settings;
mod settings_ui;
mod stack_move;
mod tiles;
mod tool_row;
mod tool_sources;
mod tool_sources_ui;
mod value_entry;
mod white_balance;
mod widgets;

#[cfg(test)]
mod editor_ui_tests;
#[cfg(test)]
mod library_tests;
#[cfg(test)]
mod app_tests;
