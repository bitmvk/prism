//! Bakes in the editor: an instance's `bake` ([`prism_core::Engine::bake`]) runs on a
//! worker thread over a copy of the record, one bake at a time (a model holds a lot of
//! memory), and its blobs are written back ([`prism_core::edit::EditRecord::set_baked`]), so they are saved
//! with the edit like any other value.
//!
//! Every tool with a bake callback, Rust or Luau, bakes here, as its `bake` mode says
//! ([`BakeMode`]):
//! - auto: once it is in the record without a bake for its params, and again after they
//!   change: when the finger lifts, or after [`PAUSE`] of holding still mid-drag. Its answer
//!   takes no undo step of its own: undo goes back to the params with the blobs they had.
//! - manual: on its Bake button ([`status`]), which also shows that the params changed since
//!   the last bake. The answer is its own undo step. AI mask layers are manual tools with a
//!   panel and progress dialog of their own ([`crate::ai_masks`]).
//!
//! A new request supersedes the instance's earlier one: a queued one is replaced, and a
//! running one is cancelled ([`prism_core::tool::BakeCtx::cancel`], and a model run through
//! the model store) and its answer dropped. A failed bake changes nothing: the instance keeps
//! its last good bake and its panel shows why. An auto tool doesn't retry the params it
//! failed on.
//!
//! A tool may list the params its bake reads (`bake_params` in `tool.toml`,
//! [`ToolDef::bake_reads`]); then only their changes make a bake stale or start an auto
//! bake. Without the list any param change does. Each blob remembers the params it was baked
//! for ([`Bakes::baked_for`]); one from before this session (a reopened edit) counts as
//! current.

use crate::jobs::Jobs;
use crate::{Quality, State, ToastKind, tok, type_};
use prism_core::edit::{Instance, InstanceId};
use prism_core::params::{BlobRef, ParamKind, ParamValue};
use prism_core::tool::{BakeMode, Blob, ToolDef};
use rune::{El, Tx, Waker, col, el, row, text};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long a finger holds still mid-drag before an auto bake starts anyway.
pub(crate) const PAUSE: f64 = 0.4;

/// A bake asked for, and how its answer lands.
pub(crate) struct Ask {
    /// The key its run time is kept under, the next run's progress estimate
    /// ([`crate::app_data::AppData::model_secs`]).
    pub(crate) timing: String,
    /// Values set on the instance for the bake, written back with its blobs (an AI mask's
    /// model).
    pub(crate) set: Vec<(String, ParamValue)>,
    /// The answer is its own undo step (the user asked for it); else it lands quietly (auto).
    pub(crate) step: bool,
    /// A failure also shows as a toast starting with this ("Couldn't make the mask").
    pub(crate) toast: Option<&'static str>,
}

/// A bake queued or running.
pub(crate) struct Request {
    pub(crate) seq: u64,
    /// The params it bakes for ([`signature`]).
    sig: u64,
    /// `State::clock` when it was asked for.
    pub(crate) started: f64,
    /// How long the same bake took last time here (seconds): the progress estimate.
    pub(crate) expected: Option<f32>,
    token: Arc<AtomicBool>,
    pub(crate) ask: Ask,
}

/// Why an instance's last bake failed, and for which params.
pub(crate) struct Failure {
    sig: u64,
    pub(crate) message: String,
}

/// A finished bake, for request `seq` of instance `id`, on photo `open_gen`.
struct Landed {
    id: InstanceId,
    seq: u64,
    open_gen: u64,
    blobs: Result<Vec<(String, Blob)>, String>,
}

