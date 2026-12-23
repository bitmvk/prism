use crate::render::{render_curve_histogram, tool_is_set_over_a_histogram};
use crate::session::{SessionId, SessionLife};
use crate::state::ToolInputKey;
use crate::widgets::CurveHistogram;
use crate::{PanelView, State, guard, panel_view};
use prism_core::edit::InstanceId;

use std::collections::HashMap;
use std::sync::Arc;

struct Cached {
    key: ToolInputKey,
    hist: Arc<CurveHistogram>,
}

struct Rendered {
    key: ToolInputKey,
    is_pending: bool,
    hist: CurveHistogram,
}

pub(crate) struct CurveHistograms {
    job: crate::jobs::Background<Result<Rendered, String>>,
    in_flight: Option<ToolInputKey>,
    failed: HashMap<InstanceId, ToolInputKey>,
    cached: HashMap<(InstanceId, bool), Cached>,
}

impl CurveHistograms {
    pub(crate) fn new(wake: &crate::jobs::AppWake) -> Self {
        Self {
            job: wake.background(),
            in_flight: None,
            failed: HashMap::new(),
            cached: HashMap::new(),
        }
    }

    pub(crate) fn of(
        &self,
        session_id: SessionId,
        id: InstanceId,
        is_pending: bool,
    ) -> Option<&Arc<CurveHistogram>> {
        self.cached
            .get(&(id, is_pending))
            .filter(|c| c.key.session_id == session_id)
            .map(|c| &c.hist)
    }

    pub(crate) fn keep(&mut self, key: ToolInputKey, is_pending: bool, hist: CurveHistogram) {
        self.cached.insert(
            (key.id, is_pending),
            Cached {
                key,
                hist: Arc::new(hist),
            },
        );
    }

    pub(crate) fn promote_pending(&mut self, id: InstanceId) {
        if let Some(entry) = self.cached.remove(&(id, true)) {
            self.cached.insert((id, false), entry);
        }
    }

    pub(crate) fn forget_pending(&mut self, id: InstanceId) {
        self.cached.remove(&(id, true));
    }

    pub(crate) fn forget(&mut self, id: InstanceId) {
        self.cached.retain(|(instance, _), _| *instance != id);
    }

    pub(crate) fn forget_failures(&mut self) {
        self.failed.clear();
    }

    fn fresh(&self, key: &ToolInputKey, is_pending: bool) -> bool {
        (self.cached.get(&(key.id, is_pending))).is_some_and(|c| c.key == *key)
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.job.in_flight() || self.in_flight.is_some()
    }
}

impl State {
    pub(crate) fn curve_histogram_for(&self, id: InstanceId) -> Option<&Arc<CurveHistogram>> {
        let is_pending = self.session.doc.is_pending(id);
        self.session
            .jobs
            .curve_histograms
            .of(self.session.id(), id, is_pending)
    }
}

pub(crate) fn poll(s: &mut State) -> crate::needs::Needs {
    let changed = land(s);
    request_for_the_open_tools(s);
    crate::needs::Needs::rebuild_if(changed)
}

fn land(s: &mut State) -> bool {
    let hists = &mut s.session.jobs.curve_histograms;
    let Some(r) = hists.job.take() else {
        return false;
    };
    let key = match hists.job.is_pending() {
        true => None,
        false => hists.in_flight.take(),
    };
    match r {
        Ok(out) if s.session.doc.rec().is_some() => {
            let hists = &mut s.session.jobs.curve_histograms;
            hists.keep(out.key, out.is_pending, out.hist);
            crate::test_seam::note(crate::test_seam::Seen::CurveHistogramRendered);
            true
        }
        Ok(_) => false,
        Err(_) if s.gpu_lost() => {
            s.engine_lost();
            true
        }
        Err(_) => {
            if let Some(key) = key {
                let failed = &mut s.session.jobs.curve_histograms.failed;
                failed.insert(key.id, key);
            }
            false
        }
    }
}

struct Wanted {
    key: ToolInputKey,
    is_pending: bool,
}

fn wanted(s: &State, id: InstanceId) -> Option<Wanted> {
    let crate::state::EngineAtEpoch {
        eng,
        epoch: engine_epoch,
    } = s.engine.with_epoch()?;
    let rec = s.session.doc.rec_with(id, eng.registry())?;
    let inst = s.find_instance(id)?;
    if !eng
        .registry()
        .tool(inst.tool())
        .is_some_and(tool_is_set_over_a_histogram)
    {
        return None;
    }
    Some(Wanted {
        key: ToolInputKey {
            session_id: s.session.id(),
            id,
            prefix_sig: s.open_record_prefix_sig(rec, inst),
            engine_epoch,
        },
        is_pending: s.session.doc.is_pending(id),
    })
}

fn request_for_the_open_tools(s: &mut State) {
    if s.open_in_flight() {
        return;
    }
    let active = match panel_view(s) {
        PanelView::Tool(id) => Some(id),
        _ => None,
    };
    let beside = match s.session.doc.history().in_gesture() {
        true => &[],
        false => s.session.doc.tools_beside_the_open_one(),
    };
    let hists = &s.session.jobs.curve_histograms;
    let lacking = active
        .into_iter()
        .chain(beside.iter().map(|tool| tool.id()))
        .filter_map(|id| wanted(s, id))
        .filter(|w| !hists.fresh(&w.key, w.is_pending))
        .filter(|w| hists.failed.get(&w.key.id) != Some(&w.key))
        .collect::<Vec<_>>();
    if lacking.iter().any(|w| hists.in_flight == Some(w.key)) {
        return;
    }
    if let Some(next) = lacking.into_iter().next() {
        request(s, next);
    }
}

fn request(s: &mut State, Wanted { key, is_pending }: Wanted) {
    let Some(eng) = s.engine.cloned() else {
        return;
    };
    let (Some(rec), Some(inst)) = (
        s.session.doc.rec_with(key.id, eng.registry()).cloned(),
        s.find_instance(key.id).cloned(),
    ) else {
        return;
    };
    let life: SessionLife = s.session.life();
    let binned = s.session.shown.uses_binned_stage;
    let fit = s.fit_room();
    let hists = &mut s.session.jobs.curve_histograms;
    crate::test_seam::note(crate::test_seam::Seen::CurveHistogramRequested);
    hists.in_flight = Some(key);
    hists.job.request(move || {
        guard(
            move || {
                let superseded = || life.ended();
                let hist = render_curve_histogram(
                    &eng,
                    &rec,
                    &inst,
                    fit,
                    binned,
                    &superseded,
                    &crate::readback::OffTheUiThread::on_this_worker(),
                )?;
                Ok(Rendered {
                    key,
                    is_pending,
                    hist,
                })
            },
            |e| e,
        )
    });
}

#[cfg(test)]
mod tests {
    use crate::session::Session;

    #[test]
    fn a_tool_reload_lets_a_failed_histogram_be_asked_for_again() {
        let eng = crate::app_tests::engine_with(Vec::new());
        let mut session = Session::none(&crate::jobs::AppWake::default());
        let key = crate::state::ToolInputKey {
            session_id: session.id(),
            id: prism_core::edit::InstanceId::for_test(1),
            prefix_sig: 0,
            engine_epoch: Default::default(),
        };
        session.jobs.curve_histograms.failed.insert(key.id, key);
        session.follow_a_tool_reload_rendering_nothing(&eng);
        assert!(
            session.jobs.curve_histograms.failed.is_empty(),
            "the reload may have fixed what failed"
        );
    }
}
