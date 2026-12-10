use crate::masks::{self, Mapping, OverlayImage, full};
use crate::{
    Ctl, PREVIEW_LONG_EDGE, PanelView, Quality, Seg, StageLayout, State, ToastKind, current_value,
    guard, history, input_record, panel_view, set_param, set_param_value, widgets,
};
use prism_core::Engine;
use prism_core::color::{Cct, Chromaticity, Primaries, WorkingSpace, bradford, rgb_matrix};
use prism_core::edit::{EditRecord, InstanceId};
use prism_core::engine::RenderRequest;
use prism_core::geom::{Mat3, Pt, Rect};
use prism_core::params::{ParamKind, ParamValue, RangeVal};
use prism_core::tool::ToolId;
use rune::tok;
use rune::{Color, Drag, El, Latest, Phase, Shape, Transition, Tx, Waker, el};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const LUMINANCE_RANGE: &str = "builtin.mask.luminance";
const PICK_SQUARE_SIDE_PREVIEW_PX: f32 = 3.0;
const LOUPE_RADIUS_PT: f32 = 24.0;
const LOUPE_OFFSET_FROM_FINGER_PT: f32 = 64.0;
const NEUTRAL_MIN_WORKING_LINEAR: f32 = 0.004;
const NEUTRAL_MAX_WORKING_LINEAR: f32 = 0.95;
const MIN_SECS_BETWEEN_PREVIEW_STARTS: f64 = 0.1;
const BUTTON_TOUCH_AREA_PT: f32 = 48.0;
const NEUTRAL_MAX_REC709_LINEAR: f32 = 0.99;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pick {
    Param(Vec<Seg>),
    Neutral,
}

#[derive(Default)]
pub(crate) struct Eyedropper {
    armed: Option<Armed>,
    req: Latest<(Job, Result<[f32; 3], String>)>,
    preview_req: Latest<(PreviewJob, Result<OverlayImage, String>)>,
    last_preview_start_clock: Option<f64>,
    #[cfg(test)]
    pub(crate) previews: usize,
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
    at_stage_pt: [f32; 2],
    frame_pos: Option<Pt>,
    rgb: Option<[f32; 3]>,
    dirty: bool,
    previewed: Option<[i32; 3]>,
}

struct Job {
    epoch: u64,
    open_gen: u64,
    id: InstanceId,
    tool: ToolId,
    pick: Option<Pick>,
}

struct PreviewJob {
    epoch: u64,
    open_gen: u64,
    edit_rev: u64,
    mask: InstanceId,
}

fn samples(tool: &ToolId, kind: &ParamKind) -> bool {
    match kind {
        ParamKind::Color { picker, .. } => *picker,
        ParamKind::Range { .. } => tool.0 == LUMINANCE_RANGE,
        _ => false,
    }
}

pub(crate) fn set_waker(s: &mut State, waker: Waker) {
    s.eyedropper.req.set_waker(waker.clone());
    s.eyedropper.preview_req.set_waker(waker);
}

fn armed(s: &State) -> Option<&Armed> {
    let a = s.eyedropper.armed.as_ref()?;
    let open = match panel_view(s) {
        PanelView::Tool(id) | PanelView::Layer(id) => id,
        _ => return None,
    };
    (a.id == open && s.find_instance(open)?.tool == a.tool).then_some(a)
}

fn is_armed(s: &State, id: InstanceId, pick: &Pick) -> bool {
    armed(s).is_some_and(|a| a.id == id && a.pick == *pick)
}

pub(crate) fn any_armed(s: &State) -> bool {
    armed(s).is_some()
}

