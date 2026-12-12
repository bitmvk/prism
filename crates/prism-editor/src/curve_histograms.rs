use crate::render::{render_curve_histogram, tool_has_curves};
use crate::session::{SessionId, SessionLife};
use crate::state::ToolInputKey;
use crate::widgets::CurveHistogram;
use crate::{PanelView, State, guard, panel_view};
use prism_core::edit::InstanceId;
use rune::{Latest, Waker};
use std::collections::HashMap;

struct Cached {
    session_id: SessionId,
    prefix_sig: u64,
    hist: CurveHistogram,
}

struct Rendered {
    key: ToolInputKey,
    is_pending: bool,
    hist: CurveHistogram,
}

#[derive(Default)]
pub(crate) struct CurveHistograms {
    job: Latest<Result<Rendered, String>>,
    in_flight: Option<ToolInputKey>,
    failed: Option<ToolInputKey>,
    cached: HashMap<(InstanceId, bool), Cached>,
    #[cfg(test)]
    requests: usize,
    #[cfg(test)]
    renders: usize,
}

impl CurveHistograms {
    pub(crate) fn new(waker: Option<&Waker>) -> Self {
        Self {
            job: waker.map_or_else(Latest::default, |w| Latest::new(w.clone())),
            ..Self::default()
        }
    }

    pub(crate) fn of(&self, session_id: SessionId, id: InstanceId, is_pending: bool) -> Option<&CurveHistogram> {
        self.cached.get(&(id, is_pending)).filter(|c| c.session_id == session_id).map(|c| &c.hist)
    }

    pub(crate) fn keep(&mut self, key: ToolInputKey, is_pending: bool, hist: CurveHistogram) {
        let cached = Cached {
            session_id: key.session_id,
            prefix_sig: key.prefix_sig,
            hist,
        };
        self.cached.insert((key.id, is_pending), cached);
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

    pub(crate) fn forget_all(&mut self) {
        self.forget_failures();
        self.cached.clear();
    }

    pub(crate) fn forget_failures(&mut self) {
        self.failed = None;
    }

    fn fresh(&self, key: &ToolInputKey, is_pending: bool) -> bool {
        (self.cached.get(&(key.id, is_pending)))
            .is_some_and(|c| c.session_id == key.session_id && c.prefix_sig == key.prefix_sig)
    }

    #[cfg(test)]
    pub(crate) fn requests(&self) -> usize {
        self.requests
    }

    #[cfg(test)]
    pub(crate) fn renders(&self) -> usize {
        self.renders
    }

    #[cfg(test)]
    pub(crate) fn idle(&self) -> bool {
        !self.job.is_pending() && self.in_flight.is_none()
    }
}

impl State {
    pub(crate) fn curve_histogram_for(&self, id: InstanceId) -> Option<&CurveHistogram> {
        let is_pending = self.session.doc.is_pending(id);
        self.session.jobs.curve_histograms.of(self.session.id(), id, is_pending)
    }
}

pub(crate) fn poll(s: &mut State) -> bool {
    let changed = land(s);
    request_for_the_open_tool(s);
    changed
}

fn land(s: &mut State) -> bool {
    let hists = &mut s.session.jobs.curve_histograms;
    let Some(r) = hists.job.take() else { return false };
    let key = match hists.job.is_pending() {
        true => None,
        false => hists.in_flight.take(),
    };
    match r {
        Ok(out) if s.session.doc.rec().is_some() => {
            let hists = &mut s.session.jobs.curve_histograms;
            hists.keep(out.key, out.is_pending, out.hist);
            #[cfg(test)]
            {
                hists.renders += 1;
            }
            true
        }
        Ok(_) => false,
        Err(_) if s.gpu_lost() => {
            s.engine_lost();
            true
        }
        Err(_) => {
            if key.is_some() {
                s.session.jobs.curve_histograms.failed = key;
            }
            false
        }
    }
}

fn request_for_the_open_tool(s: &mut State) {
    let PanelView::Tool(id) = panel_view(s) else { return };
    if s.open_in_flight() {
        return;
    }
    let Some(eng) = s.engine.clone() else { return };
    let Some(rec) = s.session.doc.rec_with_pending(eng.registry()) else { return };
    let Some(inst) = s.find_instance(id).cloned() else { return };
    if !eng.registry().tool(inst.tool()).is_some_and(tool_has_curves) {
        return;
    }
    let is_pending = s.session.doc.is_pending(id);
    let key = ToolInputKey {
        session_id: s.session.id(),
        id,
        prefix_sig: s.open_record_prefix_sig(rec, &inst),
    };
    let hists = &s.session.jobs.curve_histograms;
    if hists.fresh(&key, is_pending) || hists.in_flight == Some(key) || hists.failed == Some(key) {
        return;
    }
    let rec = rec.clone();
    let life: SessionLife = s.session.life();
    let binned = s.uses_binned_stage;
    let hists = &mut s.session.jobs.curve_histograms;
    #[cfg(test)]
    {
        hists.requests += 1;
    }
    hists.in_flight = Some(key);
    hists.job.request((), move |_| {
        guard(
            move || {
                let superseded = || life.ended();
                let hist = render_curve_histogram(&eng, &rec, &inst, binned, &superseded)?;
                Ok(Rendered { key, is_pending, hist })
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
        let mut session = Session::none(None);
        let key = crate::state::ToolInputKey { session_id: session.id(), id: prism_core::edit::InstanceId::for_test(1), prefix_sig: 0 };
        session.jobs.curve_histograms.failed = Some(key);
        session.follow_a_tool_reload(&eng);
        assert_eq!(session.jobs.curve_histograms.failed, None, "the reload may have fixed what failed");
    }
}
