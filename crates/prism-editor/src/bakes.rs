use crate::jobs::Jobs;
use crate::{Quality, State, ToastKind, tok, type_};
use prism_core::edit::{Instance, InstanceId};
use prism_core::params::{BlobBinding, BlobRef, ParamPath, ParamValue, Params};
use prism_core::tool::{BakeMode, Blob, ParamReads, Recorded, ToolDef};
use rune::{El, Tx, Waker, col, el, row, text};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) const AUTO_BAKE_HOLD_STILL_SECS: f64 = 0.4;

pub(crate) struct Ask {
    pub(crate) timing_key: String,
    pub(crate) params_to_set: Vec<(ParamPath, ParamValue)>,
    pub(crate) own_undo_step: bool,
    pub(crate) failure_toast_prefix: Option<&'static str>,
}

pub(crate) struct Request {
    pub(crate) seq: u64,
    sig: u64,
    params: Params,
    pub(crate) started_clock: f64,
    pub(crate) expected_secs: Option<f32>,
    token: Arc<AtomicBool>,
    pub(crate) ask: Ask,
}

pub(crate) struct Failure {
    sig: u64,
    pub(crate) message: String,
}

struct Landed {
    id: InstanceId,
    seq: u64,
    open_gen: u64,
    blobs: Result<Recorded<Vec<(String, Blob)>>, String>,
}

#[derive(Clone)]
struct BakedFor {
    reads: ParamReads,
    values_read: u64,
}

impl BakedFor {
    fn holds_for(&self, params: &Params) -> bool {
        values_read(&self.reads, params) == self.values_read
    }
}