pub(crate) fn arm(s: &mut State, id: InstanceId, pick: Pick) {
    let Some(tool) = s.find_instance(id).map(|i| i.tool.clone()) else {
        return;
    };
    s.clear_photo_tap();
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

#[cfg(test)]
pub(crate) fn is_busy(s: &State) -> bool {
    s.eyedropper.req.is_pending() || s.eyedropper.preview_req.is_pending()
}

fn drag(s: &mut State, d: &mut Drag, aspect: f32, tx: &mut Tx) {
    tx.instant();
    let img = s.zoom.image_rect(d.w, d.h, aspect);
    let at = [d.x, d.y];
    if d.phase == Phase::Down {
        s.clear_photo_tap();
        let map = armed(s).map(|a| a.id).and_then(|id| mapping(s, id));
        if let (Some(a), Some(map)) = (&mut s.eyedropper.armed, map) {
            a.sample = Some(Sample {
                map,
                at_stage_pt: at,
                frame_pos: None,
                rgb: None,
                dirty: false,
                previewed: None,
            });
        }
    }
    let Some(eng) = s.engine.clone() else { return };
    let Some(a) = &mut s.eyedropper.armed else {
        return;
    };
    let Some(sample) = &mut a.sample else { return };
    let inside =
        (img[0]..=img[0] + img[2]).contains(&at[0]) && (img[1]..=img[1] + img[3]).contains(&at[1]);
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
    a.sample = None;
    s.eyedropper.preview_req.cancel();
    if let Some(pos) = pos
        && let Some(a) = s.eyedropper.armed.take()
    {
        if !masks::overlay_follows(s) {
            masks::clear_preview(s);
        }
        request(s, a.id, pos, Some(a.pick));
    } else {
        masks::clear_preview(s);
    }
}

fn mapping(s: &State, id: InstanceId) -> Option<Mapping> {
    Mapping::new(
        s.engine.as_ref()?,
        s.rec.as_ref()?,
        s.find_instance(id)?,
        s.pending_place(id),
    )
}

fn request(s: &mut State, id: InstanceId, pos: Pt, pick: Option<Pick>) {
    let (Some(eng), Some(rec)) = (s.engine.clone(), &s.rec) else {
        return;
    };
    let Some(inst) = s.find_instance(id).filter(|_| !s.open_in_flight) else {
        return;
    };
    let prefix = input_record(rec, inst, s.pending_place(id));
    let (lock, epochs, open_gens) = (
        s.render_lock.clone(),
        s.eyedropper.epoch.clone(),
        s.open_gen.clone(),
    );
    let job = Job {
        epoch: epochs.load(Ordering::SeqCst),
        open_gen: open_gens.load(Ordering::SeqCst),
        id,
        tool: inst.tool.clone(),
        pick,
    };
    let binned = s.needs_full_proxy;
    s.eyedropper.req.request((), move |_| {
        let (epoch, open_gen) = (job.epoch, job.open_gen);
        let rgb = guard(
            move || {
                let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                if epochs.load(Ordering::SeqCst) != epoch
                    || open_gens.load(Ordering::SeqCst) != open_gen
                {
                    return Err("superseded".into());
                }
                sample_color(&eng, &prefix, pos, binned)
            },
            |e| e,
        );
        (job, rgb)
    });
}

fn sample_color(eng: &Engine, rec: &EditRecord, pos: Pt, binned: bool) -> Result<[f32; 3], String> {
    let err = |e: prism_core::engine::EngineError| e.to_string();
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(err)?;
    let long = eng.source_size(rec).map_err(err)?.long_edge().max(1) as f32;
    let scale = (PREVIEW_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0);
    let side = PICK_SQUARE_SIDE_PREVIEW_PX / (long * scale);
    let corner = |p: f32, len: u32| {
        let max = (len as f32 / long - side).max(0.0);
        (p - side * 0.5).clamp(0.0, max)
    };
    let min = Pt::new(corner(pos.x, frame.w), corner(pos.y, frame.h));
    let mut req = RenderRequest {
        roi: Some(Rect::new(min, Pt::new(min.x + side, min.y + side))),
        ..RenderRequest::full(scale).develop_at(scale)
    };
    if binned {
        req = req.binned();
    }
    let (px, _) = eng.render_pixels(rec, req).map_err(err)?;
    let n = px.data.len().max(1) as f32;
    let mut rgb = [0.0; 3];
    for p in &px.data {
        for c in 0..3 {
            rgb[c] += p[c] / n;
        }
    }
    Ok(rgb)
}

pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    if s.eyedropper.armed.is_some() && armed(s).is_none() {
        s.eyedropper.armed = None;
        changed = true;
    }
    if let Some((job, rgb)) = s.eyedropper.req.take()
        && job.epoch == s.eyedropper.epoch.load(Ordering::SeqCst)
        && job.open_gen == s.open_gen.load(Ordering::SeqCst)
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
                return true;
            }
            (Err(e), Some(_)) => s.show_toast(format!("Could not pick: {e}"), ToastKind::Error),
            (Err(_), None) => {}
        }
    }
    changed |= poll_preview(s, tx);
    if !s.eyedropper.req.is_pending()
        && let Some(a) = &mut s.eyedropper.armed
        && let Some(sample) = &mut a.sample
        && std::mem::take(&mut sample.dirty)
        && let Some(pos) = sample.frame_pos
    {
        let id = a.id;
        request(s, id, pos, None);
    }
    changed
}

