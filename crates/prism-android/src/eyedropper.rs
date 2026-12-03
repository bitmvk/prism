//! The eyedropper: a button on every control that takes a color or tone from the photo. While
//! it is armed, one finger on the photo moves a sample point and lifting it picks; two fingers
//! still zoom and pan. A pick reads the input of its instance (what the stack below it, or the
//! mask it is in, hands it), so it holds whatever the tool does with the picked value.
//!
//! On a mask layer, while the finger is down the mask's red overlay previews what a pick at
//! the sample point would make of the mask, even with the overlay turned off: a rough render
//! of the record with the candidate value, one at a time for the newest sample and at most one
//! start per [`PREVIEW_INTERVAL`], skipping candidates that round to one already shown. The
//! real overlay replaces it once the pick lands. Nothing is written until the finger lifts.

use crate::masks::{self, Mapping, OverlayImage, full};
use crate::{
    Ctl, PREVIEW_LONG_EDGE, PanelView, Quality, Seg, StageLayout, State, ToastKind, current_value,
    guard, history, input_record, panel_view, set_param, set_param_value, widgets,
};
use prism_core::Engine;
use prism_core::color::{Chromaticity, Primaries, WorkingSpace, bradford, cct_to_xy, rgb_matrix};
use prism_core::edit::{EditRecord, InstanceId};
use prism_core::engine::RenderRequest;
use prism_core::geom::{Mat3, Pt, Rect};
use prism_core::params::{ParamKind, ParamValue, RangeVal};
use prism_core::tool::{ToolDef, ToolId};
use rune::tok;
use rune::{Color, Drag, El, Latest, Phase, Shape, Transition, Tx, Waker, el};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const WHITE_BALANCE: &str = "builtin.white_balance";
const LUMINANCE_RANGE: &str = "builtin.mask.luminance";
/// Side of the square a pick averages, in preview pixels.
const PICK_PX: f32 = 3.0;
/// The loupe's radius and its distance from the finger, in points.
const LOUPE_R: f32 = 24.0;
const LOUPE_GAP: f32 = 64.0;
/// What the brightest channel of a neutral sample must lie within (working-space linear) to
/// tell its cast.
const NEUTRAL_MIN: f32 = 0.004;
const NEUTRAL_MAX: f32 = 0.95;
/// Least time (seconds) between the starts of two pick previews: each renders a range layer's
/// whole analysis mask.
const PREVIEW_INTERVAL: f64 = 0.1;
/// The same top in linear Rec.709, where a channel of a non-raw photo clips: in the wider
/// working space a clipped channel can read well below 1.
const NEUTRAL_MAX_709: f32 = 0.99;

/// What a pick sets.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pick {
    /// A color parameter, or the middle of a range of tones.
    Param(Vec<Seg>),
    /// White Balance's Temp and Tint, so that the picked color becomes neutral.
    Neutral,
}

/// The eyedropper's state, inside [`State`].
#[derive(Default)]
pub(crate) struct Eyedropper {
    armed: Option<Armed>,
    req: Latest<(Job, Result<[f32; 3], String>)>,
    /// The mask overlay a pick at the sample point would leave.
    preview_req: Latest<(PreviewJob, Result<OverlayImage, String>)>,
    /// The poll clock when the last preview started.
    preview_at: Option<f64>,
    /// Previews started, for tests.
    #[cfg(test)]
    pub(crate) previews: usize,
    /// Raised whenever answers still in flight stop being wanted.
    epoch: Arc<AtomicU64>,
}

struct Armed {
    id: InstanceId,
    tool: ToolId,
    pick: Pick,
    sample: Option<Sample>,
}

/// The sample point under the finger.
struct Sample {
    map: Mapping,
    /// In stage points.
    at: [f32; 2],
    /// In the frame the instance sees; `None` off the photo.
    pos: Option<Pt>,
    rgb: Option<[f32; 3]>,
    /// The point moved since the last request.
    dirty: bool,
    /// The [`preview_key`] of the last preview requested, or of the current value when the
    /// overlay shows it already.
    previewed: Option<[i32; 3]>,
}

