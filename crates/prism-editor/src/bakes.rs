use crate::DialogTone;
use crate::document::Change;
use crate::document::DrawnVersion;
use crate::jobs::Jobs;
use crate::{State, ToastKind, tok, type_};
use prism_core::edit::{Instance, InstanceId};
use prism_core::host::HostData;
use prism_core::params::{BlobBinding, ParamPath, ParamValue, Params};
use prism_core::tool::{BakeMode, Blob, ParamReads, Recorded, ToolDef, ValuesABakeRead};
use rune::{El, Tx, col, el, row, text};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) const AUTO_BAKE_HOLD_STILL_SECS: f64 = 0.4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BakeTiming {
    Tool(prism_core::ToolId),
    Mask {
        model: prism_core::host::ModelId,
        two_pass: bool,
        matting: Option<prism_core::host::ModelId>,
    },
}

impl BakeTiming {
    pub(crate) fn prefs_key(&self) -> String {
        match self {
            Self::Tool(tool) => format!("bake:{tool}"),
            Self::Mask {
                model,
                two_pass,
                matting,
            } => {
                let two_pass = if *two_pass { "+two_pass" } else { "" };
                let matting = matting
                    .as_ref()
                    .map(|m| format!("+matting:{m}"))
                    .unwrap_or_default();
                format!("{model}{two_pass}{matting}")
            }
        }
    }
}

pub(crate) struct Ask {
    pub(crate) timing: BakeTiming,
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
    session_id: crate::session::SessionId,
    blobs: Result<Recorded<Vec<(String, Blob)>>, String>,
}

pub(crate) struct Bakes {
    jobs: Jobs<String, Landed>,
    pub(crate) running: HashMap<InstanceId, Request>,
    next_seq: u64,
    pub(crate) errors: HashMap<InstanceId, Failure>,
    due: HashMap<InstanceId, (f64, u64)>,
    session_id: crate::session::SessionId,
    scanned: Option<Scanned>,
    pub(crate) rev: u64,
    progress_shown: Vec<ShownProgress>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ShownProgress {
    id: InstanceId,
    whole_percent: Option<u32>,
    line: String,
}

const PERCENT: f32 = 100.0;

fn progress_shown(s: &State) -> Vec<ShownProgress> {
    let mut shown: Vec<ShownProgress> = s
        .bakes
        .running
        .iter()
        .map(|(&id, req)| {
            let (progress, line) = estimate(req, s.clock);
            ShownProgress {
                id,
                whole_percent: progress.map(|p| (p * PERCENT).round() as u32),
                line,
            }
        })
        .collect();
    shown.sort_by_key(|p| p.id);
    shown
}

impl Bakes {
    pub(crate) fn new(wake: &crate::jobs::AppWake) -> Self {
        Self {
            jobs: wake.pool("prism-bake", 1),
            running: HashMap::new(),
            next_seq: 0,
            errors: HashMap::new(),
            due: HashMap::new(),
            session_id: crate::session::SessionId::default(),
            scanned: None,
            rev: 0,
            progress_shown: Vec::new(),
        }
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.jobs.busy() || !self.running.is_empty()
    }

    pub(crate) fn failed(&self, id: InstanceId) -> Option<&str> {
        let f = self
            .errors
            .get(&id)
            .filter(|_| !self.running.contains_key(&id))?;
        Some(&f.message)
    }

