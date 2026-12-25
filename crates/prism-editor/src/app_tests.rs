use super::*;
use crate::geometry::ImageSize;
use crate::tool_row::{DEFAULT_PINS, MASKS_CELL, PRESETS_CELL, tool_order};
use prism_core::Params;
use prism_core::edit::SourceRef;
use prism_core::geom::{Mat3, Pt, Rect};
use prism_core::params::ParamSpec;
use prism_core::params::{Curve, RangeVal, WheelVal};
use prism_core::util::hash_bytes;
use rune::{Env, Runtime};
use std::sync::atomic::Ordering;

pub(super) fn gpu_image(w: u32, h: u32, rgba: &[u8]) -> GpuImage {
    GpuImage::upload(crate::gpu_image::an_engine_for_test_images(), w, h, rgba)
}

pub(super) fn drawn_photos(rt: &Runtime<State>) -> Vec<([f32; 4], [f32; 4])> {
    let frame = crate::gpu_image::FrameFacts::of(&rt.state);
    rt.effect_slots()
        .filter_map(|slot| {
            let image = crate::gpu_image::shown_image(&rt.state, &frame, slot.mark)?;
            let rect = image.place_in_device_px(slot.rect, slot.data[1] > 0.5);
            Some((rect, slot.instance.clip))
        })
        .collect()
}

pub(crate) struct PhoneTest;
pub(crate) struct DesktopTest;

impl Shell for PhoneTest {
    const LAYOUT: Layout = Layout::Phone;
    fn media() -> Arc<dyn media::Media> {
        media::host()
    }
}

impl Shell for DesktopTest {
    const LAYOUT: Layout = Layout::Desktop;
    fn media() -> Arc<dyn media::Media> {
        media::host()
    }
}

pub(crate) fn phone_app() -> AppSpec<State> {
    AppSpec {
        setup: Some(setup_woken_for_the_harness),
        ..app_spec::<PhoneTest>()
    }
}

pub(crate) fn desktop_app() -> AppSpec<State> {
    AppSpec {
        setup: Some(setup_woken_for_the_harness),
        ..app_spec::<DesktopTest>()
    }
}

#[derive(Default)]
struct AppWakes {
    rung: std::sync::Mutex<u64>,
    rang: std::sync::Condvar,
}

impl AppWakes {
    fn ring(&self) {
        *self.rung.lock().unwrap() += 1;
        self.rang.notify_all();
    }

    fn rung(&self) -> u64 {
        *self.rung.lock().unwrap()
    }

    fn wait_past(&self, rung: u64, at_most: std::time::Duration) -> bool {
        let count = self.rung.lock().unwrap();
        let (count, _) = self
            .rang
            .wait_timeout_while(count, at_most, |count| *count == rung)
            .unwrap();
        *count != rung
    }
}

thread_local! {
    static THIS_THREADS_APP_WAKES: Arc<AppWakes> = Arc::default();
}

fn this_threads_app_wakes() -> Arc<AppWakes> {
    THIS_THREADS_APP_WAKES.with(Arc::clone)
}

fn setup_woken_for_the_harness(s: &mut State, waker: rune::Waker) {
    let wakes = this_threads_app_wakes();
    setup(
        s,
        Arc::new(move || {
            waker();
            wakes.ring();
        }),
    );
}

const SETTLE_GIVES_UP_AFTER_FRAMES: usize = 3000;
const SETTLE_GIVES_UP_AFTER: std::time::Duration = std::time::Duration::from_secs(30);
const A_FRAME_WAITS_FOR_A_JOB_AT_MOST: std::time::Duration = std::time::Duration::from_millis(10);

pub(crate) fn settle_until(
    rt: &mut Runtime<State>,
    what: &str,
    done: impl Fn(&Runtime<State>) -> bool,
) {
    let mut stepper = Stepper::new(1.0 / 60.0);
    loop {
        stepper.step(rt);
        if done(rt) {
            return;
        }
        assert!(
            !stepper.gave_up(),
            "timed out waiting for {what}; toast: {:?}",
            rt.state.toasts.shown()
        );
    }
}

fn settle_frames(
    rt: &mut Runtime<State>,
    what: &str,
    dt: f64,
    done: impl Fn(&State) -> bool,
    mut check: impl FnMut(&Runtime<State>, usize),
) {
    let mut stepper = Stepper::new(dt);
    for step in 0.. {
        stepper.step(rt);
        check(rt, step);
        if done(&rt.state) {
            return;
        }
        assert!(
            !stepper.gave_up(),
            "timed out waiting for {what}; toast: {:?}",
            rt.state.toasts.shown()
        );
    }
}

struct Stepper {
    wakes: Arc<AppWakes>,
    dt: f64,
    next: NextFrame,
    rung_before_the_last_frame: u64,
    steps: usize,
    started: std::time::Instant,
}

enum NextFrame {
    AdvancesTheClock,
    DeliversWhatLanded,
}

impl Stepper {
    fn new(dt: f64) -> Self {
        Self {
            wakes: this_threads_app_wakes(),
            dt,
            next: NextFrame::AdvancesTheClock,
            rung_before_the_last_frame: 0,
            steps: 0,
            started: std::time::Instant::now(),
        }
    }