pub(crate) struct Bakes {
    jobs: Jobs<Landed>,
    /// Instances whose bake is queued or running, with their latest request: only its answer
    /// is taken.
    pub(crate) running: HashMap<InstanceId, Request>,
    next_seq: u64,
    /// Each instance's last failure, shown in its panel until it bakes again.
    pub(crate) errors: HashMap<InstanceId, Failure>,
    /// Auto bakes waiting for their params to settle: when they are due, and for which params.
    due: HashMap<InstanceId, (f64, u64)>,
    /// The params ([`signature`]s) each instance's blobs were baked for this session.
    baked_for: HashMap<(InstanceId, BlobRef), HashSet<u64>>,
    /// The photo (`State::open_gen`) the maps above are about.
    open_gen: u64,
    /// The record revision ([`State::edit_rev`]) last looked at for auto bakes.
    scanned: Option<u64>,
    /// Moves on whenever a bake starts, stops or fails: what the panels' bake rows show,
    /// besides the record ([`crate::tool_panel::RowsKey`]).
    pub(crate) rev: u64,
}

impl Bakes {
    pub(crate) fn new() -> Self {
        Self {
            jobs: Jobs::new("prism-bake", 1),
            running: HashMap::new(),
            next_seq: 0,
            errors: HashMap::new(),
            due: HashMap::new(),
            baked_for: HashMap::new(),
            open_gen: 0,
            scanned: None,
            rev: 0,
        }
    }

    pub(crate) fn set_waker(&self, waker: Waker) {
        self.jobs.set_waker(waker);
    }

    /// Instance `id`'s last bake failed, and it isn't baking again.
    pub(crate) fn failed(&self, id: InstanceId) -> Option<&str> {
        let f = self.errors.get(&id).filter(|_| !self.running.contains_key(&id))?;
        Some(&f.message)
    }

    /// Whether `inst`'s blobs are a bake of its current params ([`Freshness`]).
    pub(crate) fn freshness(&self, def: &ToolDef, inst: &Instance) -> Freshness {
        let refs: Vec<&BlobRef> = (def.params.iter())
            .filter(|p| matches!(p.kind, ParamKind::Blob))
            .filter_map(|p| match inst.params.value(&p.key) {
                Some(ParamValue::Blob(Some(r))) => Some(r),
                _ => None,
            })
            .collect();
        if refs.is_empty() {
            return Freshness::NotBaked;
        }
        let sig = signature(def, inst);
        let stale = refs.into_iter().any(|r| {
            (self.baked_for.get(&(inst.id, r.clone()))).is_some_and(|sigs| !sigs.contains(&sig))
        });
        if stale {
            Freshness::Stale
        } else {
            Freshness::Current
        }
    }
}

/// Whether an instance's blobs are a bake of its current params.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Freshness {
    /// None of its blob params is set: it renders as if they were empty.
    NotBaked,
    /// Baked for other params.
    Stale,
    /// Baked for these params, or before this session.
    Current,
}

/// What a bake of `inst` depends on, as far as the editor can tell: the values of the
/// params its tool `def` says the bake reads ([`ToolDef::bake_reads`], all by default), but
/// not the blobs (what a bake writes).
fn signature(def: &ToolDef, inst: &Instance) -> u64 {
    let p: BTreeMap<&String, &ParamValue> = (inst.params.0.iter())
        .filter(|(k, v)| !matches!(v, ParamValue::Blob(_)) && def.bake_reads(k))
        .collect();
    prism_core::util::hash_of(&p)
}

/// The key a tool's bake time is kept under.
fn timing(def: &ToolDef) -> String {
    format!("bake:{}", def.id)
}

