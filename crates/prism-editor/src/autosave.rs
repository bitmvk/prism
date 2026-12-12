use crate::document::ContentVersion;
use std::time::Duration;

const GESTURE_REST_BEFORE_SAVING_SECS: f64 = 0.8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SaveDue {
    Now,
    After(Duration),
    Never,
}

#[derive(Default)]
pub(crate) struct Autosave {
    saved: ContentVersion,
    queued: ContentVersion,
    last_change: (ContentVersion, f64),
}

impl Autosave {
    pub(crate) fn opened(&mut self, version: ContentVersion, clock: f64) {
        *self = Self {
            saved: version,
            queued: version,
            last_change: (version, clock),
        };
    }

    pub(crate) fn landed(&mut self, version: ContentVersion) {
        self.saved = self.saved.max(version);
    }

    pub(crate) fn take_unsaved(&mut self, version: ContentVersion, again: bool) -> bool {
        if version == self.saved || (!again && version == self.queued) {
            return false;
        }
        self.queued = version;
        true
    }

    pub(crate) fn due(&mut self, version: ContentVersion, in_gesture: bool, clock: f64) -> SaveDue {
        if version == self.queued {
            return SaveDue::Never;
        }
        if !in_gesture {
            return SaveDue::Now;
        }
        if self.last_change.0 != version {
            self.last_change = (version, clock);
            return SaveDue::After(Duration::from_secs_f64(GESTURE_REST_BEFORE_SAVING_SECS));
        }
        let rested = clock - self.last_change.1;
        if rested >= GESTURE_REST_BEFORE_SAVING_SECS {
            SaveDue::Now
        } else {
            SaveDue::After(Duration::from_secs_f64(GESTURE_REST_BEFORE_SAVING_SECS - rested))
        }
    }
}
