use crate::UiIcon;
use crate::color_pick;
use crate::document::DrawnVersion;
use crate::document::Progress;
use crate::fit_size::FitRoom;
use crate::geometry::StagePt;
use crate::gpu_image::GpuImage;
use crate::jobs::{AppWake, Background};
use crate::masks::{self, Mapping, full};
use crate::widgets::BeforeAndAfter;
use crate::{
    Ctl, PREVIEW_LONG_EDGE, PanelView, StageLayout, State, ToastKind, current_value, guard,
    history, panel_view, set_param_value, widgets,
};
use prism_core::Engine;
use prism_core::RenderScale;
use prism_core::color::WorkingSpace;
use prism_core::edit::{EditRecord, InstanceId};
use prism_core::engine::RenderRequest;
use prism_core::geom::{Pt, Rect};
use prism_core::params::{ParamKind, ParamPath, ParamValue, RangeVal};
use prism_core::render::{Cancel, InputInItsFrame, LinearIn, NEVER_STALE, Pixels, Render, Target};
use prism_core::tool::Caller;
use prism_core::tool::ToolId;
use rune::tok;
use rune::{Color, Drag, El, Phase, Shape, Transition, Tx, el};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const PICK_SQUARE_SIDE_PREVIEW_PX: f32 = 3.0;
const LOUPE_RADIUS_PT: f32 = 24.0;
const LOUPE_OFFSET_FROM_FINGER_PT: f32 = 64.0;
pub(crate) const MIN_SECS_BETWEEN_PREVIEW_STARTS: f64 = 0.1;
const BUTTON_TOUCH_AREA_PT: f32 = 48.0;
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pick {
    Param(ParamPath),
    Hook,
    PickedColor,
}

impl Pick {
    fn shows_its_sample_until_it_is_applied(&self) -> bool {
        *self == Pick::PickedColor
    }
}

pub(crate) struct Eyedropper {
    armed: Option<Armed>,
    req: Background<(Job, Result<[f32; 3], String>)>,
    preview_req: Background<(PreviewJob, Result<GpuImage, String>)>,
    last_preview_start_clock: Option<f64>,
    epoch: Arc<AtomicU64>,
}

struct Armed {
    id: InstanceId,
    tool: ToolId,
    pick: Pick,
    sample: Option<Sample>,
}

struct Sample {
    map: Mapping,
    at_stage_pt: StagePt,
    frame_pos: Option<Pt>,
    rgb: Option<[f32; 3]>,
    dirty: bool,
    previewed: Option<[i32; 3]>,
    is_lifted: bool,
}

struct Job {
    epoch: u64,
    session_id: crate::session::SessionId,
    id: InstanceId,
    tool: ToolId,
    pick: Option<Pick>,
}

struct PreviewJob {
    epoch: u64,
    session_id: crate::session::SessionId,
    edit_rev: DrawnVersion,
    mask: InstanceId,
}

fn samples(kind: &ParamKind) -> bool {
    match kind {
        ParamKind::Color { picker, .. } | ParamKind::Range { picker, .. } => *picker,
        _ => false,
    }
}

impl Eyedropper {
    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            armed: None,
            req: wake.background(),
            preview_req: wake.background(),
            last_preview_start_clock: None,
            epoch: Arc::default(),
        }
    }
}

fn armed(s: &State) -> Option<&Armed> {
    let a = s.eyedropper.armed.as_ref()?;
    let open = match panel_view(s) {
        PanelView::Tool(id) | PanelView::Layer(id) => id,
        _ => return None,
    };
    (a.id == open && s.find_instance(open)?.tool() == &a.tool).then_some(a)
}

fn is_armed(s: &State, id: InstanceId, pick: &Pick) -> bool {
    armed(s).is_some_and(|a| a.id == id && a.pick == *pick)
}

pub(crate) fn any_armed(s: &State) -> bool {
    armed(s).is_some()
}

