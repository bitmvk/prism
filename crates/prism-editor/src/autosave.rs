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
    as_opened: ContentVersion,
    saved: ContentVersion,
    queued: ContentVersion,
    last_change: (ContentVersion, f64),
}

impl Autosave {
    pub(crate) fn opened(&mut self, version: ContentVersion, clock: f64) {
        *self = Self {
            as_opened: version,
            saved: version,
            queued: version,
            last_change: (version, clock),
        };
    }

    pub(crate) fn unchanged_since_opened(&self, version: ContentVersion) -> bool {
        version == self.as_opened
    }

    pub(crate) fn opened_over_edits_not_on_disk(&mut self) {
        self.saved = ContentVersion::BEFORE_ANY;
        self.queued = ContentVersion::BEFORE_ANY;
    }

    pub(crate) fn landed_in_the_order_queued(&mut self, version: ContentVersion) {
        self.saved = version;
    }

    pub(crate) fn take_unsaved(&mut self, version: ContentVersion, again: bool) -> bool {
        let no_other_version_on_its_way = self.queued == self.saved;
        if (version == self.saved && no_other_version_on_its_way)
            || (!again && version == self.queued)
        {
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
            SaveDue::After(Duration::from_secs_f64(
                GESTURE_REST_BEFORE_SAVING_SECS - rested,
            ))
        }
    }
}