pub(crate) struct Bakes {
    jobs: Jobs<Landed>,
    pub(crate) running: HashMap<InstanceId, Request>,
    next_seq: u64,
    pub(crate) errors: HashMap<InstanceId, Failure>,
    due: HashMap<InstanceId, (f64, u64)>,
    baked_for: HashMap<(InstanceId, BlobRef), Vec<BakedFor>>,
    open_gen: u64,
    scanned_edit_rev: Option<u64>,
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
            scanned_edit_rev: None,
            rev: 0,
        }
    }

    pub(crate) fn set_waker(&self, waker: Waker) {
        self.jobs.set_waker(waker);
    }

    pub(crate) fn failed(&self, id: InstanceId) -> Option<&str> {
        let f = self.errors.get(&id).filter(|_| !self.running.contains_key(&id))?;
        Some(&f.message)
    }

    pub(crate) fn freshness(&self, def: &ToolDef, inst: &Instance) -> Freshness {
        let mut refs: Vec<&BlobRef> = Vec::new();
        def.params.for_each_blob(&inst.params, &mut |r, binding| {
            if binding == BlobBinding::Data {
                refs.push(r);
            }
        });
        if refs.is_empty() {
            return Freshness::NotBaked;
        }
        let stale = refs.into_iter().any(|r| {
            (self.baked_for.get(&(inst.id(), r.clone()))).is_some_and(|baked| !baked.iter().any(|b| b.holds_for(&inst.params)))
        });
        if stale {
            Freshness::Stale
        } else {
            Freshness::Current
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Freshness {
    NotBaked,
    Stale,
    Current,
}

fn values_read(reads: &ParamReads, params: &Params) -> u64 {
    reads.values_in_where(params, |v| !matches!(v, ParamValue::Blob(_)))
}

fn signature(inst: &Instance) -> u64 {
    values_read(&ParamReads::Everything, &inst.params)
}

fn timing_key(def: &ToolDef) -> String {
    format!("bake:{}", def.id)
}

pub(crate) fn start(s: &mut State, id: InstanceId, ask: Ask) -> Option<u64> {
    let (Some(eng), Some(mut rec)) = (s.engine.clone(), s.rec.clone()) else {
        return None;
    };
    let inst = rec.find_mut(id)?;
    let def = eng.registry().tool(&inst.tool)?;
    write_asked(def, &mut inst.params, ask.params_to_set.iter().cloned());
    let sig = signature(inst);
    let params = inst.params.clone();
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
            params,
            started_clock: s.clock,
            expected_secs: s.app_data.model_secs(&ask.timing_key),
            token: token.clone(),
            ask,
        },
    );
    s.bakes.jobs.push_back(
        bake_job_key(id),
        Box::new(move || {
            if let Some(store) = &store {
                store.set_cancel(token.clone());
            }
            let blobs = if token.load(Ordering::SeqCst) {
                Err(prism_ml::MlError::Cancelled.to_string())
            } else if open_gens.load(Ordering::SeqCst) != open_gen {
                Ok(Recorded::reading_everything(Vec::new()))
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

fn bake_job_key(id: InstanceId) -> String {
    id.number().to_string()
}

fn bake_now(s: &mut State, id: InstanceId) {
    if let Some(inst) = s.pending.clone().filter(|p| p.id() == id) {
        let place = crate::stack::place(s);
        s.promote_pending(id);
        s.edit(Quality::Final, |rec| place.insert(rec, inst));
    }
    let (Some(eng), Some(rec)) = (&s.engine, &s.rec) else {
        return;
    };
    let Some(def) = rec.find(id).and_then(|i| eng.registry().tool(&i.tool)) else {
        return;
    };
    let ask = Ask {
        timing_key: timing_key(def),
        params_to_set: Vec::new(),
        own_undo_step: def.bake_mode() == Some(BakeMode::Manual),
        failure_toast_prefix: None,
    };
    start(s, id, ask);
}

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

pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    let open_gen = s.open_gen.load(Ordering::SeqCst);
    if open_gen != s.bakes.open_gen {
        forget_the_previous_photos_bakes(s, open_gen);
    }
    for (key, r) in s.bakes.jobs.take_done() {
        changed = true;
        let b = match r {
            Ok(b) => b,
            Err(e) => {
                let running = s.bakes.running.iter();
                let Some((&id, req)) = running.clone().find(|(id, _)| bake_job_key(**id) == key) else {
                    continue;
                };
                Landed {
                    id,
                    seq: req.seq,
                    open_gen,
                    blobs: Err(e),
                }
            }
        };
        land(s, b);
    }
    changed |= schedule(s, tx);
    if !s.bakes.running.is_empty() {
        tx.wake_after(Duration::from_millis(100));
        changed = true;
    }
    changed
}

fn forget_the_previous_photos_bakes(s: &mut State, open_gen: u64) {
    let ids: Vec<InstanceId> = s.bakes.running.keys().copied().collect();
    for id in ids {
        cancel(s, id);
    }
    let b = &mut s.bakes;
    b.errors.clear();
    b.due.clear();
    b.baked_for.clear();
    b.scanned_edit_rev = None;
    b.open_gen = open_gen;
    b.rev += 1;
}

fn land(s: &mut State, b: Landed) {
    let superseded_or_cancelled = s.bakes.running.get(&b.id).is_none_or(|r| r.seq != b.seq);
    if superseded_or_cancelled {
        return;
    }
    let Some(req) = s.bakes.running.remove(&b.id) else {
        return;
    };
    s.bakes.rev += 1;
    if b.blobs.is_ok() {
        let secs = (s.clock - req.started_clock) as f32;
        if secs > 0.0 {
            let _ = s.app_data.set_model_secs(&req.ask.timing_key, secs);
        }
    }
    if b.open_gen != s.open_gen.load(Ordering::SeqCst) {
        return;
    }
    let id = b.id;
    let (blobs, baked_for) = match b.blobs {
        Ok(Recorded { value, reads }) => (value, BakedFor { values_read: values_read(&reads, &req.params), reads }),
        Err(e) => return fail(s, id, &req, e),
    };
    let Some(inst) = s.rec.as_ref().and_then(|r| r.find(id)) else {
        return;
    };
    let Some(eng) = s.engine.clone() else {
        return;
    };
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return;
    };
    let baked_for_current_params = baked_for.holds_for(&inst.params);
    let keys: Vec<String> = blobs.iter().map(|(k, _)| k.clone()).collect();
    let stored = if req.ask.own_undo_step {
        let asked = req.ask.params_to_set.clone();
        let mut stored = Ok(false);
        s.edit(Quality::Final, |rec| stored = rec.set_baked(def, id, asked, blobs));
        stored
    } else {
        if !baked_for_current_params {
            return;
        }
        let Some(rec) = &mut s.rec else { return };
        let before = rec.find(id).map(|i| i.params.clone());
        let stored = rec.set_baked(def, id, Vec::new(), blobs);
        if rec.find(id).map(|i| i.params.clone()) != before {
            s.edit_rev += 1;
            s.render(Quality::Final);
        }
        stored
    };
    if let Err(e) = stored {
        return fail(s, id, &req, e.to_string());
    }
    remember(s, id, &keys, baked_for);
}

fn fail(s: &mut State, id: InstanceId, req: &Request, message: String) {
    if let Some(what) = req.ask.failure_toast_prefix {
        s.show_toast(format!("{what}: {message}"), ToastKind::Error);
    }
    s.bakes.errors.insert(id, Failure { sig: req.sig, message });
}

fn write_asked(def: &ToolDef, params: &mut Params, asked: impl IntoIterator<Item = (ParamPath, ParamValue)>) {
    for (path, value) in asked {
        def.params
            .write_computed_value(params, &path, value)
            .expect("a bake asks only for values of its tool's params");
    }
}

fn remember(s: &mut State, id: InstanceId, keys: &[String], baked: BakedFor) {
    let Some(inst) = s.rec.as_ref().and_then(|r| r.find(id)) else {
        return;
    };
    for k in keys {
        if let Some(ParamValue::Blob(Some(r))) = inst.params.at(&prism_core::ParamPath::key(k)) {
            let at = (id, r.clone());
            s.bakes.baked_for.entry(at).or_default().push(baked.clone());
        }
    }
}

fn schedule(s: &mut State, tx: &mut Tx) -> bool {
    if s.bakes.scanned_edit_rev == Some(s.edit_rev) && s.bakes.due.is_empty() {
        return false;
    }
    s.bakes.scanned_edit_rev = Some(s.edit_rev);
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return false;
    };
    let history = &s.history;
    (s.bakes.baked_for).retain(|(_, r), _| rec.blobs().contains(r) || history.holds_blob(r));
    let wanted: Vec<(InstanceId, u64, String)> = (rec.instances().into_iter())
        .filter_map(|inst| {
            let def = eng.registry().tool(&inst.tool)?;
            let stale = def.bake_mode() == Some(BakeMode::Auto)
                && s.bakes.freshness(def, inst) != Freshness::Current;
            stale.then(|| (inst.id(), signature(inst), timing_key(def)))
        })
        .collect();
    s.bakes.due.retain(|id, _| wanted.iter().any(|w| w.0 == *id));
    let live = crate::history::gesture_live(s);
    let mut changed = false;
    let mut next: Option<f64> = None;
    for (id, sig, timing_key) in wanted {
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
                let at = s.clock + AUTO_BAKE_HOLD_STILL_SECS;
                s.bakes.due.insert(id, (at, sig));
                at
            }
        };
        if !live || s.clock >= due {
            let ask = Ask {
                timing_key,
                params_to_set: Vec::new(),
                own_undo_step: false,
                failure_toast_prefix: None,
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

pub(crate) fn estimate(req: &Request, clock: f64) -> (Option<f32>, String) {
    let elapsed = (clock - req.started_clock).max(0.0) as f32;
    let progress = (req.expected_secs)
        .filter(|e| *e > 0.0)
        .map(|e| (elapsed / e).min(0.99));
    let line = match (progress, req.expected_secs) {
        (Some(p), Some(e)) if p < 0.99 => format!("about {:.0} s left", (e - elapsed).max(1.0)),
        (Some(_), _) => "almost done".into(),
        _ => "timing this device".into(),
    };
    (progress, line)
}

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

struct Status {
    note: Option<Note>,
    error: Option<String>,
    button: Option<Button>,
}

enum Note {
    Text(&'static str),
    Progress(Option<f32>, String),
}

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Bake(&'static str),
    Cancel,
}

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

pub(crate) fn status(s: &State, def: &ToolDef, id: InstanceId) -> Option<El> {
    let st = status_of(s, def, id)?;
    if st.note.is_none() && st.error.is_none() && st.button.is_none() {
        return None;
    }
    let t = tok::theme(true);
    let mut c = col()
        .key(format!("bake-status-{}", id.number()))
        .w_full()
        .py(STATUS_PAD);
    match st.note {
        Some(Note::Text(line)) => {
            c = c.child(
                row().w_full().h(NOTE_H).center_y().child(
                    text(line)
                        .key(format!("bake-note-{}", id.number()))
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
                    .key(format!("bake-progress-text-{}", id.number()))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .min_w(0.0)
                    .truncate(),
            );
            if let Some(p) = p {
                note = note.child(progress_bar(format!("bake-progress-{}", id.number()), p));
            }
            c = c.child(note);
        }
        None => {}
    }
    if let Some(e) = st.error {
        c = c.child(
            el().w_full().h(ERROR_H).clip_soft(0.0).child(
                text(e)
                    .key(format!("bake-error-{}", id.number()))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .wrap(),
            ),
        );
    }
    c = c.children(st.button.map(|b| match b {
        Button::Bake(label) => {
            crate::value_entry::dialog_button(crate::Look::of(s), &format!("bake-{}", id.number()), label, true)
                .w_full()
                .on_press(move |s: &mut State| bake_now(s, id))
        }
        Button::Cancel => {
            crate::value_entry::dialog_button(crate::Look::of(s), &format!("bake-cancel-{}", id.number()), "Cancel", false)
                .w_full()
                .on_press(move |s: &mut State| {
                    cancel(s, id);
                })
        }
    }));
    Some(c)
}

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
const NOTE_H: f32 = 32.0;
const ERROR_H: f32 = 54.0;
const BUTTON_H: f32 = 48.0;

#[cfg(test)]
#[path = "bakes_tests.rs"]
mod tests;