/// Starts a bake of instance `id` (in the record) as `ask` says, superseding the one it has
/// queued or running. Returns the request's number; `None` without a photo or the instance.
pub(crate) fn start(s: &mut State, id: InstanceId, ask: Ask) -> Option<u64> {
    let (Some(eng), Some(mut rec)) = (s.engine.clone(), s.rec.clone()) else {
        return None;
    };
    let inst = rec.find_mut(id)?;
    for (k, v) in &ask.set {
        inst.params.set(k, v.clone());
    }
    let def = eng.registry().tool(&inst.tool)?;
    let sig = signature(def, inst);
    cancel(s, id);
    s.bakes.errors.remove(&id);
    s.bakes.due.remove(&id);
    s.bakes.next_seq += 1;
    let seq = s.bakes.next_seq;
    s.bakes.rev += 1;
    let token = Arc::new(AtomicBool::new(false));
    let store = s.ai.store.clone();
    let open_gen = s.open_gen.load(Ordering::SeqCst);
    let open_gens = s.open_gen.clone();
    s.bakes.running.insert(
        id,
        Request {
            seq,
            sig,
            started: s.clock,
            expected: s.app_data.model_secs(&ask.timing),
            token: token.clone(),
            ask,
        },
    );
    s.bakes.jobs.push_back(
        id.0.to_string(),
        Box::new(move || {
            // A model run through the store (an AI mask's, `prism.ml`'s) stops with it too.
            if let Some(store) = &store {
                store.set_cancel(token.clone());
            }
            // Cancelled while queued, or another photo opened (its record is gone).
            let blobs = if token.load(Ordering::SeqCst) {
                Err(prism_ml::MlError::Cancelled.to_string())
            } else if open_gens.load(Ordering::SeqCst) != open_gen {
                Ok(Vec::new())
            } else {
                eng.bake(&rec, id, token).map_err(|e| e.to_string())
            };
            Ok(Landed {
                id,
                seq,
                open_gen,
                blobs,
            })
        }),
    );
    Some(seq)
}

/// Bakes instance `id` now, as its Bake button does: its own undo step for a manual tool,
/// quietly for an auto one (Bake again after a failure). A pending instance (its panel
/// open, unchanged so far) joins the record first.
fn bake_now(s: &mut State, id: InstanceId) {
    if let Some(inst) = s.pending.clone().filter(|p| p.id == id) {
        let place = crate::stack::place(s);
        s.promote_pending(id);
        s.edit(Quality::Final, |rec| {
            rec.next_id = rec.next_id.max(id.0 + 1);
            place.insert(rec, inst);
        });
    }
    let (Some(eng), Some(rec)) = (&s.engine, &s.rec) else {
        return;
    };
    let Some(def) = rec.find(id).and_then(|i| eng.registry().tool(&i.tool)) else {
        return;
    };
    let ask = Ask {
        timing: timing(def),
        set: Vec::new(),
        step: def.bake_mode() == Some(BakeMode::Manual),
        toast: None,
    };
    start(s, id, ask);
}

/// Cancels instance `id`'s bake, queued or running: its answer is dropped when it lands.
/// True when it had one.
pub(crate) fn cancel(s: &mut State, id: InstanceId) -> bool {
    let Some(r) = s.bakes.running.remove(&id) else {
        return false;
    };
    s.bakes.rev += 1;
    match &s.ai.store {
        Some(store) => store.cancel(&r.token),
        None => r.token.store(true, Ordering::SeqCst),
    }
    true
}

/// Takes landed bakes and starts the auto bakes that are due. True when the view must be
/// rebuilt.
pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    let open_gen = s.open_gen.load(Ordering::SeqCst);
    if open_gen != s.bakes.open_gen {
        // Another photo: instance ids start over, and what was asked for the last one is moot.
        let ids: Vec<InstanceId> = s.bakes.running.keys().copied().collect();
        for id in ids {
            cancel(s, id);
        }
        let b = &mut s.bakes;
        b.errors.clear();
        b.due.clear();
        b.baked_for.clear();
        b.scanned = None;
        b.open_gen = open_gen;
        b.rev += 1;
    }
    for (key, r) in s.bakes.jobs.take_done() {
        changed = true;
        let Ok(id) = key.parse().map(InstanceId) else {
            continue;
        };
        // Jobs answers a panic as an error: it was for the latest request, if any.
        let b = r.unwrap_or_else(|e| Landed {
            id,
            seq: s.bakes.running.get(&id).map_or(0, |r| r.seq),
            open_gen,
            blobs: Err(e),
        });
        land(s, b);
    }
    changed |= schedule(s, tx);
    if !s.bakes.running.is_empty() {
        // Progress moves with the clock.
        tx.wake_after(Duration::from_millis(100));
        changed = true;
    }
    changed
}