    fn step(&mut self, rt: &mut Runtime<State>) {
        if self.steps > 0 {
            self.next = wait_for_a_job_unless_the_clock_is_due(
                rt,
                &self.wakes,
                self.rung_before_the_last_frame,
                self.dt,
            );
        }
        self.rung_before_the_last_frame = self.wakes.rung();
        rt.frame(match self.next {
            NextFrame::AdvancesTheClock => self.dt,
            NextFrame::DeliversWhatLanded => 0.0,
        });
        self.steps += 1;
    }

    fn gave_up(&self) -> bool {
        self.steps >= SETTLE_GIVES_UP_AFTER_FRAMES
            || self.started.elapsed() >= SETTLE_GIVES_UP_AFTER
    }
}

fn wait_for_a_job_unless_the_clock_is_due(
    rt: &Runtime<State>,
    wakes: &AppWakes,
    rung: u64,
    dt: f64,
) -> NextFrame {
    if rt.next_wake().is_some_and(|wake| wake.as_secs_f64() <= dt) {
        return NextFrame::AdvancesTheClock;
    }
    match wakes.wait_past(rung, A_FRAME_WAITS_FOR_A_JOB_AT_MOST) {
        true => NextFrame::DeliversWhatLanded,
        false => NextFrame::AdvancesTheClock,
    }
}

pub(super) fn frame_and_let_jobs_land(rt: &mut Runtime<State>, dt: f64) {
    let wakes = this_threads_app_wakes();
    let rung = wakes.rung();
    rt.frame(dt);
    wait_for_a_job_unless_the_clock_is_due(rt, &wakes, rung, dt);
}

pub(super) fn png_of(img: &image::RgbImage) -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