/// What a request was for.
struct Job {
    epoch: u64,
    open_gen: u64,
    id: InstanceId,
    tool: ToolId,
    /// The value to set; `None` while the finger is still down.
    pick: Option<Pick>,
}

/// What a preview request was for.
struct PreviewJob {
    epoch: u64,
    open_gen: u64,
    edit_rev: u64,
    mask: InstanceId,
}

/// Whether a parameter of `tool` takes a color or tone from the photo.
fn samples(tool: &ToolId, kind: &ParamKind) -> bool {
    match kind {
        ParamKind::Color { picker, .. } => *picker,
        ParamKind::Range { .. } => tool.0 == LUMINANCE_RANGE,
        _ => false,
    }
}

/// The first parameter of `def` that takes a color or tone from the photo.
pub(crate) fn first_pick(def: &ToolDef) -> Option<Pick> {
    let spec = def
        .params
        .iter()
        .find(|p| !p.hidden && samples(&def.id, &p.kind))?;
    Some(Pick::Param(vec![Seg::Key(spec.key.clone())]))
}

// ── arming ──────────────────────────────────────────────────────────

pub(crate) fn set_waker(s: &mut State, waker: Waker) {
    s.eyedropper.req.set_waker(waker.clone());
    s.eyedropper.preview_req.set_waker(waker);
}

/// The armed eyedropper, while the panel of its instance is open.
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

/// Puts the eyedropper away; whether it was armed.
pub(crate) fn disarm(s: &mut State) -> bool {
    let was = armed(s).is_some();
    s.eyedropper.armed = None;
    was
}

/// Makes every answer in flight stale and puts the eyedropper's sample point away.
pub(crate) fn drop_answers(s: &mut State) {
    s.eyedropper.epoch.fetch_add(1, Ordering::SeqCst);
    s.eyedropper.req.cancel();
    s.eyedropper.preview_req.cancel();
    masks::clear_preview(s);
    if let Some(a) = &mut s.eyedropper.armed {
        a.sample = None;
    }
}

/// A pick's answer, or its preview, is still on its way.
#[cfg(test)]
pub(crate) fn is_busy(s: &State) -> bool {
    s.eyedropper.req.is_pending() || s.eyedropper.preview_req.is_pending()
}

// ── the photo ───────────────────────────────────────────────────────

/// One finger on the photo while armed.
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
                at,
                pos: None,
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
    sample.at = at;
    sample.pos = sample.map.to_tool(&eng, at, img).filter(|_| inside);
    sample.dirty = true;
    if d.phase != Phase::Up {
        // Off the photo there is nothing to preview; back on it, the same color shows again.
        if sample.pos.is_none() {
            sample.previewed = None;
            s.eyedropper.preview_req.cancel();
            masks::clear_preview(s);
        }
        tx.wake_after(std::time::Duration::ZERO);
        return;
    }
    // A second finger cancels the sample, and off the photo there is nothing to pick: the
    // eyedropper stays armed.
    let pos = sample.pos.filter(|_| !d.cancelled());
    a.sample = None;
    // A preview still on its way is for a point the finger has left.
    s.eyedropper.preview_req.cancel();
    if let Some(pos) = pos
        && let Some(a) = s.eyedropper.armed.take()
    {
        // The preview stays up until the pick's own overlay replaces it; with the overlay off
        // none will come.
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

/// Reads the color at `pos` on a worker, from a small render of what the instance sees.
fn request(s: &mut State, id: InstanceId, pos: Pt, pick: Option<Pick>) {
    let (Some(eng), Some(rec)) = (s.engine.clone(), &s.rec) else {
        return;
    };
    let Some(inst) = s.find_instance(id).filter(|_| !s.open_in_flight) else {
        return;
    };
    let prefix = input_record(&eng, rec, inst, s.pending_place(id));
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

/// The average working-space color of a few preview pixels around `pos` in `rec`'s output.
fn sample_color(eng: &Engine, rec: &EditRecord, pos: Pt, binned: bool) -> Result<[f32; 3], String> {
    let err = |e: prism_core::engine::EngineError| e.to_string();
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(err)?;
    let long = eng.source_size(rec).map_err(err)?.long_edge().max(1) as f32;
    let scale = (PREVIEW_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0);
    // The sample square, kept inside the frame.
    let side = PICK_PX / (long * scale);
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

/// The eyedropper's share of `poll`; true when the view must be rebuilt.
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
            // Only the loupe's color; the pick itself reports.
            (Err(_), None) => {}
        }
    }
    changed |= poll_preview(s, tx);
    // One sample at a time: each answer lands and the next request is for the newest point.
    if !s.eyedropper.req.is_pending()
        && let Some(a) = &mut s.eyedropper.armed
        && let Some(sample) = &mut a.sample
        && std::mem::take(&mut sample.dirty)
        && let Some(pos) = sample.pos
    {
        let id = a.id;
        request(s, id, pos, None);
    }
    changed
}