pub(crate) fn instance_armed_with(s: &State, pick: &Pick) -> Option<InstanceId> {
    Some(armed(s).filter(|a| a.pick == *pick)?.id)
}

pub(crate) fn color_under_the_finger(s: &State, id: InstanceId) -> Option<[f32; 3]> {
    let a = armed(s).filter(|a| a.id == id)?;
    let sample = a.sample.as_ref()?;
    sample.rgb.filter(|_| sample.frame_pos.is_some())
}

pub(crate) fn arm(s: &mut State, id: InstanceId, pick: Pick) {
    let Some(tool) = s.find_instance(id).map(|i| i.tool().clone()) else {
        return;
    };
    s.end_photo_gesture(crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation);
    crate::desktop::tool_list::give_the_photo_to(s, id);
    s.eyedropper.armed = Some(Armed {
        id,
        tool,
        pick,
        sample: None,
    });
}

pub(crate) fn disarm(s: &mut State) -> bool {
    let was = armed(s).is_some();
    s.eyedropper.armed = None;
    was
}

pub(crate) fn drop_answers(s: &mut State) {
    s.eyedropper.epoch.fetch_add(1, Ordering::SeqCst);
    s.eyedropper.req.cancel();
    s.eyedropper.preview_req.cancel();
    masks::clear_preview(s);
    if let Some(a) = &mut s.eyedropper.armed {
        a.sample = None;
    }
}

impl Eyedropper {
    pub(crate) fn in_flight(&self) -> bool {
        self.req.in_flight() || self.preview_req.in_flight()
    }
}

fn drag(s: &mut State, d: &mut Drag, aspect: crate::geometry::Aspect, tx: &mut Tx) {
    tx.instant();
    let img = s
        .zoom()
        .image_rect(crate::geometry::StageSize::of_dragged(d), aspect);
    let at = StagePt::at_drag(d);
    if d.phase == Phase::Down {
        s.end_photo_gesture(
            crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation,
        );
        let map = armed(s).map(|a| a.id).and_then(|id| mapping(s, id));
        if let (Some(a), Some(map)) = (&mut s.eyedropper.armed, map) {
            a.sample = Some(Sample {
                map,
                at_stage_pt: at,
                frame_pos: None,
                rgb: None,
                dirty: false,
                previewed: None,
                is_lifted: false,
            });
        }
    }
    let Some(eng) = s.engine.cloned() else { return };
    let Some(a) = &mut s.eyedropper.armed else {
        return;
    };
    let Some(sample) = &mut a.sample else { return };
    let inside = img.contains(at);
    sample.at_stage_pt = at;
    sample.frame_pos = sample.map.to_tool(&eng, at, img).filter(|_| inside);
    sample.dirty = true;
    if d.phase != Phase::Up {
        if sample.frame_pos.is_none() {
            sample.previewed = None;
            s.eyedropper.preview_req.cancel();
            masks::clear_preview(s);
        }
        tx.wake_after(std::time::Duration::ZERO);
        return;
    }
    let pos = sample.frame_pos.filter(|_| !d.cancelled());
    let (id, pick) = (a.id, a.pick.clone());
    let keeps_the_sample = pick.shows_its_sample_until_it_is_applied() && pos.is_some();
    match keeps_the_sample {
        true => (sample.is_lifted, sample.dirty) = (true, false),
        false => a.sample = None,
    }
    s.eyedropper.preview_req.cancel();
    let Some(pos) = pos else {
        return masks::clear_preview(s);
    };
    if !pick.shows_its_sample_until_it_is_applied() {
        s.eyedropper.armed = None;
    }
    if !masks::overlay_follows(s) {
        masks::clear_preview(s);
    }
    request(s, id, pos, Some(pick));
}

fn mapping(s: &State, id: InstanceId) -> Option<Mapping> {
    let eng = s.engine.get()?;
    Mapping::new(eng, s.session.doc.snapshot_with(id, eng.registry())?, id)
}