/// Writes a landed bake back, if it is still wanted.
fn land(s: &mut State, b: Landed) {
    if s.bakes.running.get(&b.id).is_none_or(|r| r.seq != b.seq) {
        // Superseded or cancelled.
        return;
    }
    let Some(req) = s.bakes.running.remove(&b.id) else {
        return;
    };
    s.bakes.rev += 1;
    if b.blobs.is_ok() {
        // The next run of this bake shows its progress against this one.
        let secs = (s.clock - req.started) as f32;
        if secs > 0.0 {
            let _ = s.app_data.set_model_secs(&req.ask.timing, secs);
        }
    }
    if b.open_gen != s.open_gen.load(Ordering::SeqCst) {
        return;
    }
    let id = b.id;
    let blobs = match b.blobs {
        Ok(blobs) => blobs,
        Err(e) => {
            if let Some(what) = req.ask.toast {
                s.show_toast(format!("{what}: {e}"), ToastKind::Error);
            }
            s.bakes.errors.insert(id, Failure { sig: req.sig, message: e });
            return;
        }
    };
    let Some(inst) = s.rec.as_ref().and_then(|r| r.find(id)) else {
        return;
    };
    let Some(def) = s.engine.as_ref().and_then(|e| e.registry().tool(&inst.tool)) else {
        return;
    };
    let fresh = signature(def, inst) == req.sig;
    let keys: Vec<String> = blobs.iter().map(|(k, _)| k.clone()).collect();
    if req.ask.step {
        let set = req.ask.set;
        s.edit(Quality::Final, |rec| {
            if let Some(inst) = rec.find_mut(id) {
                for (k, v) in set {
                    inst.params.set(&k, v);
                }
            }
            rec.set_baked(id, blobs);
        });
    } else {
        // Only onto the params it baked for: when they changed since, a newer bake is due.
        if !fresh {
            return;
        }
        let Some(rec) = &mut s.rec else { return };
        let before = rec.find(id).map(|i| i.params.clone());
        rec.set_baked(id, blobs);
        if rec.find(id).map(|i| i.params.clone()) != before {
            s.edit_rev += 1;
            s.render(Quality::Final);
        }
    }
    remember(s, id, &keys, req.sig);
}

/// Notes that instance `id`'s blobs under `keys` were baked for params `sig`.
fn remember(s: &mut State, id: InstanceId, keys: &[String], sig: u64) {
    let Some(inst) = s.rec.as_ref().and_then(|r| r.find(id)) else {
        return;
    };
    for k in keys {
        if let Some(ParamValue::Blob(Some(r))) = inst.params.value(k) {
            let at = (id, r.clone());
            s.bakes.baked_for.entry(at).or_default().insert(sig);
        }
    }
}

