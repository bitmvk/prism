use crate::document::Document;
use crate::open::{EmbeddedOut, OpenErr, Opened, ProxyUpgradeOut};
use crate::render::{PreviewOut, SETTLE_MS, SLOW_RENDER_MS};
use prism_core::edit::SourceId;
use rune::{Latest, Waker};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct SessionId(u64);

impl SessionId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SessionLife {
    id: SessionId,
    ended: Arc<AtomicBool>,
}

impl SessionLife {
    fn begin() -> Self {
        Self {
            id: SessionId::next(),
            ended: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn id(&self) -> SessionId {
        self.id
    }

    pub(crate) fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
    }
}

pub(crate) struct SessionJobs {
    life: SessionLife,
    pub(crate) opened: Latest<Result<Opened, OpenErr>>,
    pub(crate) rendered: Latest<Result<PreviewOut, String>>,
    pub(crate) proxy_upgrade: Latest<Result<ProxyUpgradeOut, String>>,
    pub(crate) settle: Latest<u64>,
    pub(crate) slow_render: Latest<u64>,
    pub(crate) original_rendered: Latest<Result<PreviewOut, String>>,
    pub(crate) curve_histograms: crate::curve_histograms::CurveHistograms,
    pub(crate) embedded: Arc<Mutex<Option<EmbeddedOut>>>,
}

impl SessionJobs {
    fn new(waker: Option<&Waker>) -> Self {
        fn job<T: Send + 'static>(waker: Option<&Waker>) -> Latest<T> {
            waker.map_or_else(Latest::default, |w| Latest::new(w.clone()))
        }
        Self {
            life: SessionLife::begin(),
            opened: job(waker),
            rendered: job(waker),
            proxy_upgrade: job(waker),
            settle: job(waker).debounce(Duration::from_millis(SETTLE_MS)),
            slow_render: job(waker).debounce(Duration::from_millis(SLOW_RENDER_MS)),
            original_rendered: job(waker),
            curve_histograms: crate::curve_histograms::CurveHistograms::new(waker),
            embedded: Arc::default(),
        }
    }
}

impl Drop for SessionJobs {
    fn drop(&mut self) {
        self.life.end();
    }
}

#[derive(Default)]
pub(crate) struct OpenPhoto {
    pub(crate) source: Option<prism_core::Source>,
    pub(crate) name: String,
    pub(crate) exif: Option<Arc<[u8]>>,
    pub(crate) key: Option<SourceId>,
}

pub(crate) struct Session {
    pub(crate) doc: Document,
    pub(crate) photo: OpenPhoto,
    pub(crate) jobs: SessionJobs,
}

impl Session {
    pub(crate) fn none(waker: Option<&Waker>) -> Self {
        Self {
            doc: Document::default(),
            photo: OpenPhoto::default(),
            jobs: SessionJobs::new(waker),
        }
    }

    pub(crate) fn id(&self) -> SessionId {
        self.jobs.life.id()
    }

    pub(crate) fn life(&self) -> SessionLife {
        self.jobs.life.clone()
    }

    pub(crate) fn begin_an_open(&mut self, waker: Option<&Waker>) -> SessionLife {
        self.jobs = SessionJobs::new(waker);
        self.life()
    }

    pub(crate) fn adopt(&mut self, o: Opened) -> Vec<crate::follow_context::ContextNotFollowed> {
        self.photo = OpenPhoto {
            source: Some(o.source),
            name: o.name,
            exif: o.source_exif,
            key: Some(o.key),
        };
        self.doc.open(o.rec);
        o.contexts_not_followed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beginning_an_open_ends_the_life_its_previous_jobs_ran_under() {
        let mut session = Session::none(None);
        let before = session.life();
        let after = session.begin_an_open(None);
        assert!(before.ended(), "work started for the replaced photo sees it is over");
        assert!(!after.ended());
        assert_ne!(before.id(), after.id());
        assert_eq!(session.id(), after.id());
    }

    #[test]
    fn dropping_a_session_ends_its_life() {
        let session = Session::none(None);
        let life = session.life();
        drop(session);
        assert!(life.ended());
    }
}