fn request(s: &mut State, id: InstanceId, pos: Pt, pick: Option<Pick>) {
    let Some(eng) = s.engine.cloned() else {
        return;
    };
    let Some(rec) = s.session.doc.rec_with(id, eng.registry()) else {
        return;
    };
    let Some(inst) = s.find_instance(id).filter(|_| !s.open_in_flight()) else {
        return;
    };
    let rec = rec.clone();
    let (epochs, life) = (s.eyedropper.epoch.clone(), s.session.life());
    let job = Job {
        epoch: epochs.load(Ordering::SeqCst),
        session_id: life.id(),
        id,
        tool: inst.tool().clone(),
        pick,
    };
    let binned = s.session.shown.uses_binned_stage;
    let fit = s.fit_room();
    s.eyedropper.req.request(move || {
        let epoch = job.epoch;
        let rgb = guard(
            move || {
                let superseded = || epochs.load(Ordering::SeqCst) != epoch || life.ended();
                sample_color(
                    &eng,
                    &rec,
                    InputInItsFrame(id),
                    pos,
                    fit,
                    binned,
                    &superseded,
                )
            },
            |e| e,
        );
        (job, rgb)
    });
}

fn sample_color<T>(
    eng: &Engine,
    rec: &EditRecord,
    input: T,
    pos: Pt,
    fit: FitRoom,
    binned: bool,
    stale: Cancel,
) -> Result<[f32; 3], String>
where
    T: Target<Output = Pixels<LinearIn>>,
{
    let err = crate::render::render_failure;
    let frame = eng
        .render_size_of(
            Caller::Plan,
            rec,
            RenderRequest::full(RenderScale::SOURCE),
            input,
        )
        .map_err(err)?;
    let long = eng.source_size(rec).map_err(err)?.long_edge().max(1) as f32;
    let scale = RenderScale::fitting(PREVIEW_LONG_EDGE, frame);
    let side = PICK_SQUARE_SIDE_PREVIEW_PX / (long * scale.get());
    let corner = |p: f32, len: u32| {
        let max = (len as f32 / long - side).max(0.0);
        (p - side * 0.5).clamp(0.0, max)
    };
    let min = Pt::new(corner(pos.x, frame.w), corner(pos.y, frame.h));
    let square = Rect::new(min, Pt::new(min.x + side, min.y + side));
    let mut req = RenderRequest::full(scale)
        .develop_at(fit.develop_scale_of(frame))
        .region(eng.region_of(rec, square, scale).map_err(err)?);
    if binned {
        req = req.binned();
    }
    let (px, _) = eng
        .render(rec, &Render::preview(req, stale), input)
        .map_err(err)?;
    let n = px.data.len().max(1) as f32;
    let mut rgb = [0.0; 3];
    for p in &px.data {
        for c in 0..3 {
            rgb[c] += p[c] / n;
        }
    }
    Ok(rgb)
}

pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> crate::needs::Needs {
    let mut changed = false;
    if s.eyedropper.armed.is_some() && armed(s).is_none() {
        s.eyedropper.armed = None;
        changed = true;
    }
    if let Some((job, rgb)) = s.eyedropper.req.take()
        && job.epoch == s.eyedropper.epoch.load(Ordering::SeqCst)
        && job.session_id == s.session.id()
    {
        changed = true;
        match (rgb, job.pick) {
            (Ok(rgb), Some(pick)) => apply(s, job.id, &job.tool, &pick, rgb),
            (Ok(rgb), None) => {
                if let Some(a) = &mut s.eyedropper.armed
                    && a.id == job.id
                    && let Some(sample) = &mut a.sample
                {
                    sample.rgb = Some(rgb);
                }
            }
            (Err(_), _) if s.gpu_lost() => {
                s.engine_lost();
                return crate::needs::Needs::REBUILD;
            }
            (Err(e), Some(_)) => {
                s.toast_what_happened(format!("Could not pick: {e}"), ToastKind::Error)
            }
            (Err(_), None) => {}
        }
    }
    changed |= poll_preview(s, tx);
    if !s.eyedropper.req.is_pending()
        && let Some(a) = &s.eyedropper.armed
        && a.sample.as_ref().is_some_and(|sample| sample.is_lifted)
    {
        s.eyedropper.armed = None;
        changed = true;
    }
    if !s.eyedropper.req.is_pending()
        && let Some(a) = &mut s.eyedropper.armed
        && let Some(sample) = &mut a.sample
        && std::mem::take(&mut sample.dirty)
        && let Some(pos) = sample.frame_pos
    {
        let id = a.id;
        request(s, id, pos, None);
    }
    crate::needs::Needs::rebuild_if(changed)
}