/// Starts the auto bakes that are due: each auto tool in the record without a bake of its
/// current params, unless one is running for them or they failed. While a finger is on a
/// control or the photo, a bake waits for its params to hold still for [`PAUSE`]. A bake
/// running for older params is cancelled at once. True when something started or stopped.
fn schedule(s: &mut State, tx: &mut Tx) -> bool {
    if s.bakes.scanned == Some(s.edit_rev) && s.bakes.due.is_empty() {
        return false;
    }
    s.bakes.scanned = Some(s.edit_rev);
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return false;
    };
    let wanted: Vec<(InstanceId, u64, String)> = (rec.instances().into_iter())
        .filter_map(|inst| {
            let def = eng.registry().tool(&inst.tool)?;
            let stale = def.bake_mode() == Some(BakeMode::Auto)
                && s.bakes.freshness(def, inst) != Freshness::Current;
            stale.then(|| (inst.id, signature(def, inst), timing(def)))
        })
        .collect();
    s.bakes.due.retain(|id, _| wanted.iter().any(|w| w.0 == *id));
    let live = crate::history::gesture_live(s);
    let mut changed = false;
    let mut next: Option<f64> = None;
    for (id, sig, timing) in wanted {
        let b = &s.bakes;
        if b.running.get(&id).is_some_and(|r| r.sig == sig)
            || b.errors.get(&id).is_some_and(|f| f.sig == sig)
        {
            s.bakes.due.remove(&id);
            continue;
        }
        changed |= cancel(s, id);
        let due = match s.bakes.due.get(&id) {
            Some(&(at, for_sig)) if for_sig == sig => at,
            _ => {
                let at = s.clock + PAUSE;
                s.bakes.due.insert(id, (at, sig));
                at
            }
        };
        if !live || s.clock >= due {
            let ask = Ask {
                timing,
                set: Vec::new(),
                step: false,
                toast: None,
            };
            changed |= start(s, id, ask).is_some();
        } else {
            next = Some(next.map_or(due, |n: f64| n.min(due)));
        }
    }
    if let Some(at) = next {
        tx.wake_after(Duration::from_secs_f64((at - s.clock).max(0.0) + 0.01));
    }
    changed
}

// ── panel ───────────────────────────────────────────────────────────

/// How far a bake is, against the same bake's last run here, and a line saying so: "about
/// 3 s left", "almost done", or "timing this device" on its first run.
pub(crate) fn estimate(req: &Request, clock: f64) -> (Option<f32>, String) {
    let elapsed = (clock - req.started).max(0.0) as f32;
    let progress = (req.expected)
        .filter(|e| *e > 0.0)
        .map(|e| (elapsed / e).min(0.99));
    let line = match (progress, req.expected) {
        (Some(p), Some(e)) if p < 0.99 => format!("about {:.0} s left", (e - elapsed).max(1.0)),
        (Some(_), _) => "almost done".into(),
        _ => "timing this device".into(),
    };
    (progress, line)
}

/// A progress bar `p` (0..1) of the way along.
pub(crate) fn progress_bar(key: String, p: f32) -> El {
    let t = tok::theme(true);
    row()
        .key(key)
        .role("progressbar")
        .label(format!("{:.0}%", p * 100.0))
        .w_full()
        .h(6.0)
        .radius(3.0)
        .clip_soft(0.0)
        .fill(t.control_off)
        .child(el().h_full().grow(p.max(0.001)).radius(3.0).fill(tok::accent(0, true)))
        .child(el().h_full().grow((1.0 - p).max(0.001)))
}

/// What a bake tool's panel shows over its controls, top to bottom.
struct Status {
    /// A line: how the bake is going, or why it's needed or failed.
    note: Option<Note>,
    /// Why the last bake failed.
    error: Option<String>,
    button: Option<Button>,
}