    pub(crate) fn freshness(&self, def: &ToolDef, inst: &Instance, host: &HostData) -> Freshness {
        let mut baked = false;
        def.params.for_each_blob(inst.params(), &mut |_, binding| {
            baked |= binding == BlobBinding::Data;
        });
        if !baked {
            return Freshness::NotBaked;
        }
        let stale = (inst.bake_read().as_ref())
            .is_some_and(|read| !read.still_hold_for(inst.params(), host));
        if stale {
            Freshness::Stale
        } else {
            Freshness::Current
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scanned {
    edit_rev: DrawnVersion,
    host_generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Freshness {
    NotBaked,
    Stale,
    Current,
}

fn signature(inst: &Instance) -> u64 {
    ParamReads::Everything.values_in_where(inst.params(), |v| !matches!(v, ParamValue::Blob(_)))
}

fn timing_of(def: &ToolDef) -> BakeTiming {
    BakeTiming::Tool(def.id.clone())
}

pub(crate) fn start(s: &mut State, id: InstanceId, ask: Ask) -> Option<u64> {
    let (Some(eng), Some(mut rec)) = (s.engine.cloned(), s.session.doc.rec().cloned()) else {
        return None;
    };
    let def = eng.registry().tool(rec.find(id)?.tool())?;
    rec.edit(eng.registry(), |rec| {
        let inst = rec.find_mut(id).expect("found above");
        write_asked(def, inst, ask.params_to_set.iter().cloned());
    });
    let inst = rec.find(id).expect("found above");
    let sig = signature(inst);
    let params = inst.params().clone();
    cancel(s, id);
    s.bakes.errors.remove(&id);
    s.bakes.due.remove(&id);
    s.bakes.next_seq += 1;
    let seq = s.bakes.next_seq;
    s.bakes.rev += 1;
    let token = Arc::new(AtomicBool::new(false));
    let store = s.ai.store.clone();
    let session_id = s.session.id();
    let life = s.session.life();
    s.bakes.running.insert(
        id,
        Request {
            seq,
            sig,
            params,
            started_clock: s.clock,
            expected_secs: s.app_data.model_secs(&ask.timing),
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
            } else if life.ended() {
                Ok(Recorded::reading_everything(Vec::new()))
            } else {
                eng.bake(&rec, id, token).map_err(|e| e.to_string())
            };
            Ok(Landed {
                id,
                seq,
                session_id,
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
    if s.session.doc.is_pending(id) {
        s.commit_pending(id, Change::COMPLETED, Vec::new(), |_| Ok::<(), ()>(()));
    }
    let (Some(eng), Some(rec)) = (s.engine.get(), s.session.doc.rec()) else {
        return;
    };
    let Some(def) = rec.find(id).and_then(|i| eng.registry().tool(i.tool())) else {
        return;
    };
    let ask = Ask {
        timing: timing_of(def),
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

pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> crate::needs::Needs {
    let mut changed = false;
    let session_id = s.session.id();
    if session_id != s.bakes.session_id {
        forget_the_previous_photos_bakes(s, session_id);
    }
    for (key, r) in s.bakes.jobs.take_done() {
        changed = true;
        let b = match r {
            Ok(b) => b,
            Err(e) => {
                let running = s.bakes.running.iter();
                let Some((&id, req)) = running.clone().find(|(id, _)| bake_job_key(**id) == key)
                else {
                    continue;
                };
                Landed {
                    id,
                    seq: req.seq,
                    session_id,
                    blobs: Err(e),
                }
            }
        };
        land(s, b);
    }
    changed |= schedule(s, tx);
    if !s.bakes.running.is_empty() {
        tx.wake_after(Duration::from_millis(100));
    }
    let progress = progress_shown(s);
    if progress != s.bakes.progress_shown {
        s.bakes.progress_shown = progress;
        changed = true;
    }
    crate::needs::Needs::rebuild_if(changed)
}

fn forget_the_previous_photos_bakes(s: &mut State, session_id: crate::session::SessionId) {
    let ids: Vec<InstanceId> = s.bakes.running.keys().copied().collect();
    for id in ids {
        cancel(s, id);
    }
    let b = &mut s.bakes;
    b.errors.clear();
    b.due.clear();
    b.scanned = None;
    b.session_id = session_id;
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
            s.app_data.set_model_secs(&req.ask.timing, secs);
        }
    }
    if b.session_id != s.session.id() {
        return;
    }
    let id = b.id;
    let baked = match b.blobs {
        Ok(baked) => baked,
        Err(e) => return fail(s, id, &req, e),
    };
    let Some(inst) = s.session.doc.find_committed(id) else {
        return;
    };
    let Some(eng) = s.engine.cloned() else {
        return;
    };
    let Some(def) = eng.registry().tool(inst.tool()) else {
        return;
    };
    let baked_for_current_params =
        ValuesABakeRead::of(&baked, &req.params).still_hold_for(inst.params(), &eng.host_data());
    let stored = if req.ask.own_undo_step {
        let asked = req.ask.params_to_set.clone();
        let mut stored = Ok(false);
        s.apply(Change::COMPLETED, |rec| {
            stored = rec.set_baked(def, id, asked, baked)
        });
        stored
    } else {
        if !baked_for_current_params {
            return;
        }
        let Some(stored) = s.apply_outside_undo_rendering_only_what_it_redrew(|rec| {
            rec.set_baked(def, id, Vec::new(), baked)
        }) else {
            return;
        };
        stored
    };
    if let Err(e) = stored {
        fail(s, id, &req, e.to_string());
    }
}

fn fail(s: &mut State, id: InstanceId, req: &Request, message: String) {
    crate::diag::log(format!("bake_failed layer={} msg={message}", id.number()));
    if let Some(what) = req.ask.failure_toast_prefix {
        s.toast_what_happened(format!("{what}: {message}"), ToastKind::Error);
    }
    s.bakes.errors.insert(
        id,
        Failure {
            sig: req.sig,
            message,
        },
    );
}

fn write_asked(
    def: &ToolDef,
    inst: &mut Instance,
    asked: impl IntoIterator<Item = (ParamPath, ParamValue)>,
) {
    for (path, value) in asked {
        inst.write_param(def, &path, value)
            .expect("a bake asks only for values of its tool's params");
    }
}

fn schedule(s: &mut State, tx: &mut Tx) -> bool {
    let Some(eng) = s.engine.cloned() else {
        return false;
    };
    let host = eng.host_data();
    let now = Scanned {
        edit_rev: s.session.doc.drawn_version(),
        host_generation: host.generation(),
    };
    if s.bakes.scanned == Some(now) && s.bakes.due.is_empty() {
        return false;
    }
    s.bakes.scanned = Some(now);
    let Some(rec) = s.session.doc.rec() else {
        return false;
    };
    let wanted: Vec<(InstanceId, u64, BakeTiming)> = (rec.instances().into_iter())
        .filter_map(|inst| {
            let def = eng.registry().tool(inst.tool())?;
            let stale = def.bake_mode() == Some(BakeMode::Auto)
                && s.bakes.freshness(def, inst, &host) != Freshness::Current;
            stale.then(|| (inst.id(), signature(inst), timing_of(def)))
        })
        .collect();
    s.bakes
        .due
        .retain(|id, _| wanted.iter().any(|w| w.0 == *id));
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
                let at = s.clock + AUTO_BAKE_HOLD_STILL_SECS;
                s.bakes.due.insert(id, (at, sig));
                at
            }
        };
        if !live || s.clock >= due {
            let ask = Ask {
                timing,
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
        .child(
            el().h_full()
                .grow(p.max(0.001))
                .radius(3.0)
                .fill(tok::accent(0, true)),
        )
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
    let host = s
        .engine
        .get()
        .map(|eng| eng.host_data())
        .unwrap_or_default();
    let note = match (manual, s.bakes.freshness(def, inst, &host)) {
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
        .key(crate::bakes::keys::bake_status(id))
        .w_full()
        .py(STATUS_PAD);
    match st.note {
        Some(Note::Text(line)) => {
            c = c.child(
                row().w_full().h(NOTE_H).center_y().child(
                    text(line)
                        .key(crate::bakes::keys::bake_note(id))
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
                    .key(crate::bakes::keys::bake_progress_text(id))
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
            col().w_full().min_w(0.0).h(ERROR_H).clip_soft(0.0).child(
                text(e)
                    .key(crate::bakes::keys::bake_error(id))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .w_full()
                    .min_w(0.0)
                    .wrap(),
            ),
        );
    }
    c = c.children(st.button.map(|b| {
        match b {
            Button::Bake(label) => crate::value_entry::dialog_button(
                crate::Look::of(s),
                &crate::bakes::keys::bake(id),
                label,
                DialogTone::Primary,
            )
            .w_full()
            .on_press(move |s: &mut State| bake_now(s, id)),
            Button::Cancel => crate::value_entry::dialog_button(
                crate::Look::of(s),
                &crate::bakes::keys::bake_cancel(id),
                "Cancel",
                DialogTone::Secondary,
            )
            .w_full()
            .on_press(move |s: &mut State| {
                cancel(s, id);
            }),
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
pub(crate) mod tests;

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) fn bake(id: InstanceId) -> String {
        format!("bake-{}", id.number())
    }

    pub(crate) fn bake_note(id: InstanceId) -> String {
        format!("bake-note-{}", id.number())
    }

    pub(crate) fn bake_status(id: InstanceId) -> String {
        format!("bake-status-{}", id.number())
    }

    pub(crate) fn bake_cancel(id: InstanceId) -> String {
        format!("bake-cancel-{}", id.number())
    }

    pub(crate) fn bake_progress_text(id: InstanceId) -> String {
        format!("bake-progress-text-{}", id.number())
    }

    pub(crate) fn bake_error(id: InstanceId) -> String {
        format!("bake-error-{}", id.number())
    }
}
