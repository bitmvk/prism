#[macro_use]
extern crate prism_core;
use document::{Change, Progress};
#[cfg(test)]
use prism_core::DeviceLimits;
use prism_core::Issue;
use prism_core::ParamError;
use prism_core::edit::{
    EditRecord, InstanceId, MaskStack, Node, Place, RawBlock, RecordEdit, Role, SourceId,
    SourceRef, StackEntry, index_of_entry, walk_entries,
};
use prism_core::engine::RenderRequest;
use prism_core::geom::{Pt, Rect};
use prism_core::io::{EditStore, IoError, SourcePixels};
use prism_core::params::{
    Curve, ParamKind, ParamPath, ParamSpec, ParamUnit, ParamValue, Params, PathSeg, WheelVal,
};
use prism_core::tool::{
    Category, Ctx, Hook, HookOutcome, InputKind, LineGuides, ToolDef, ToolId, ToolKind, ToolOutput,
};
use prism_core::{Engine, GpuContext, Instance, Registry};
use rune::tok::{self, TextStyle, type_};
use rune::{
    Anim, AppSpec, Color, Curve as MotionCurve, Cx, Drag, Easing, El, FileDialogOptions,
    FileHandle, GesturePhase, GrowthSpec, HasPopup, ImageFilter, Key, KeyEvent, Live, MagnifyEvent,
    Phase, Pixels, ScrollSpec, Shadow, Shape, Transition, Tx, Waker, WheelEvent, col, el, row,
    text,
};
use rune_kit::{Kit, Loader};
use std::any::Any;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tool_row::{tool_bar, tool_label};