fn photo_png() -> Vec<u8> {
    let img = image::RgbImage::from_fn(320, 200, |x, y| {
        let w = ((x as f32 * 0.3).sin() * 0.5 + 0.5) * 60.0;
        image::Rgb([
            (x * 255 / 319) as u8,
            (y * 255 / 199) as u8,
            (100.0 + w) as u8,
        ])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

pub(super) fn photo_png2() -> Vec<u8> {
    png_of(&image::RgbImage::from_fn(240, 160, |x, y| {
        image::Rgb([(x * 255 / 239) as u8, (y * 255 / 159) as u8, 60])
    }))
}

fn runtime() -> Runtime<State> {
    runtime_at((390.0, 844.0))
}

fn runtime_at(size: (f32, f32)) -> Runtime<State> {
    let mut rt = crate::app_hooks(phone_app()).headless_runtime(size, Env::new(true, 3.0));
    rt.state.lib.show(library_ui::Screen::Editor);
    rt
}

pub(super) fn toast_text(s: &State) -> &str {
    s.toasts.latest().map_or("", |t| t.message.as_str())
}

pub(super) fn settle_still(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    settle_frames(rt, what, 0.0, done, |_, _| {});
}

pub(super) fn settle(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    settle_frames(rt, what, 1.0 / 60.0, done, |_, _| {});
}

fn open_landed(rt: &mut Runtime<State>, source: prism_core::Source, rec: EditRecord, name: &str) {
    rt.update(|s, _| {
        s.land_an_open(Opened {
            source,
            rec,
            name: name.into(),
            session_id: s.session.id(),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        })
    });
    settle(rt, "the opened photo", |s| s.has_preview && idle(s));
}

pub(super) fn idle(s: &State) -> bool {
    !s.anything_in_flight()
}

pub(super) fn settle_idle_and(rt: &mut Runtime<State>, what: &str, also: impl Fn(&State) -> bool) {
    settle(rt, what, |s| idle(s) && also(s));
}

pub(super) fn idle_but(held: InFlight) -> impl Fn(&State) -> bool {
    move |s| s.in_flight().all(|owner| owner == held)
}

pub(super) fn current_visible_tiles(s: &State, ns: tiles::TileNamespace) -> Vec<tiles::TileRef> {
    if !s.zoom().is_zoomed() || s.session.shown.base_frame_px.is_empty() {
        return Vec::new();
    }
    let pyramid = tiles::Pyramid::new(s.session.shown.base_frame_px);
    let aspect = s.preview_aspect();
    let uv = s.zoom().visible_uv(aspect);
    let level = pyramid.target_level(s.zoom().displayed_width_px(aspect));
    let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
    let mut out = Vec::new();
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            out.push(tiles::TileRef {
                namespace: ns,
                crop: s.session.shown.fit.crop_view(),
                frame_px: s.session.shown.base_frame_px,
                level,
                tx,
                ty,
            });
        }
    }
    out
}

fn element_if_shown(rt: &Runtime<State>, key: &str) -> Option<rune::ElementInfo> {
    (rt.elements().into_iter()).find(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

pub(super) fn element(rt: &Runtime<State>, key: &str) -> rune::ElementInfo {
    element_if_shown(rt, key).unwrap_or_else(|| panic!("no element `{key}`"))
}

pub(super) fn has(rt: &Runtime<State>, key: &str) -> bool {
    element_if_shown(rt, key).is_some()
}

pub(super) fn element_rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    element(rt, key).rect
}

pub(super) fn text_of(rt: &Runtime<State>, key: &str) -> String {
    (element(rt, key).text).unwrap_or_else(|| panic!("no text `{key}`"))
}

pub(super) fn undo_steps(rt: &Runtime<State>) -> usize {
    rt.state
        .session
        .doc
        .history()
        .len(crate::history::Dir::Undo)
}

pub(super) fn escape(rt: &mut Runtime<State>) {
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    rt.frame(1.0 / 60.0);
}

pub(super) fn long_press(rt: &mut Runtime<State>, key: &str) {
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.touch(1, rune::TouchPhase::Started, x, y, 0.0);
    for i in 1..=45 {
        rt.touch(1, rune::TouchPhase::Moved, x, y, i as f64 / 60.0);
        rt.frame(1.0 / 60.0);
    }
    rt.touch(1, rune::TouchPhase::Ended, x, y, 0.8);
    rt.frame(1.0 / 60.0);
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum LinesUp {
    Start,
    End,
    EitherEdge,
}

pub(super) fn hangs_below(rt: &Runtime<State>, menu: &str, anchor: &str, lines_up: LinesUp) {
    let m = element_rect(rt, menu);
    let a = element_rect(rt, anchor);
    assert!(
        m[1] >= a[1] + a[3] && m[1] <= a[1] + a[3] + 2.0 * crate::dropdown::GAP,
        "{menu} {m:?} hangs just below {anchor} {a:?}"
    );
    let starts = (m[0] - a[0]).abs() < 1.0;
    let ends = (m[0] + m[2] - (a[0] + a[2])).abs() < 1.0;
    let lined_up = match lines_up {
        LinesUp::Start => starts,
        LinesUp::End => ends,
        LinesUp::EitherEdge => starts || ends,
    };
    assert!(lined_up, "{menu} {m:?} lines up with {anchor} {a:?}");
}

pub(super) fn assert_clear_of(
    rt: &Runtime<State>,
    keys: &[&str],
    last_layout_window_h: f32,
    inset: f32,
) {
    for key in keys {
        let r = element_rect(rt, key);
        assert!(
            r[1] + r[3] <= last_layout_window_h - inset + 0.5,
            "{key} is above the keyboard: {r:?}"
        );
        assert!(r[1] >= -0.5, "{key} is on screen: {r:?}");
    }
}

pub(super) fn stage_settled(s: &State) -> bool {
    let t = &s.session.stage.target;
    let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.5);
    s.session.stage.anim.is_none_or(|a| a.held)
        && (t.stage().is_none()
            || near(
                &t.chrome.to_array(),
                &chrome_target(s, s.safe_bottom_pt()).to_array(),
            ))
}

pub(super) fn past_stage_motion(rt: &mut Runtime<State>) {
    for _ in 0..300 {
        if rt.state.session.stage.anim.is_some_and(|a| a.held) || stage_settled(&rt.state) {
            return;
        }
        rt.frame(1.0 / 60.0);
    }
    panic!(
        "the stage never settled: {:?}",
        rt.state.session.stage.target
    );
}

pub(super) fn tap(rt: &mut Runtime<State>, key: &str) {
    rt.frame(0.0);
    past_stage_motion(rt);
    uncover_tool_row(rt, key);
    reveal_in_layers(rt, key);
    scroll_into_every_scroller_around(rt, key);
    come_to_rest(rt, key);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

pub(super) fn come_to_rest(rt: &mut Runtime<State>, key: &str) {
    let mut last = rt.find(key);
    for _ in 0..240 {
        rt.frame(1.0 / 60.0);
        let now = rt.find(key);
        if now == last {
            return;
        }
        last = now;
    }
}

pub(super) fn toggle_stack(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    if let Some((x, y)) = rt.find(crate::tool_row::keys::TOOLS) {
        rt.wheel_xy(x, y, 2000.0, 0.0);
        rt.frame(1.0);
    }
    tap(rt, "stack");
    rt.frame(1.0);
}

pub(super) fn pull_up(rt: &mut Runtime<State>, key: &str, moves: &[f32], rest: f64) {
    rt.frame(0.0);
    past_stage_motion(rt);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for dy in moves {
        rt.pointer_move(x, y - dy);
        rt.frame(1.0 / 60.0);
    }
    if rest > 0.0 {
        rt.frame(rest);
    }
    rt.pointer_up(x, y - moves.last().copied().unwrap_or(0.0));
    rt.frame(1.0 / 60.0);
}

pub(super) fn close_panel(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    let s = &rt.state;
    let tool_of = |id: InstanceId| s.find_instance(id).expect("open instance").tool().0.clone();
    let key = match panel_view(s) {
        PanelView::Hidden => return,
        PanelView::Tool(id) => crate::tool_row::keys::tool(&tool_of(id)),
        PanelView::Stack => "stack".into(),
        PanelView::Raw => crate::tool_row::keys::RAW_TOOL.into(),
        PanelView::Tools => crate::tool_row::keys::ALL_TOOLS.into(),
        PanelView::Presets => crate::tool_row::keys::PRESETS_TOOL.into(),
        PanelView::Layer(_) | PanelView::MaskFeather(_) | PanelView::MaskLayers(_) => {
            while masks::covers_tools(&rt.state) && rt.find(masks::CURRENT).is_some() {
                tap(rt, masks::CURRENT);
            }
            return;
        }
    };
    if rt.find(&key).is_none() {
        rt.update(|s, _| s.close_panels());
        rt.frame(1.0 / 60.0);
        return;
    }
    tap(rt, &key);
}

pub(super) fn reveal_in_layers(rt: &mut Runtime<State>, key: &str) {
    const LAYERS_KEYS: [&str; 8] = [
        "mask-layer-",
        crate::masks::keys::MASK_ADD_LAYER,
        "mask-hide",
        "mask-invert",
        "mask-feather",
        "mask-actions",
        "drag-",
        "toggle-",
    ];
    let shown = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    };
    let press = |rt: &mut Runtime<State>, key: &str| {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0);
    };
    if !rt.state.masks.open() || !LAYERS_KEYS.iter().any(|k| key.starts_with(k)) {
        return;
    }
    if !shown(rt, key) && shown(rt, masks::CURRENT) {
        if masks::covers_tools(&rt.state) && !masks::layers_open(&rt.state) {
            press(rt, masks::CURRENT);
        }
        if !masks::layers_open(&rt.state) {
            press(rt, masks::CURRENT);
        }
    }
    scroll_into_every_scroller_around(rt, key);
}

const SCROLLS_TO_REVEAL_A_TARGET_AT_MOST: usize = 4;

pub(super) fn scroll_into_every_scroller_around(rt: &mut Runtime<State>, key: &str) {
    for _ in 0..SCROLLS_TO_REVEAL_A_TARGET_AT_MOST {
        let Some((at, by)) = scroll_that_reveals(&rt.elements(), key) else {
            return;
        };
        rt.wheel_xy(at.0, at.1, by.0, by.1);
        rt.frame(1.0);
    }
}

fn scroll_that_reveals(
    elements: &[rune::ElementInfo],
    key: &str,
) -> Option<((f32, f32), (f32, f32))> {
    let target = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)?;
    let r = target.rect;
    let mut parent = target.parent;
    while let Some(at) = parent {
        let scroller = &elements[at];
        parent = scroller.parent;
        let p = scroller.rect;
        let off_axis = |axis: usize| {
            let (start, len, r_start, r_len) = (p[axis], p[axis + 2], r[axis], r[axis + 2]);
            let outside = r_start < start || r_start + r_len > start + len;
            (scroller.scroll_axes[axis] && outside && r_len <= len)
                .then_some((start + len * 0.5) - (r_start + r_len * 0.5))
        };
        let (dx, dy) = (off_axis(0), off_axis(1));
        if dx.is_some() || dy.is_some() {
            let centre = (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5);
            return Some((centre, (dx.unwrap_or(0.0), dy.unwrap_or(0.0))));
        }
    }
    None
}