fn poll_preview(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    let sampling = armed(s).is_some_and(|a| a.sample.is_some());
    if let Some((job, img)) = s.eyedropper.preview_req.take() {
        let current = sampling
            && job.epoch == s.eyedropper.epoch.load(Ordering::SeqCst)
            && job.open_gen == s.open_gen.load(Ordering::SeqCst)
            && job.edit_rev == s.edit_rev;
        match img {
            Ok(img) if current => {
                masks::show_preview(s, job.mask, img);
                changed = true;
            }
            Err(_) if s.gpu_lost() => {
                s.engine_lost();
                return true;
            }
            _ => {
                if let Some(sample) = s.eyedropper.armed.as_mut().and_then(|a| a.sample.as_mut()) {
                    sample.previewed = None;
                }
            }
        }
    }
    if !sampling && !s.eyedropper.req.is_pending() && masks::preview_rev(s) == Some(s.edit_rev) {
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
    let (Some(eng), Some(rec)) = (s.engine.clone(), &s.rec) else {
        return false;
    };
    let Some(a) = armed(s) else { return false };
    let (Pick::Param(path), Some(sample)) = (&a.pick, &a.sample) else {
        return false;
    };
    let (Some(rgb), Some(_)) = (sample.rgb, sample.frame_pos) else {
        return false;
    };
    let Some(mask) = masks::preview_mask(s, a.id).filter(|_| !s.open_in_flight) else {
        return false;
    };
    let Some(current) = current_value(s, a.id, path) else {
        return false;
    };
    let Some(value) = picked(current, &rec.working, rgb) else {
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
        tx.wake_after(std::time::Duration::from_secs_f64(MIN_SECS_BETWEEN_PREVIEW_STARTS - since));
        return false;
    }
    let (id, schema) = (a.id, crate::split_path(path).0);
    let mut rec = rec.clone();
    let (lock, epochs, open_gens) = (
        s.render_lock.clone(),
        s.eyedropper.epoch.clone(),
        s.open_gen.clone(),
    );
    let job = PreviewJob {
        epoch: epochs.load(Ordering::SeqCst),
        open_gen: open_gens.load(Ordering::SeqCst),
        edit_rev: s.edit_rev,
        mask,
    };
    if let Some(sample) = s.eyedropper.armed.as_mut().and_then(|a| a.sample.as_mut()) {
        sample.previewed = key;
    }
    s.eyedropper.last_preview_start_clock = Some(s.clock);
    #[cfg(test)]
    {
        s.eyedropper.previews += 1;
    }
    let binned = s.needs_full_proxy;
    s.eyedropper.preview_req.request((), move |_| {
        let (epoch, open_gen) = (job.epoch, job.open_gen);
        let img = guard(
            move || {
                let stale = || {
                    epochs.load(Ordering::SeqCst) != epoch
                        || open_gens.load(Ordering::SeqCst) != open_gen
                };
                if stale() {
                    return Err("superseded".into());
                }
                eng.set_param(&mut rec, id, &schema, value)
                    .map_err(|e| e.to_string())?;
                let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                if stale() {
                    return Err("superseded".into());
                }
                masks::render_preview(&eng, &rec, mask, binned)
            },
            |e| e,
        );
        (job, img)
    });
    false
}

fn picked(current: &ParamValue, working: &WorkingSpace, rgb: [f32; 3]) -> Option<ParamValue> {
    match current {
        ParamValue::Color(_) => Some(ParamValue::Color(rgb)),
        ParamValue::Range(r) => Some(ParamValue::Range(centred(*r, tone(working, rgb)))),
        _ => None,
    }
}

fn apply(s: &mut State, id: InstanceId, tool: &ToolId, pick: &Pick, rgb: [f32; 3]) {
    let (Some(rec), Some(eng)) = (&s.rec, s.engine.clone()) else {
        return;
    };
    let (working, is_raw) = (rec.working, rec.raw.is_some());
    match s.find_instance(id) {
        Some(i) if i.tool == *tool => {
            if !i.enabled {
                s.show_toast("This is turned off", ToastKind::Info);
                return;
            }
        }
        _ => return,
    }
    history::gesture_settled(s);
    if s.history.in_gesture() {
        return;
    }
    match pick {
        Pick::Param(path) => {
            let Some(value) = current_value(s, id, path).and_then(|v| picked(v, &working, rgb))
            else {
                return;
            };
            set_param_value(s, id, path, value, Quality::Final);
        }
        Pick::Neutral => {
            let range = |key: &str| {
                let spec = eng
                    .registry()
                    .tool(tool)?
                    .params
                    .iter()
                    .find(|p| p.key == key)?;
                match spec.kind {
                    ParamKind::Float { min, max, .. } => Some((min, max)),
                    _ => None,
                }
            };
            let (Some(temps), Some(tints)) = (range("temperature"), range("tint")) else {
                return;
            };
            let max = rgb[0].max(rgb[1]).max(rgb[2]);
            let problem = if max < NEUTRAL_MIN_WORKING_LINEAR {
                Some("Too dark to pick")
            } else if max > NEUTRAL_MAX_WORKING_LINEAR || (!is_raw && max_709(&working, rgb) > NEUTRAL_MAX_REC709_LINEAR) {
                Some("Too bright to pick")
            } else {
                None
            };
            if let Some(msg) = problem {
                s.show_toast(msg, ToastKind::Info);
                return;
            }
            let (Some(ctx), Some(def)) = (s.instance_ctx(id), eng.registry().tool(tool)) else {
                return;
            };
            let (kelvin, tint) = crate::white_balance::as_shot(def, &ctx);
            let as_shot = Cct {
                kelvin: kelvin.into(),
                tint: tint.into(),
            }
            .xy();
            let Some((temp, tint)) = neutral_light(&working, rgb, as_shot, temps, tints) else {
                s.show_toast("That color can't be made neutral", ToastKind::Info);
                return;
            };
            let key = |k: &str| [Seg::Key(k.into())];
            set_param(s, id, &key("temperature"), temp, Quality::Interactive);
            set_param(s, id, &key("tint"), tint, Quality::Final);
        }
    }
}

fn max_709(working: &WorkingSpace, rgb: [f32; 3]) -> f32 {
    let c = rgb_matrix(&working.primaries, &Primaries::REC709).apply(rgb.map(f64::from));
    c.into_iter().fold(0.0, f64::max) as f32
}

fn tone(working: &WorkingSpace, rgb: [f32; 3]) -> f32 {
    let y = working.to_xyz().0[1];
    let luma: f32 = (0..3).map(|c| y[c] as f32 * rgb[c]).sum();
    widgets::encode_srgb_channel(luma.clamp(0.0, 1.0))
}

fn centred(r: RangeVal, mid: f32) -> RangeVal {
    let half = (r.hi - r.lo) * 0.5;
    let lo = (mid - half).min(1.0 - 2.0 * half).max(0.0);
    RangeVal {
        lo,
        hi: (lo + 2.0 * half).min(1.0),
        ..r
    }
}

fn neutral_light(
    working: &WorkingSpace,
    rgb: [f32; 3],
    as_shot: Chromaticity,
    temps: (f32, f32),
    tints: (f32, f32),
) -> Option<(f32, f32)> {
    let xyz = working.to_xyz().apply(rgb.map(f64::from));
    let light = bradford(working.primaries.white, as_shot).apply(xyz);
    let sum: f64 = light.iter().sum();
    if light.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return None;
    }
    let xy = Chromaticity::new(light[0] / sum, light[1] / sum);
    let c = Cct::from_xy_within(xy, (temps.0.into(), temps.1.into()))?;
    Some((c.kelvin as f32, (c.tint as f32).clamp(tints.0, tints.1)))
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
    let key = format!("eyedropper-{}-{key}", id.0);
    let (w, h, radius, icon) = match size {
        Size::Row => (48.0, 48.0, 12.0, 19.0),
        Size::Label => (36.0, 26.0, 8.0, 15.0),
    };
    let accent = tok::accent(0, true);
    let face = el()
        .key(format!("{key}-face"))
        .size(w, h)
        .radius(radius)
        .center()
        .fill(if active { accent } else { t.control_off })
        .border(1.0, if active { accent } else { t.card_border })
        .a11y_hidden()
        .child(crate::icon(s, "ui:pipette", icon));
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
        path: &[Seg],
        size: Size,
    ) -> Option<El> {
        let s = self.state;
        let tool = &s.find_instance(self.id)?.tool;
        samples(tool, kind).then(|| {
            let pick = Pick::Param(path.to_vec());
            let label = format!("Pick {label} from the photo");
            button(s, self.id, &crate::seg_path(path), &label, pick, size)
        })
    }

    pub(crate) fn neutral_eyedropper(&self, path: &[Seg]) -> Option<El> {
        let s = self.state;
        let at_temp = matches!(path, [Seg::Key(k)] if k == "temperature");
        (at_temp && crate::white_balance::is_white_balance(&s.find_instance(self.id)?.tool)).then(
            || {
                button(
                    s,
                    self.id,
                    "neutral",
                    "Pick a neutral from the photo",
                    Pick::Neutral,
                    Size::Label,
                )
            },
        )
    }
}