fn setup(s: &mut State, waker: Waker) {
    if let Some(warnings) = s.lib.media.memory_warnings() {
        warnings.wake_with(waker.clone());
    }
    s.wake.attach(waker);
    if !cfg!(test) {
        tool_sources::check_due(s);
    }
    if s.engine.get().is_none()
        && let Some(gpu) = own_gpu()
    {
        s.start_engine(gpu);
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    cx.no_focus_rescue();
    library_ui::a_view_build_begins(s);
    s.variations.a_view_build_begins();
    test_seam::note(test_seam::Seen::ViewBuilt);
    let safe_area = cx.safe_area();
    let avoid = layers::avoiding_the_keyboard(cx);
    let root = screen(s, cx)
        .children(settings_ui::overlay(s, avoid))
        .children(photo_loader::overlay(s, avoid))
        .children(toast_host(s, safe_area[0]));
    frame_metrics::measures(root, Part::Window, Some(safe_area))
}

fn screen(s: &State, cx: &mut Cx<State>) -> El {
    let scale = cx.env().scale.max(0.5);
    match s.lib.screen() {
        library_ui::Screen::Library if !s.phone() => {
            let avoid = layers::avoiding_the_keyboard(cx);
            return library_ui::desk::screen::view(s, cx.safe_area(), scale, avoid);
        }
        library_ui::Screen::Library => {
            let avoid = layers::avoiding_the_keyboard(cx);
            return library_ui::screen::library_view(s, cx.safe_area(), scale, avoid);
        }
        library_ui::Screen::Picker => return library_ui::picker::picker_view(s, cx.safe_area()),
        library_ui::Screen::Settings => {
            let avoid = layers::avoiding_the_keyboard(cx);
            return settings_ui::view(s, cx.safe_area(), avoid);
        }
        library_ui::Screen::Editor if !s.phone() => return desktop::view(s, cx),
        library_ui::Screen::Editor => {}
    }
    let t = tok::theme(true);
    let k = Kit::neutral(true);
    let safe_area = cx.safe_area();
    let [top, right, bottom, left] = safe_area;
    let lay = stage_layout(s);
    let mask_mode = s.masks.open();
    let chrome = !s.session.stage.chrome_hidden;
    let photo = photo_stage(s, &k, &lay, |showing_original| match mask_mode {
        _ if !chrome => None,
        true => masks::canvas(s, &lay, showing_original),
        false => tool_canvas(s, &lay, showing_original),
    });
    let open = chrome && panel_view(s) != PanelView::Hidden;
    let content = open.then(|| panel(s, &k, panel_width(), scale));
    let mut body = col()
        .key("app")
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pl(left)
        .fill(t.bg);
    let crate::geometry::StageChrome { above, below } = s.chrome_now(bottom);
    let header = chrome.then(|| {
        if mask_mode {
            masks::header(s)
        } else if s.session.doc.rec().is_none() && s.open_in_flight() {
            library_ui::chrome_in(header(s), -12.0)
        } else {
            header(s)
        }
        .frame_motion(Anim::INSTANT)
    });
    let chrome_top = col()
        .key("chrome-top")
        .w_full()
        .h(above)
        .justify_end()
        .clip_soft(0.0)
        .frame_motion(Anim::INSTANT)
        .children(header);
    body = body.child(frame_metrics::measures(
        chrome_top,
        Part::ChromeTop,
        Some(safe_area),
    ));
    let row = match (s.engine.get(), s.session.doc.rec()) {
        _ if !chrome => None,
        (Some(eng), Some(rec)) if mask_mode => {
            let tools = tool_row_shown(s).then(|| tool_bar(s, eng, rec, 0.0));
            Some(masks::bottom_bar(s, tools, bottom))
        }
        (Some(eng), Some(rec)) => Some(tool_bar(s, eng, rec, bottom)),
        _ if s.open_in_flight() => Some(library_ui::chrome_in(
            bottom_row(
                crate::tool_row::keys::TOOL_ROW,
                row().w_full().h(TOOL_ROW_H),
                bottom,
            ),
            12.0,
        )),
        _ => None,
    };
    let under_panel = chrome_target(s, bottom).below - desired_panel_height(s);
    let row = row.unwrap_or_else(|| el().key("safe-bottom").h(bottom));
    let chrome_bottom = col()
        .key("chrome-bottom")
        .w_full()
        .h(below)
        .clip_soft(0.0)
        .frame_motion(Anim::INSTANT)
        .child(panel_shell(s, content, (below - under_panel).max(0.0)))
        .child(row.frame_motion(Anim::INSTANT));
    body = body.child(photo).child(frame_metrics::measures(
        chrome_bottom,
        Part::ChromeBottom,
        Some(safe_area),
    ));
    let avoid = layers::avoiding_the_keyboard(cx);
    if chrome && let Some(eng) = s.engine.get() {
        body = body.children(tool_row::drag_ghost(s, eng));
    }
    body.children(layers::editor_layers(s, avoid))
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if photo_loader::is_blocking(s) {
        return true;
    }
    if !s.phone() && settings_ui::is_the_shortcut(ev) {
        settings_ui::toggle(s);
        return true;
    }
    if settings_ui::floats_over_the_screen(s) {
        return false;
    }
    let desk_editor = !s.phone() && s.lib.screen() == library_ui::Screen::Editor;
    if desk_editor && desktop::on_key(s, ev, tx) {
        return true;
    }
    if !s.phone()
        && s.lib.screen() == library_ui::Screen::Library
        && library_ui::desk::on_key(s, ev, tx)
    {
        return true;
    }
    if ev.key != Key::Escape {
        return false;
    }
    if s.lib.screen() == library_ui::Screen::Editor && layers::escape_in_the_editor(s, tx) {
        s.session.taps.forget();
        return true;
    }
    library_ui::on_back(s)
}

const LONGEST_WAIT_FOR_A_CAPTURE_TO_SETTLE: std::time::Duration =
    std::time::Duration::from_secs(30);

pub fn app<S: Shell>() -> rune::App<State> {
    in_a_window_that_holds_hdr(app_hooks(app_spec::<S>())).compositor(PhotoCompositor::default())
}

fn in_a_window_that_holds_hdr(app: rune::App<State>) -> rune::App<State> {
    if !dynamic_range::THE_WINDOW_HOLDS_HDR {
        return app;
    }
    app.wide_color(true)
        .wide_color_blend(rune::WideColorBlend::Srgb)
        .on_edr_headroom(|s, headroom, _| dynamic_range::follow_the_screen(s, headroom))
}

pub(crate) fn app_hooks(spec: AppSpec<State>) -> rune::App<State> {
    lifecycle::follow_the_app_lifecycle(rune::App::new(spec))
        .color_scheme(rune::ColorScheme::Dark)
        .on_popup_menu(desktop::on_popup_menu)
        .settle_ready(LONGEST_WAIT_FOR_A_CAPTURE_TO_SETTLE, |s| {
            !s.anything_in_flight()
        })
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
mod color_pick;
mod icons;
mod lifecycle;
use icons::{IconId, Icons, UiIcon};
mod clock_debounce;
mod frame_metrics;
use frame_metrics::Part;
mod curve_histograms;
mod desktop;
mod device_memory;
pub(crate) mod diag;
mod drag_detail;
mod dropdown;
mod dynamic_range;
mod edge_scroll;
mod engine_host;
mod fit_size;
mod geometry;
mod gpu_image;
mod gpu_loss;
mod guided;
mod layers;
mod open;
mod option_dropdown;
mod params;
mod preview;
mod raw_panel;
mod readback;
mod render;
mod scenes;
mod session;
mod stack;
mod stack_panel;
mod stage;
mod state;
mod tool_panel;
use app_poll::*;
use chrome::*;
use engine_host::*;
use gpu_image::GpuImage;
use gpu_image::PhotoCompositor;
use guided::*;
use needs::Needs;
use open::*;
use params::*;
use raw_panel::*;
use render::*;
pub use scenes::*;
use stack::*;
use stack_panel::*;
use stage::*;
pub use state::*;
use tool_panel::*;

mod ai_bench;
mod ai_masks;
mod app_data;
mod app_poll;
mod bakes;
mod bento;
mod blob_files;
mod button;
mod spinner;
use button::{Button, ButtonFeel, ButtonStyle, DialogTone, IntoButton};
mod autosave;
mod crop_frame;
mod exif;
mod eyedropper;
use session::document;
mod export;
mod export_ui;
mod follow_context;
mod framing;
mod haptics;
mod history;
mod hook_failures;
mod jobs;
mod kept;
mod kept_file;
mod library;
mod library_batch;
mod library_ui;
mod luts;
mod luts_ui;
mod masks;
mod media;
mod needs;
mod pending_guides;
mod photo_adjust;
mod photo_gesture;
mod photo_loader;
mod photo_taps;
mod pipeline_warm_up;
mod presets;
mod presets_ui;
mod ramp_bakes;
mod release;
mod rename;
mod save_menu;
mod settings;
mod settings_ui;
mod settings_writer;
mod shelf;
mod shelf_ui;
mod snapshots;
mod snapshots_ui;
mod stack_move;
mod strip;
mod test_seam;
mod tiles;
mod tool_row;
mod tool_sources;
mod tool_sources_ui;
mod turns;
mod value_entry;
mod value_format;
mod variations;
mod white_balance;
mod widgets;

#[cfg(test)]
mod app_tests;
#[cfg(test)]
mod editor_ui_tests;
#[cfg(test)]
mod library_tests;