fn uncover_tool_row(rt: &mut Runtime<State>, key: &str) {
    let cell = key == "stack" || key.starts_with("tool-");
    if !cell {
        return;
    }
    for _ in 0..3 {
        if !masks::covers_tools(&rt.state) || rt.find(masks::CURRENT).is_none() {
            return;
        }
        let (x, y) = rt.find(masks::CURRENT).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        past_stage_motion(rt);
    }
}

pub(super) fn reveal_panel_row(rt: &mut Runtime<State>, key: &str) {
    rt.frame(0.0);
    let panel = element_rect(rt, crate::chrome::keys::PANEL);
    let row = element_rect(rt, key);
    if row[1] >= panel[1] && row[1] + row[3] <= panel[1] + panel[3] {
        return;
    }
    let (x, y) = (panel[0] + panel[2] * 0.5, panel[1] + panel[3] * 0.5);
    rt.wheel_xy(x, y, 0.0, y - (row[1] + row[3] * 0.5));
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

pub(super) fn open_via(rt: &mut Runtime<State>, name: &str, bytes: Vec<u8>) {
    rt.update(|s, _| s.open(FileHandle::from_bytes(name, bytes)));
}

pub(crate) fn opened_then_switched_to(
    size: (f32, f32),
    layout: crate::state::Layout,
) -> Runtime<State> {
    let mut rt = opened_at(size);
    rt.update(|s, _| crate::editor::set_layout(s, layout));
    settle(&mut rt, "the switched layout", idle);
    rt
}

pub(super) fn opened() -> Runtime<State> {
    opened_at((390.0, 844.0))
}

pub(super) fn opened_at(size: (f32, f32)) -> Runtime<State> {
    opened_with(size, vec![])
}

pub(super) fn opened_with(size: (f32, f32), extra: Vec<ToolDef>) -> Runtime<State> {
    let mut rt = runtime_at(size);
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    if !extra.is_empty() {
        rt.state
            .engine
            .put(crate::app_tests::keyed_engine_with(extra));
    }
    assert!(
        rt.state.icons.knows_the_tool(&ToolId::new("bitmvk.tone")),
        "tool icons rasterized"
    );
    open_via(&mut rt, "test.png", photo_png());
    settle(&mut rt, "open + first render", |s| s.has_preview && idle(s));
    assert_eq!(
        rt.state.preview.with_rgba(|w, h, _| (w, h)).unwrap(),
        (320, 200)
    );
    rt
}

fn instances(s: &State) -> Vec<(String, bool)> {
    s.session
        .doc
        .rec()
        .unwrap()
        .stack()
        .iter()
        .filter_map(|e| match e {
            StackEntry::Tool(i) => Some((i.tool().0.clone(), i.enabled())),
            _ => None,
        })
        .collect()
}

fn preview_long_edge(s: &State) -> u32 {
    s.preview.with_rgba(|w, h, _| w.max(h)).unwrap_or(0)
}

fn fit_long_edge(s: &State) -> u32 {
    s.fit_room().long_edge_of(s.session.shown.base_frame_px)
}

fn is_drag_frame(_: &State) -> bool {
    crate::test_seam::fits_applied()
        .last()
        .is_some_and(|&(_, quality, _)| quality == Quality::Interactive)
}

fn make_drags_coarse(s: &mut State) {
    let slow = crate::drag_detail::DRAG_SLOW_MS as u64 + 30;
    while s.drag_detail() != crate::drag_detail::LIGHTEST_DETAIL {
        s.an_interactive_render_took(slow);
    }
}

pub(super) fn big_opened() -> Runtime<State> {
    big_opened_at(ImageSize::new(1800, 900))
}

pub(super) fn big_opened_at(size: ImageSize) -> Runtime<State> {
    let (w, h) = (size.width, size.height);
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        let fx = x as f32 / w as f32;
        let fy = y as f32 / h as f32;
        image::Rgb([
            (fx * 255.0) as u8,
            (fy * 255.0) as u8,
            (60.0 + 120.0 * (fx * 0.5 + fy * 0.5)) as u8,
        ])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "big.png", png.into_inner());
    settle(&mut rt, "big photo", |s| s.has_preview && idle(s));
    assert_eq!(
        preview_long_edge(&rt.state),
        fit_long_edge(&rt.state),
        "the full preview landed"
    );
    rt
}