// ── previewing a pick on a mask ─────────────────────────────────────

/// Lands a pick's mask preview and asks for the next; true when the view must be rebuilt.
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
            // The preview is an aid: without it the overlay shows the mask as it is. What it
            // was for may be asked again.
            _ => {
                if let Some(sample) = s.eyedropper.armed.as_mut().and_then(|a| a.sample.as_mut()) {
                    sample.previewed = None;
                }
            }
        }
    }
    // With no finger down and no pick on its way, a preview is only left behind when the pick
    // changed nothing (otherwise the new overlay replaces it).
    if !sampling && !s.eyedropper.req.is_pending() && masks::preview_rev(s) == Some(s.edit_rev) {
        masks::clear_preview(s);
        changed = true;
    }
    if !s.eyedropper.preview_req.is_pending() {
        changed |= request_preview(s, tx);
    }
    changed
}

/// What a candidate rounds to for telling previews apart: a color as 8-bit sRGB, a range's
/// ends and feather in hundredths.
fn preview_key(v: &ParamValue) -> Option<[i32; 3]> {
    let q = |x: f32, n: f32| (x * n).round() as i32;
    match v {
        ParamValue::Color(c) => Some(c.map(|x| q(widgets::encode_srgb_channel(x), 255.0))),
        ParamValue::Range(r) => Some([q(r.lo, 100.0), q(r.hi, 100.0), q(r.feather, 100.0)]),
        _ => None,
    }
}

/// Renders the mask as a pick of the sample's color would leave it, when the armed instance is
/// a layer of the open mask and that color is new; true when the view must be rebuilt.
fn request_preview(s: &mut State, tx: &mut Tx) -> bool {
    let (Some(eng), Some(rec)) = (s.engine.clone(), &s.rec) else {
        return false;
    };
    let Some(a) = armed(s) else { return false };
    let (Pick::Param(path), Some(sample)) = (&a.pick, &a.sample) else {
        return false;
    };
    let (Some(rgb), Some(_)) = (sample.rgb, sample.pos) else {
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
    // A pick that changes nothing: the mask's own overlay is the preview, when it is on.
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
        .preview_at
        .map_or(f64::INFINITY, |t| s.clock - t);
    if since < PREVIEW_INTERVAL {
        tx.wake_after(std::time::Duration::from_secs_f64(PREVIEW_INTERVAL - since));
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
    s.eyedropper.preview_at = Some(s.clock);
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

// ── applying a pick ─────────────────────────────────────────────────

/// The value a pick of `rgb` writes over `current`: the color itself, or the range moved to
/// its tone.
fn picked(current: &ParamValue, working: &WorkingSpace, rgb: [f32; 3]) -> Option<ParamValue> {
    match current {
        ParamValue::Color(_) => Some(ParamValue::Color(rgb)),
        ParamValue::Range(r) => Some(ParamValue::Range(centred(*r, tone(working, rgb)))),
        _ => None,
    }
}

/// Writes a pick, unless its instance is gone.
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
    // A pick is its own undo step: it ends a gesture that went quiet, and yields to a live one.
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
            let problem = if max < NEUTRAL_MIN {
                Some("Too dark to pick")
            } else if max > NEUTRAL_MAX || (!is_raw && max_709(&working, rgb) > NEUTRAL_MAX_709) {
                Some("Too bright to pick")
            } else {
                None
            };
            if let Some(msg) = problem {
                s.show_toast(msg, ToastKind::Info);
                return;
            }
            let Some((temp, tint)) = neutral_light(&working, rgb, temps, tints) else {
                s.show_toast("That color can't be made neutral", ToastKind::Info);
                return;
            };
            // One gesture of two writes: one undo step.
            let key = |k: &str| [Seg::Key(k.into())];
            set_param(s, id, &key("temperature"), temp, Quality::Interactive);
            set_param(s, id, &key("tint"), tint, Quality::Final);
        }
    }
}