fn poll_preview(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    let sampling = armed(s).is_some_and(|a| a.sample.is_some());
    if let Some((job, img)) = s.eyedropper.preview_req.take() {
        let current = sampling
            && job.epoch == s.eyedropper.epoch.load(Ordering::SeqCst)
            && job.session_id == s.session.id()
            && job.edit_rev == s.session.doc.drawn_version();
        match img {
            Ok(img) if current => {
                masks::show_preview(s, job.mask, img);
                changed = true;
            }
            Err(_) if s.gpu_lost() => {
                s.engine_lost();
                return true;
            }
            Err(e) if current && e != crate::render::SUPERSEDED => {}
            _ => {
                if let Some(sample) = s.eyedropper.armed.as_mut().and_then(|a| a.sample.as_mut()) {
                    sample.previewed = None;
                }
            }
        }
    }
    if !sampling
        && !s.eyedropper.req.is_pending()
        && masks::preview_rev(s) == Some(s.session.doc.drawn_version())
    {
        masks::clear_preview(s);
        changed = true;
    }
    if !s.eyedropper.preview_req.is_pending() {
        changed |= request_preview(s, tx);
    }
    changed
}

fn preview_key(v: &ParamValue) -> Option<[i32; 3]> {
    let q = |x: f32, n: f32| (x * n).round() as i32;
    match v {
        ParamValue::Color(c) => Some(c.map(|x| q(widgets::encode_srgb_channel(x), 255.0))),
        ParamValue::Range(r) => Some([q(r.lo, 100.0), q(r.hi, 100.0), q(r.feather, 100.0)]),
        _ => None,
    }
}