pub(super) fn exported_files(rt: &Runtime<State>) -> Vec<crate::media::ExportedFile> {
    exports_of(&rt.state)
}

pub(super) fn exports_of(s: &State) -> Vec<crate::media::ExportedFile> {
    let sink = s.lib.media.exports().expect("test media");
    sink.files.lock().unwrap().clone()
}

pub(super) fn export_now(rt: &mut Runtime<State>) {
    tap(rt, "export");
    assert!(rt.state.export_form.is_open(), "the export panel opened");
    tap(rt, "export-go");
    assert!(!rt.state.export_form.is_open(), "Export closes the panel");
}

fn record_with(id: InstanceId, tool: &str) -> EditRecord {
    let source = SourceRef {
        id: SourceId("panel-test".into()),
        content_hash: 0,
    };
    EditRecord::assembled_for_test(
        source,
        None,
        vec![StackEntry::Tool(Instance::for_test(id, ToolId::new(tool)))],
    )
}

pub(crate) fn jpeg_export(eng: &prism_core::Engine, rec: &prism_core::edit::EditRecord) -> Vec<u8> {
    let img = eng
        .export_image(
            rec,
            prism_core::ExportDepth::Eight,
            prism_core::ExportSize::Original,
            None,
        )
        .expect("full-res export");
    prism_core::export::encode(&img, prism_core::ExportFormat::Jpeg { quality: 92 }, None).unwrap()
}

pub(crate) fn record_of_tools<const N: usize>(
    eng: &Engine,
    tools: [&str; N],
) -> (EditRecord, [InstanceId; N]) {
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("tools-test".into()),
        content_hash: 0,
    });
    let ids = rec.edit(eng.registry(), |rec| push_tools(eng, rec, tools));
    (rec, ids)
}

pub(crate) fn push_tools<const N: usize>(
    eng: &Engine,
    rec: &mut RecordEdit<'_>,
    tools: [&str; N],
) -> [InstanceId; N] {
    tools.map(|tool| {
        let def = eng.registry().tool(&ToolId::new(tool)).expect("a tool");
        let inst = rec.instance(def);
        let id = inst.id();
        rec.push(Place::Stack, StackEntry::Tool(inst));
        id
    })
}

const A_POINTER_HELD_BY_THE_TEST: &str = "a pointer held down by the test";

pub(crate) fn hold_a_pointer_down(s: &mut State) {
    s.drag_moved.insert(A_POINTER_HELD_BY_THE_TEST.into());
}

pub(crate) fn let_the_pointer_go(s: &mut State) {
    s.drag_moved.remove(A_POINTER_HELD_BY_THE_TEST);
}