pub(crate) fn input(s: &State, lay: &StageLayout) -> Option<El> {
    let a = armed(s)?;
    if s.base_crop_view != crate::crop_view(s) {
        return None;
    }
    let aspect = lay.aspect;
    let mut input = full(el().key("eyedropper-input"))
        .a11y_hidden()
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| drag(s, d, aspect, tx));
    if let (Some(sample), Some(rec)) = (&a.sample, &s.rec)
        && sample.frame_pos.is_some()
    {
        input = input.child(loupe(sample, &rec.working));
    }
    Some(input)
}

fn loupe(sample: &Sample, working: &WorkingSpace) -> El {
    let fill = sample.rgb.map(|rgb| {
        let m: Mat3 = rgb_matrix(&working.primaries, &Primaries::REC709);
        let c = m
            .apply(rgb.map(f64::from))
            .map(|v| v.clamp(0.0, 1.0) as f32);
        Color {
            r: c[0],
            g: c[1],
            b: c[2],
            a: 1.0,
        }
    });
    let [x, y] = sample.at_stage_pt;
    let up = y > LOUPE_OFFSET_FROM_FINGER_PT + LOUPE_RADIUS_PT;
    full(el().key("eyedropper-loupe"))
        .shape_with(move |_, _| {
            let disc = [x, if up { y - LOUPE_OFFSET_FROM_FINGER_PT } else { y + LOUPE_OFFSET_FROM_FINGER_PT }];
            let ring = |s: Shape, at, r: f32| {
                let mut pts = widgets::circle(at, r);
                pts.extend(pts.first().copied());
                s.stroke(pts.clone(), 4.0, Color::BLACK.alpha(0.55))
                    .stroke(pts, 2.0, Color::WHITE)
            };
            let mut s = Shape::new();
            if let Some(c) = fill {
                s = s.fill(widgets::circle(disc, LOUPE_RADIUS_PT), c);
            }
            let s = ring(s, disc, LOUPE_RADIUS_PT);
            ring(s, [x, y], 5.0)
        })
        .transition(Transition::none())
        .a11y_hidden()
}

pub(crate) fn scene(s: &mut State) {
    let Some(id) = s.pending.as_ref().map(|p| p.id) else {
        return;
    };
    arm(s, id, Pick::Neutral);
    let (Some(eng), Some(map), Some(rec)) = (s.engine.clone(), mapping(s, id), &s.rec) else {
        return;
    };
    let Some(inst) = s.find_instance(id) else {
        return;
    };
    let input = input_record(rec, inst, s.pending_place(id));
    let pos = Pt::new(0.5, 0.5);
    let rgb = sample_color(&eng, &input, pos, false).ok();
    if let Some(a) = &mut s.eyedropper.armed {
        a.sample = Some(Sample {
            map,
            at_stage_pt: [185.0, 270.0],
            frame_pos: Some(pos),
            rgb,
            dirty: false,
            previewed: None,
        });
    }
}

#[cfg(test)]
#[path = "eyedropper_tests.rs"]
mod tests;