enum Note {
    Text(&'static str),
    /// Baking: how far, and a line saying so ([`estimate`]).
    Progress(Option<f32>, String),
}

#[derive(Clone, Copy, PartialEq)]
enum Button {
    /// Bake (a manual tool), or Bake again (an auto one whose bake failed).
    Bake(&'static str),
    Cancel,
}

/// What instance `id`'s panel shows about its bake; `None` for a tool without one.
fn status_of(s: &State, def: &ToolDef, id: InstanceId) -> Option<Status> {
    let mode = def.bake_mode()?;
    let inst = s.find_instance(id)?;
    let manual = mode == BakeMode::Manual;
    if let Some(req) = s.bakes.running.get(&id) {
        let (p, line) = estimate(req, s.clock);
        return Some(Status {
            note: Some(Note::Progress(p, format!("Baking · {line}"))),
            error: None,
            button: manual.then_some(Button::Cancel),
        });
    }
    if let Some(e) = s.bakes.failed(id) {
        return Some(Status {
            note: Some(Note::Text("Couldn't bake")),
            error: Some(e.to_string()),
            button: Some(Button::Bake(if manual { "Bake" } else { "Bake again" })),
        });
    }
    let note = match (manual, s.bakes.freshness(def, inst)) {
        (true, Freshness::NotBaked) => Some(Note::Text("Not baked yet")),
        (true, Freshness::Stale) => Some(Note::Text("Settings changed since the last bake")),
        _ => None,
    };
    Some(Status {
        note,
        error: None,
        button: manual.then_some(Button::Bake("Bake")),
    })
}

/// The bake row of instance `id`'s panel, for a tool with a bake callback (AI mask layers
/// have their own, [`crate::ai_masks::layer_status`]): how a running bake is going, why the
/// last one failed, and for a manual tool whether its params changed since the last bake,
/// with Bake (Cancel while it runs). An auto tool shows only a running bake, and a failure
/// with Bake again. `None` when there is nothing to show.
pub(crate) fn status(s: &State, def: &ToolDef, id: InstanceId) -> Option<El> {
    let st = status_of(s, def, id)?;
    if st.note.is_none() && st.error.is_none() && st.button.is_none() {
        return None;
    }
    let t = tok::theme(true);
    let mut c = col()
        .key(format!("bake-status-{}", id.0))
        .w_full()
        .py(STATUS_PAD);
    match st.note {
        Some(Note::Text(line)) => {
            c = c.child(
                row().w_full().h(NOTE_H).center_y().child(
                    text(line)
                        .key(format!("bake-note-{}", id.0))
                        .font(type_::LABEL)
                        .color(t.text_secondary)
                        .min_w(0.0)
                        .truncate(),
                ),
            );
        }
        Some(Note::Progress(p, line)) => {
            let mut note = col().w_full().h(NOTE_H).gap(4.0).justify_center().child(
                text(line)
                    .key(format!("bake-progress-text-{}", id.0))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .min_w(0.0)
                    .truncate(),
            );
            if let Some(p) = p {
                note = note.child(progress_bar(format!("bake-progress-{}", id.0), p));
            }
            c = c.child(note);
        }
        None => {}
    }
    if let Some(e) = st.error {
        c = c.child(
            el().w_full().h(ERROR_H).clip_soft(0.0).child(
                text(e)
                    .key(format!("bake-error-{}", id.0))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .wrap(),
            ),
        );
    }
    c = c.children(st.button.map(|b| match b {
        Button::Bake(label) => {
            crate::value_entry::dialog_button(&format!("bake-{}", id.0), label, true)
                .w_full()
                .on_press(move |s: &mut State| bake_now(s, id))
        }
        Button::Cancel => {
            crate::value_entry::dialog_button(&format!("bake-cancel-{}", id.0), "Cancel", false)
                .w_full()
                .on_press(move |s: &mut State| {
                    cancel(s, id);
                })
        }
    }));
    Some(c)
}

/// The height of [`status`]; 0 when it shows nothing.
pub(crate) fn status_h(s: &State, def: &ToolDef, id: InstanceId) -> f32 {
    let Some(st) = status_of(s, def, id) else {
        return 0.0;
    };
    let h = st.note.map_or(0.0, |_| NOTE_H)
        + st.error.map_or(0.0, |_| ERROR_H)
        + st.button.map_or(0.0, |_| BUTTON_H);
    if h > 0.0 { h + 2.0 * STATUS_PAD } else { 0.0 }
}

const STATUS_PAD: f32 = 6.0;
/// A note's line (or a running bake's line and bar), and room for three lines of an error.
const NOTE_H: f32 = 32.0;
const ERROR_H: f32 = 54.0;
/// Bake's height ([`crate::value_entry::dialog_button`]).
const BUTTON_H: f32 = 48.0;

#[cfg(test)]
#[path = "bakes_tests.rs"]
mod tests;