pub(crate) fn a_pointer_is_held(s: &State) -> bool {
    s.drag_moved.contains(A_POINTER_HELD_BY_THE_TEST)
}

pub(crate) fn land_a_tool_reload(
    rt: &mut Runtime<State>,
    reloaded: prism_core::engine::KeyedEngine,
) {
    let before_the_reload = rt.state.engine.epoch();
    rt.update(move |s, _| crate::tool_sources::reload_to(s, reloaded));
    settle(rt, "the reload lands through the tools poll", move |s| {
        s.engine.epoch() != before_the_reload
    });
}

pub(crate) fn edit_behind_the_apps_back<T>(
    rec: &mut EditRecord,
    change: impl FnOnce(&mut RecordEdit<'_>) -> T,
) -> T {
    rec.edit(&Registry::new(DeviceLimits::DESKTOP), change)
}

pub(crate) fn engine_with(extra_or_replacing_builtins: Vec<ToolDef>) -> Engine {
    keyed_engine_with(extra_or_replacing_builtins).engine
}

pub(crate) fn keyed_engine_with(
    extra_or_replacing_builtins: Vec<ToolDef>,
) -> prism_core::engine::KeyedEngine {
    prism_core::engine::KeyedEngine::new(
        prism_core::testing::gpu(),
        registry_with(extra_or_replacing_builtins),
    )
}

pub(crate) fn registry_with(extra_or_replacing_builtins: Vec<ToolDef>) -> Registry {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    for def in extra_or_replacing_builtins {
        reg.replace_tool(def).unwrap();
    }
    reg
}

pub(crate) fn test_tool(id: &str, params: Vec<ParamSpec>) -> ToolDef {
    let mut def = builtin_variant("bitmvk.tone");
    def.id = ToolId::new(id);
    def.kind = ToolKind::Pixel {
        wgsl: "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }".into(),
    };
    def.callbacks = Default::default();
    def.params = params.into();
    def
}

pub(crate) fn synthetic_dng(w: u32, h: u32) -> Vec<u8> {
    prism_core::testing::synthetic_dng(prism_core::Size::new(w, h), 1, None, vec![], |x, y| {
        (((x * 40 + y * 20) % 50000) + 5000) as u16
    })
}

fn preview_width(s: &State) -> u32 {
    s.preview.with_rgba(|w, _, _| w).unwrap_or(0)
}

fn assert_photo_visible_this_frame(rt: &Runtime<State>, context: &str) {
    assert!(rt.state.has_preview, "{context}: has_preview became false");
    let (pw, ph) = rt.state.preview.size();
    assert!(
        pw > 0 && ph > 0,
        "{context}: preview Pixels is empty ({pw}x{ph})"
    );
    for (slot, tile) in rt.state.session.rendered.tiles.iter() {
        let (tw, th) = tile.pixels.size();
        assert!(
            tw > 0 && th > 0,
            "{context}: cached tile {slot:?} Pixels is empty ({tw}x{th})"
        );
    }

    let els = rt.elements();
    let preview_el = els
        .iter()
        .find(|e| e.key.as_deref() == Some(crate::stage::keys::PREVIEW) && !e.exiting)
        .unwrap_or_else(|| panic!("{context}: missing live preview element"));
    let scale = rt.window_scale();
    let pr = [
        preview_el.rect[0] * scale,
        preview_el.rect[1] * scale,
        preview_el.rect[2] * scale,
        preview_el.rect[3] * scale,
    ];

    for e in &els {
        let Some(key) = e.key.as_deref() else {
            continue;
        };
        if !matches!(
            key,
            crate::stage::keys::PREVIEW
                | crate::stage::keys::PREVIEW_CLIP
                | crate::stage::keys::PREVIEW_FIT
        ) && !key.starts_with("tile-")
        {
            continue;
        }
        assert!(
            !e.exiting,
            "{context}: photo element `{key}` is exiting (opacity={}, rect={:?})",
            e.opacity, e.rect
        );
        assert!(
            e.opacity >= 0.99,
            "{context}: photo element `{key}` has low opacity {} (black flash!)",
            e.opacity
        );
    }

    let mut photo_instances = 0usize;
    let mut full_opacity_photo = false;
    let frame = crate::gpu_image::FrameFacts::of(&rt.state);
    for slot in rt.effect_slots() {
        let Some(tex) = crate::gpu_image::shown_image(&rt.state, &frame, slot.mark) else {
            continue;
        };
        let r = tex.place_in_device_px(slot.rect, slot.data[1] > 0.5);
        let overlaps_preview = r[0] < pr[0] + pr[2]
            && r[0] + r[2] > pr[0]
            && r[1] < pr[1] + pr[3]
            && r[1] + r[3] > pr[1];
        if !overlaps_preview || r[2] < 1.0 || r[3] < 1.0 {
            continue;
        }
        photo_instances += 1;
        assert!(
            tex.size().0 > 0 && tex.size().1 > 0,
            "{context}: photo slot {} shows an empty texture",
            slot.mark
        );
        if slot.instance.fill[3] >= 0.99 {
            full_opacity_photo = true;
        }
    }
    assert!(
        photo_instances >= 1 && full_opacity_photo,
        "{context}: no full-opacity photo image drawn! photo_instances={photo_instances}, zoom={}, cached_tiles={}",
        rt.state.zoom().zoom,
        rt.state.session.rendered.tiles.len()
    );
}

fn settle_checking(
    rt: &mut Runtime<State>,
    what: &str,
    done: impl Fn(&State) -> bool,
    check: impl FnMut(&Runtime<State>, usize),
) {
    settle_frames(rt, what, 1.0 / 60.0, done, check);
}

pub(super) fn texts(rt: &Runtime<State>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect()
}

pub(super) fn type_value(rt: &mut Runtime<State>, input: &str) {
    let input = input.to_string();
    rt.update(move |s, _| s.value_entry.type_text(&input));
    rt.frame(1.0 / 60.0);
}

pub(super) fn open_geometry_tab(rt: &mut Runtime<State>) -> InstanceId {
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    tap(rt, &crate::tool_panel::keys::tab(id, "geometry"));
    settle(rt, "geometry tab preview", |s| {
        idle(s) && s.session.shown.fit.crop_view() == crop_view(s)
    });
    id
}

pub(super) fn open_guided_panel(rt: &mut Runtime<State>, id: InstanceId) {
    tap(rt, &crate::tool_panel::keys::guides_open(id));
    settle(rt, "guided panel", |s| {
        idle(s)
            && s.session.guides.open_instance() == Some(id)
            && s.session.shown.fit.crop_view() == crop_view(s)
    });
    rt.frame(0.0);
}

fn draw_guide(rt: &mut Runtime<State>, id: InstanceId, n: usize) {
    let x = 0.15 + 0.14 * n as f32;
    draw_guide_from(rt, id, x, x + 0.02);
}

fn draw_guide_from(rt: &mut Runtime<State>, id: InstanceId, x0: f32, x1: f32) {
    sketch_guide_from(rt, id, x0, x1);
    press_done(rt, id);
}

fn sketch_guide_from(rt: &mut Runtime<State>, id: InstanceId, x0: f32, x1: f32) {
    if rt.state.session.guides.open_instance() == Some(id) && !rt.state.session.guides.armed() {
        tap(rt, &crate::guided::keys::guide_add(id));
    }
    rt.frame(0.0);
    let r = element_rect(rt, &crate::guided::keys::guide_canvas(id));
    let (y0, y1) = (r[1] + r[3] * 0.2, r[1] + r[3] * 0.8);
    rt.pointer_down(r[0] + r[2] * x0, y0);
    rt.pointer_move(r[0] + r[2] * x1, y1);
    rt.pointer_up(r[0] + r[2] * x1, y1);
    rt.frame(1.0 / 60.0);
}

fn press_done(rt: &mut Runtime<State>, id: InstanceId) {
    rt.frame(0.0);
    let key = crate::guided::keys::guides_done(id);
    if rt.find(&key).is_some() {
        tap(rt, &key);
        rt.frame(1.0 / 60.0);
        past_stage_motion(rt);
    }
}

fn guide_count(rt: &Runtime<State>, id: InstanceId) -> usize {
    rt.state
        .session
        .doc
        .rec()
        .and_then(|rec| rec.find(id))
        .map(|i| instance_guides(&rt.state, i))
        .map_or(0, |g| g.len())
}

fn guides_of(rt: &Runtime<State>, id: InstanceId) -> Vec<Guide> {
    rt.state
        .find_instance(id)
        .map(|i| instance_guides(&rt.state, i))
        .unwrap()
}

fn open_crop(
    rt: &mut Runtime<State>,
    crop: Rect,
) -> (InstanceId, [f32; 2], crate::geometry::StageRect) {
    open_crop_of(rt, "bitmvk.geometry", crop)
}

fn open_crop_of(
    rt: &mut Runtime<State>,
    tool: &str,
    crop: Rect,
) -> (InstanceId, [f32; 2], crate::geometry::StageRect) {
    rt.update(|s, _| add_tool(s, &ToolId::new(tool)));
    settle(rt, "the crop tool added", idle);
    let id = rt
        .state
        .open_committed_tool()
        .expect("the crop tool selected");
    rt.update(|s, _| {
        let path = |k: &str| param_path!("crop").clone().field(k);
        set_param_value(
            s,
            id,
            &path("aspect"),
            ParamValue::Enum("free".into()),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &path("rect"),
            ParamValue::Rect(crop),
            Progress::Completed,
        );
    });
    settle(rt, "cropped", idle);
    rt.frame(0.0);
    settle(rt, "crop view render", |s| {
        idle(s) && s.session.shown.fit.crop_view() == Some(CropView::Crop(id))
    });
    rt.frame(0.0);
    let stage = element_rect(rt, crate::stage::keys::PREVIEW);
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(stage[2], stage[3]),
        rt.state.preview_aspect(),
    );
    (id, [stage[0], stage[1]], img)
}