/// The brightest channel of `rgb` in linear Rec.709.
fn max_709(working: &WorkingSpace, rgb: [f32; 3]) -> f32 {
    let c = rgb_matrix(&working.primaries, &Primaries::REC709).apply(rgb.map(f64::from));
    c.into_iter().fold(0.0, f64::max) as f32
}

/// The tone a luminance range compares: the sRGB-encoded luminance.
fn tone(working: &WorkingSpace, rgb: [f32; 3]) -> f32 {
    let y = working.to_xyz().0[1];
    let luma: f32 = (0..3).map(|c| y[c] as f32 * rgb[c]).sum();
    widgets::encode_srgb_channel(luma.clamp(0.0, 1.0))
}

/// `r` around `mid`, as wide as it was: near black or white it moves over rather than shrinking.
fn centred(r: RangeVal, mid: f32) -> RangeVal {
    let half = (r.hi - r.lo) * 0.5;
    let lo = (mid - half).min(1.0 - 2.0 * half).max(0.0);
    RangeVal {
        lo,
        hi: (lo + 2.0 * half).min(1.0),
        ..r
    }
}

/// The scene light `(temperature, tint)` that White Balance must adapt from to make `rgb`
/// neutral, clamped to the parameter ranges. The tool scales the Bradford cone responses by
/// `neutral / light` (`shared/white_balance.wgsl`), so the light it needs has the responses of
/// `rgb` scaled by what the output white has over what `neutral` has; its chromaticity is then
/// looked up on [`cct_to_xy`]'s locus.
fn neutral_light(
    working: &WorkingSpace,
    rgb: [f32; 3],
    temps: (f32, f32),
    tints: (f32, f32),
) -> Option<(f32, f32)> {
    let xyz = working.to_xyz().apply(rgb.map(f64::from));
    // Bradford from the output white to `neutral`, applied to the sample: the light's XYZ.
    let light = bradford(working.primaries.white, cct_to_xy(6500.0, 0.0)).apply(xyz);
    let sum: f64 = light.iter().sum();
    if light.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return None;
    }
    let uv = |c: Chromaticity| {
        let d = -2.0 * c.x + 12.0 * c.y + 3.0;
        [4.0 * c.x / d, 6.0 * c.y / d]
    };
    let target = uv(Chromaticity::new(light[0] / sum, light[1] / sum));
    // Where the light lies from the locus at `t`: along it and to its magenta side.
    let offset = |t: f64| {
        let (a, b) = (uv(cct_to_xy(t, 0.0)), uv(cct_to_xy(t, 1.0)));
        // One unit of tint is 1e-4 along the normal.
        let n = [(b[0] - a[0]) / 1e-4, (b[1] - a[1]) / 1e-4];
        let d = [target[0] - a[0], target[1] - a[1]];
        (d[0] * n[1] - d[1] * n[0], d[0] * n[0] + d[1] * n[1])
    };
    let (mut lo, mut hi) = (f64::from(temps.0), f64::from(temps.1));
    for _ in 0..48 {
        let mid = (lo + hi) * 0.5;
        if offset(mid).0 > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let temp = (lo + hi) * 0.5;
    let tint = (offset(temp).1 / 1e-4) as f32;
    Some((
        (temp as f32).clamp(temps.0, temps.1),
        tint.clamp(tints.0, tints.1),
    ))
}