fn request_preview(s: &mut State, tx: &mut Tx) -> bool {
    let (Some(eng), Some(rec)) = (s.engine.cloned(), s.session.doc.rec()) else {
        return false;
    };
    let Some(a) = armed(s) else { return false };
    let (Pick::Param(path), Some(sample)) = (&a.pick, &a.sample) else {
        return false;
    };
    let (Some(rgb), Some(_)) = (sample.rgb, sample.frame_pos) else {
        return false;
    };
    let Some(mask) = masks::preview_mask(s, a.id).filter(|_| !s.open_in_flight()) else {
        return false;
    };
    let Some(current) = current_value(s, a.id, path) else {
        return false;
    };
    let kind = param_kind(&eng, &a.tool, path);
    let Some(value) = picked(current, kind.as_ref(), &rec.working(), rgb) else {
        return false;
    };
    let key = preview_key(&value);
    if key.is_some() && sample.previewed == key {
        return false;
    }
    if key == preview_key(current) && masks::overlay_follows(s) {
        if let Some(sample) = s.eyedropper.armed.as_mut().and_then(|a| a.sample.as_mut()) {
            sample.previewed = key;
        }
        let shown = masks::preview_rev(s).is_some();
        masks::clear_preview(s);
        return shown;
    }
    let since = s
        .eyedropper
        .last_preview_start_clock
        .map_or(f64::INFINITY, |t| s.clock - t);
    if since < MIN_SECS_BETWEEN_PREVIEW_STARTS {
        tx.wake_after(std::time::Duration::from_secs_f64(
            MIN_SECS_BETWEEN_PREVIEW_STARTS - since,
        ));
        return false;
    }
    let (id, schema) = (a.id, path.clone());
    let mut rec = rec.clone();
    let (epochs, life) = (s.eyedropper.epoch.clone(), s.session.life());
    let job = PreviewJob {
        epoch: epochs.load(Ordering::SeqCst),
        session_id: life.id(),
        edit_rev: s.session.doc.drawn_version(),
        mask,
    };
    if let Some(sample) = s.eyedropper.armed.as_mut().and_then(|a| a.sample.as_mut()) {
        sample.previewed = key;
    }
    s.eyedropper.last_preview_start_clock = Some(s.clock);
    crate::test_seam::note(crate::test_seam::Seen::EyedropperPreviewStarted);
    let binned = s.session.shown.uses_binned_stage;
    let fit = s.fit_room();
    s.eyedropper.preview_req.request(move || {
        let epoch = job.epoch;
        let img = guard(
            move || {
                let stale = || epochs.load(Ordering::SeqCst) != epoch || life.ended();
                if stale() {
                    return Err(crate::render::SUPERSEDED.into());
                }
                rec.edit(eng.registry(), |rec| {
                    crate::choose_in_record(&eng, rec, id, &schema, value)
                })
                .map_err(|e| e.to_string())?;
                masks::render_preview(&eng, &rec, mask, fit, binned, &stale)
            },
            |e| e,
        );
        (job, img)
    });
    false
}

fn param_kind(eng: &Engine, tool: &ToolId, path: &ParamPath) -> Option<ParamKind> {
    eng.registry()
        .tool(tool)
        .and_then(|def| def.params.kind_at(path).cloned())
}

fn picked(
    current: &ParamValue,
    kind: Option<&ParamKind>,
    working: &WorkingSpace,
    rgb: [f32; 3],
) -> Option<ParamValue> {
    match (current, kind) {
        (ParamValue::Color(_), _) => Some(ParamValue::Color(rgb)),
        (ParamValue::Range(r), Some(ParamKind::Range { max, .. })) => Some(ParamValue::Range(
            centred(*r, luminance_index(working, rgb, *max), *max),
        )),
        _ => None,
    }
}

fn apply(s: &mut State, id: InstanceId, tool: &ToolId, pick: &Pick, rgb: [f32; 3]) {
    let (Some(rec), Some(eng)) = (s.session.doc.rec(), s.engine.cloned()) else {
        return;
    };
    let (working, is_raw) = (rec.working(), rec.raw().is_some());
    match s.find_instance(id) {
        Some(i) if i.tool() == tool => {
            if !i.enabled() {
                s.toast_what_happened("This is turned off", ToastKind::Info);
                return;
            }
        }
        _ => return,
    }
    history::gesture_settled(s);
    if s.session.doc.history().in_gesture() {
        return;
    }
    match pick {
        Pick::Param(path) => {
            let kind = param_kind(&eng, tool, path);
            let Some(value) = crate::current_value(s, id, path)
                .and_then(|v| picked(v, kind.as_ref(), &working, rgb))
            else {
                return;
            };
            set_param_value(s, id, path, value, Progress::Completed);
        }
        Pick::Hook => apply_hook(
            s,
            &eng,
            id,
            tool,
            working.to_xyz_d65().apply(rgb.map(f64::from)),
            is_raw,
        ),
        Pick::PickedColor => color_pick::pick(s, id, rgb),
    }
}