fn switch_on(rt: &mut Runtime<State>, key: &str) -> bool {
    rt.frame(1.0);
    let row = element_rect(rt, key);
    let knob = element_rect(rt, &crate::widgets::keys::knob(key));
    knob[0] + knob[2] * 0.5 > row[0] + row[2] - 25.0
}

pub(super) fn panel_fits(rt: &Runtime<State>, content: &str, sliders: &[String], cap: f32) -> bool {
    let s = &rt.state;
    let view = panel_view(s);
    let shell = element_rect(rt, crate::chrome::keys::PANEL_SHELL);
    let natural = content_height(s, view);
    assert!(
        (shell[3] - natural.min(cap)).abs() < 0.5,
        "{content}: panel {} tall, content {natural}, cap {cap}",
        shell[3]
    );
    assert!(!sliders.is_empty());
    for key in sliders {
        let r = element_rect(rt, key);
        assert!(r[3] >= widgets::SLIDER_HIT_H - 0.5, "{key} is {r:?}");
    }
    let panel = element_rect(rt, crate::chrome::keys::PANEL);
    let c = element_rect(rt, content);
    assert!(c[1] >= panel[1] - 0.5, "{content} {c:?} in {panel:?}");
    let fits = c[1] + c[3] <= panel[1] + panel[3] - PANEL_PAD_B + 0.5;
    let track_h = slider_track_h(s);
    if !fits {
        assert_eq!(
            track_h,
            widgets::SLIDER_TRACK_H,
            "{content} scrolls packed rows"
        );
    }
    if natural <= cap {
        assert_eq!(track_h, widgets::SLIDER_TRACK_H, "{content} fits as it is");
    }
    if packed_rows(s).is_some() && (natural <= cap || track_h < widgets::SLIDER_TRACK_H) {
        assert!(
            (c[1] + c[3] - (panel[1] + panel[3] - PANEL_PAD_B)).abs() < 0.5,
            "{content} {c:?} in {panel:?}"
        );
    }
    if fits && packed_rows(s).is_some_and(|(rows, _)| rows.last_slider) {
        let key = sliders.last().unwrap();
        let r = element_rect(rt, key);
        let x = r[0] + r[2] * 0.5;
        for y in [r[1] + 0.5, r[1] + r[3] - 0.5] {
            assert_eq!(
                hit_key(rt, x, y).as_deref(),
                Some(key.as_str()),
                "{content}: {key} {r:?} at y {y}"
            );
        }
    }
    eprintln!(
        "{content}: panel {} (content {natural}, cap {cap}), track {track_h}, fits {fits}",
        shell[3]
    );
    fits
}