// ── view ────────────────────────────────────────────────────────────

/// How big an eyedropper button is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Size {
    /// A full 48 dp button, on the row that shows the value it sets.
    Row,
    /// A compact button beside the value in a control's 20 dp label line, which a full one
    /// would not fit (the track below it can't spare the width either). It keeps a 48 dp touch
    /// area around it.
    Label,
}

/// The button that arms the eyedropper for one control. Every eyedropper looks like a button
/// (a quiet filled background, the accent while armed), whatever its size.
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
    // The touch area: 48 dp square around the face, whatever its size.
    let hit = el()
        .key(key)
        .size(48.0, 48.0)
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
        // Negative margins keep the label line 20 dp high and the face where it sits.
        Size::Label => hit.mt(-14.0).mb(-14.0).ml(-6.0).mr(-6.0),
    }
}

impl Ctl<'_> {
    /// The eyedropper button of one parameter, when it takes a color or tone from the photo.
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

    /// White Balance's neutral picker, which sets Temp and Tint together: beside the Temp
    /// value.
    pub(crate) fn neutral_eyedropper(&self, path: &[Seg]) -> Option<El> {
        let s = self.state;
        let at_temp = matches!(path, [Seg::Key(k)] if k == "temperature");
        (at_temp && picks_neutral(&s.find_instance(self.id)?.tool)).then(|| {
            button(
                s,
                self.id,
                "neutral",
                "Pick a neutral from the photo",
                Pick::Neutral,
                Size::Label,
            )
        })
    }
}

/// Whether the tool has a neutral picker ([`Ctl::neutral_eyedropper`]).
fn picks_neutral(tool: &ToolId) -> bool {
    tool.0 == WHITE_BALANCE
}

/// While armed: the layer taking the photo's one-finger input, and the loupe over it.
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
        && sample.pos.is_some()
    {
        input = input.child(loupe(sample, &rec.working));
    }
    Some(input)
}

/// A ring at the sample point and a disc of its color above it (below it near the top edge).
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
    let [x, y] = sample.at;
    let up = y > LOUPE_GAP + LOUPE_R;
    full(el().key("eyedropper-loupe"))
        .shape_with(move |_, _| {
            let disc = [x, if up { y - LOUPE_GAP } else { y + LOUPE_GAP }];
            let ring = |s: Shape, at, r: f32| {
                let mut pts = widgets::circle(at, r);
                pts.extend(pts.first().copied());
                s.stroke(pts.clone(), 4.0, Color::BLACK.alpha(0.55))
                    .stroke(pts, 2.0, Color::WHITE)
            };
            let mut s = Shape::new();
            if let Some(c) = fill {
                s = s.fill(widgets::circle(disc, LOUPE_R), c);
            }
            let s = ring(s, disc, LOUPE_R);
            ring(s, [x, y], 5.0)
        })
        .transition(Transition::none())
        .a11y_hidden()
}

// ── development scene ───────────────────────────────────────────────

/// [`crate::scene_photo`]'s armed eyedropper, sampling the middle of the photo.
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
    let input = input_record(&eng, rec, inst, s.pending_place(id));
    let pos = Pt::new(0.5, 0.5);
    let rgb = sample_color(&eng, &input, pos, false).ok();
    if let Some(a) = &mut s.eyedropper.armed {
        a.sample = Some(Sample {
            map,
            at: [185.0, 270.0],
            pos: Some(pos),
            rgb,
            dirty: false,
            previewed: None,
        });
    }
}

#[cfg(test)]
#[path = "eyedropper_tests.rs"]
mod tests;