fn apply_hook(
    s: &mut State,
    eng: &Engine,
    id: InstanceId,
    tool: &ToolId,
    xyz: [f64; 3],
    raw: bool,
) {
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    let (Some(ctx), Some(inst)) = (s.instance_ctx(id), s.find_instance(id)) else {
        return;
    };
    let Some(picked) = s.hook_value(
        &def,
        def.pick(
            Caller::Gesture,
            inst.params(),
            &ctx,
            xyz.map(|v| v as f32),
            raw,
        ),
    ) else {
        return;
    };
    if let Some(msg) = picked.message {
        s.toast_what_happened(msg, ToastKind::Info);
    }
    let changed: Vec<_> = (picked.writes.iter())
        .filter(|(path, want)| crate::current_value(s, id, path) != Some(*want))
        .map(|(path, want)| (path.clone(), want.clone()))
        .collect();
    if !changed.is_empty() {
        crate::params::choose(s, id, changed, Progress::Completed);
    }
}

const DIFFUSE_WHITE: f32 = 1.0;
const INDEX_AT_DIFFUSE_WHITE: f32 = 1.0;
const SRGB_SLOPE_PER_STOP_AT_WHITE: f32 = 0.304_696;

pub(crate) fn luminance_index(working: &WorkingSpace, rgb: [f32; 3], top: f32) -> f32 {
    let y = working.to_xyz().0[1];
    let light = (0..3).map(|c| y[c] as f32 * rgb[c]).sum::<f32>().max(0.0);
    if light <= DIFFUSE_WHITE {
        return widgets::encode_srgb_channel(light);
    }
    (INDEX_AT_DIFFUSE_WHITE + SRGB_SLOPE_PER_STOP_AT_WHITE * light.log2()).min(top)
}

fn centred(r: RangeVal, mid: f32, top: f32) -> RangeVal {
    let half = (r.hi - r.lo) * 0.5;
    let lo = (mid - half).min(top - 2.0 * half).max(0.0);
    RangeVal {
        lo,
        hi: (lo + 2.0 * half).min(top),
        ..r
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Size {
    Row,
    Label,
}

pub(crate) fn button(
    s: &State,
    id: InstanceId,
    key: &str,
    label: &str,
    pick: Pick,
    size: Size,
) -> El {
    let t = tok::theme(true);
    let active = is_armed(s, id, &pick);
    let key = keys::button(id, key);
    let (w, h, radius, icon) = match size {
        Size::Row => (48.0, 48.0, 12.0, 19.0),
        Size::Label => (36.0, 26.0, 8.0, 15.0),
    };
    let accent = tok::accent(0, true);
    let face = el()
        .key(keys::face(&key))
        .size(w, h)
        .radius(radius)
        .center()
        .fill(if active { accent } else { t.control_off })
        .border(1.0, if active { accent } else { t.card_border })
        .a11y_hidden()
        .child(crate::icon(s, UiIcon::Pipette, icon));
    let hit = el()
        .key(key)
        .size(BUTTON_TOUCH_AREA_PT, BUTTON_TOUCH_AREA_PT)
        .radius(12.0)
        .center()
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.94)
        .role("switch")
        .label(label.to_string())
        .checked(active)
        .child(face)
        .on_press(move |s: &mut State| {
            if is_armed(s, id, &pick) {
                disarm(s);
            } else {
                arm(s, id, pick.clone());
            }
        });
    match size {
        Size::Row => hit,
        Size::Label => hit.mt(-14.0).mb(-14.0).ml(-6.0).mr(-6.0),
    }
}

impl Ctl<'_> {
    pub(crate) fn eyedropper(
        &self,
        label: &str,
        kind: &ParamKind,
        path: &ParamPath,
        size: Size,
    ) -> Option<El> {
        let s = self.state;
        let inst = s.find_instance(self.id)?;
        let def = s.engine.get()?.registry().tool(inst.tool())?;
        let key = path.to_string();
        let label = format!("Pick {label} from the photo");
        if def.callbacks.defines(prism_core::tool::Hook::Pick) && def.pick.as_ref() == Some(path) {
            return Some(button(
                s,
                self.id,
                keys::HOOK_PICK,
                &label,
                Pick::Hook,
                size,
            ));
        }
        samples(kind).then(|| button(s, self.id, &key, &label, Pick::Param(path.clone()), size))
    }
}