pub(super) fn hit_key(rt: &Runtime<State>, x: f32, y: f32) -> Option<String> {
    rt.element_at_with(x, y, rune::Pick::new().interactive(true))
        .and_then(|p| p.key().map(String::from))
}

fn done_key(id: InstanceId) -> String {
    crate::guided::keys::guides_done(id)
}

#[derive(Clone, Copy, Debug)]
enum Leave {
    Back,
    SystemBack,
    ToolRow,
    Swipe,
    Export,
    Library,
}

fn leave(rt: &mut Runtime<State>, id: InstanceId, how: Leave) {
    match how {
        Leave::Back => tap(rt, &crate::guided::keys::guided_back(id)),
        Leave::SystemBack => {
            rt.key(KeyEvent::from(Key::Escape));
            rt.frame(1.0 / 60.0);
        }
        Leave::ToolRow => tap(rt, crate::tool_row::keys::ALL_TOOLS),
        Leave::Swipe => {
            let h = element_rect(rt, crate::chrome::keys::PANEL_HEADER);
            let (x, y) = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
            rt.frame(1.0);
            rt.pointer_down(x, y);
            rt.frame(1.0 / 60.0);
            for dy in [40.0, 90.0, 160.0] {
                rt.pointer_move(x, y + dy);
                rt.frame(1.0 / 60.0);
            }
            rt.pointer_up(x, y + 160.0);
            rt.frame(1.0 / 60.0);
        }
        Leave::Export => tap(rt, "export"),
        Leave::Library => tap(rt, "library"),
    }
}

fn left(s: &State, how: Leave) -> bool {
    match how {
        Leave::Export => s.export_form.is_open(),
        Leave::Library => s.lib.screen() == library_ui::Screen::Library,
        _ => s.session.guides.open_instance().is_none(),
    }
}

mod api;
mod chrome;
mod guided;
mod open;
mod params;
mod raw_panel;
mod render;
mod stack;
mod stack_panel;
mod stage;
mod tool_panel;
mod zoom_develop;
mod zoomed_drag;

pub(crate) fn builtin_variant(id: &str) -> prism_core::tool::ToolDef {
    let mut def = (prism_tools::catalogue::PACKAGES.iter())
        .map(|package| {
            package
                .def()
                .unwrap_or_else(|e| panic!("built-in package {}: {e}", package.dir))
        })
        .find(|def| def.id.0 == id)
        .unwrap_or_else(|| panic!("{id} is not a built-in tool"));
    prism_tools::attach_hooks(&mut def).unwrap_or_else(|e| panic!("{id}: {e}"));
    def
}