pub(crate) fn input(s: &State, lay: &StageLayout) -> Option<El> {
    let a = armed(s)?;
    if s.session.shown.fit.crop_view() != crate::crop_view(s) {
        return None;
    }
    let aspect = lay.aspect;
    let mut input = full(el().key(keys::INPUT))
        .a11y_hidden()
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| drag(s, d, aspect, tx));
    if let (Some(sample), Some(rec)) = (&a.sample, s.session.doc.rec())
        && sample.frame_pos.is_some()
        && !sample.is_lifted
    {
        let working = rec.working();
        let fill = (sample.rgb).map(|rgb| {
            let before = widgets::on_screen(&working, rgb);
            let after = match a.pick {
                Pick::PickedColor => color_pick::changed(s, a.id, rgb),
                Pick::Param(_) | Pick::Hook => None,
            };
            BeforeAndAfter {
                before,
                after: after.unwrap_or(before),
            }
        });
        input = input.child(loupe(sample.at_stage_pt, fill));
    }
    Some(input)
}

fn loupe(StagePt { x, y }: StagePt, fill: Option<BeforeAndAfter>) -> El {
    let up = y > LOUPE_OFFSET_FROM_FINGER_PT + LOUPE_RADIUS_PT;
    full(el().key(keys::LOUPE))
        .shape_with(move |_, _| {
            let disc = [
                x,
                if up {
                    y - LOUPE_OFFSET_FROM_FINGER_PT
                } else {
                    y + LOUPE_OFFSET_FROM_FINGER_PT
                },
            ];
            let ring = |s: Shape, at, r: f32| {
                let mut pts = widgets::circle(at, r);
                pts.extend(pts.first().copied());
                s.stroke(pts.clone(), 4.0, Color::BLACK.alpha(0.55))
                    .stroke(pts, 2.0, Color::WHITE)
            };
            let mut s = Shape::new();
            if let Some(colors) = fill {
                s = colors.fill_a_disc(s, disc, LOUPE_RADIUS_PT);
            }
            let s = ring(s, disc, LOUPE_RADIUS_PT);
            ring(s, [x, y], 5.0)
        })
        .transition(Transition::none())
        .a11y_hidden()
}

pub(crate) fn scene(s: &mut State) {
    let Some(id) = s.session.doc.pending().map(|p| p.id()) else {
        return;
    };
    arm(s, id, Pick::Hook);
    let (Some(eng), Some(map)) = (s.engine.cloned(), mapping(s, id)) else {
        return;
    };
    let Some(rec) = s.session.doc.rec_with(id, eng.registry()) else {
        return;
    };
    let pos = Pt::new(0.5, 0.5);
    let rgb = sample_color(
        &eng,
        rec,
        InputInItsFrame(id),
        pos,
        s.fit_room(),
        false,
        NEVER_STALE,
    )
    .ok();
    if let Some(a) = &mut s.eyedropper.armed {
        a.sample = Some(Sample {
            map,
            at_stage_pt: StagePt::new(185.0, 270.0),
            frame_pos: Some(pos),
            rgb,
            dirty: false,
            previewed: None,
            is_lifted: false,
        });
    }
}

#[cfg(test)]
mod tests;

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) const INPUT: &str = "eyedropper-input";
    pub(crate) const LOUPE: &str = "eyedropper-loupe";
    pub(crate) const HOOK_PICK: &str = "#pick";

    pub(crate) fn button(id: InstanceId, pick: &str) -> String {
        format!("eyedropper-{}-{pick}", id.number())
    }

    pub(crate) fn face(button: &str) -> String {
        format!("{button}-face")
    }
}
