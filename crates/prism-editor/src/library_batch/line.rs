use crate::jobs::AppWake;
use crate::library::PhotoId;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Stage {
    Opening,
    Rendering,
    Encoding,
    Writing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GivenUp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItsEngine {
    Held,
    WasLost,
}

impl From<GivenUp> for String {
    fn from(_: GivenUp) -> Self {
        "the batch gave it up".into()
    }
}

struct Place {
    id: PhotoId,
    stage: Stage,
    given_up: bool,
}

pub(crate) struct ExportLine {
    places_oldest_first: Mutex<Vec<Place>>,
    moved: Condvar,
    wake: AppWake,
}

pub(crate) struct Turn {
    line: Arc<ExportLine>,
    id: PhotoId,
}

impl ExportLine {
    pub(crate) fn new(wake: AppWake) -> Arc<Self> {
        Arc::new(Self {
            places_oldest_first: Mutex::new(Vec::new()),
            moved: Condvar::new(),
            wake,
        })
    }

    fn places(&self) -> MutexGuard<'_, Vec<Place>> {
        self.places_oldest_first
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    #[cfg(test)]
    pub(crate) fn stage_of(&self, id: PhotoId) -> Option<Stage> {
        self.places().iter().find(|p| p.id == id).map(|p| p.stage)
    }

    pub(crate) fn join(self: &Arc<Self>, id: PhotoId) -> Turn {
        self.places().push(Place {
            id,
            stage: Stage::Opening,
            given_up: false,
        });
        Turn {
            line: self.clone(),
            id,
        }
    }

    pub(crate) fn leave(&self, id: PhotoId, its_engine: ItsEngine) -> bool {
        let mut places = self.places();
        let Some(at) = places.iter().position(|p| p.id == id) else {
            return false;
        };
        let left = places.remove(at);
        if its_engine == ItsEngine::WasLost && !left.given_up {
            give_up(&mut places[at..]);
        }
        drop(places);
        self.moved.notify_all();
        left.given_up
    }

    pub(crate) fn someone_is_opening(&self) -> bool {
        self.places()
            .iter()
            .any(|p| !p.given_up && p.stage == Stage::Opening)
    }

    pub(crate) fn give_up_behind_the_one_under_way(&self) {
        let mut places = self.places();
        let Some(under_way) = places.iter().position(|p| !p.given_up) else {
            return;
        };
        give_up(&mut places[under_way + 1..]);
        drop(places);
        self.moved.notify_all();
    }
}

fn give_up(places: &mut [Place]) {
    for place in places {
        place.given_up = true;
    }
}

impl Turn {
    pub(crate) fn reach(&self, stage: Stage) -> Result<(), GivenUp> {
        let line = &self.line;
        let mut places = line.places();
        loop {
            let at = places
                .iter()
                .position(|p| p.id == self.id)
                .expect("only a photo in the line moves along it");
            if places[at].given_up {
                return Err(GivenUp);
            }
            if places[..at].iter().all(|ahead| ahead.stage > stage) {
                places[at].stage = stage;
                break;
            }
            places = line.moved.wait(places).unwrap_or_else(|p| p.into_inner());
        }
        drop(places);
        line.moved.notify_all();
        line.wake.wake();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    const LONG_ENOUGH_TO_HAVE_MOVED: Duration = Duration::from_millis(50);
    const NEVER: Duration = Duration::from_secs(5);

    fn reaching(turn: Turn, stages: &'static [Stage]) -> Receiver<Result<Stage, GivenUp>> {
        let (reached, hear) = channel();
        std::thread::spawn(move || {
            for &stage in stages {
                let moved = turn.reach(stage).map(|()| stage);
                let stop = moved.is_err();
                if reached.send(moved).is_err() || stop {
                    return;
                }
            }
        });
        hear
    }

    #[test]
    fn a_photo_enters_a_stage_only_once_every_older_one_is_past_it() {
        let line = ExportLine::new(AppWake::default());
        let older = line.join(PhotoId::numbered(1));
        let younger = reaching(
            line.join(PhotoId::numbered(2)),
            &[Stage::Rendering, Stage::Encoding, Stage::Writing],
        );
        assert!(younger.recv_timeout(LONG_ENOUGH_TO_HAVE_MOVED).is_err());

        older.reach(Stage::Rendering).unwrap();
        assert!(
            younger.recv_timeout(LONG_ENOUGH_TO_HAVE_MOVED).is_err(),
            "one photo renders at a time"
        );
        older.reach(Stage::Encoding).unwrap();
        assert_eq!(younger.recv_timeout(NEVER), Ok(Ok(Stage::Rendering)));
        assert!(
            younger.recv_timeout(LONG_ENOUGH_TO_HAVE_MOVED).is_err(),
            "one photo encodes at a time"
        );
        older.reach(Stage::Writing).unwrap();
        assert_eq!(younger.recv_timeout(NEVER), Ok(Ok(Stage::Encoding)));
        assert!(
            younger.recv_timeout(LONG_ENOUGH_TO_HAVE_MOVED).is_err(),
            "files are written in the batch's order"
        );
        assert!(!line.leave(PhotoId::numbered(1), ItsEngine::Held));
        assert_eq!(younger.recv_timeout(NEVER), Ok(Ok(Stage::Writing)));
    }

    #[test]
    fn giving_up_spares_the_one_under_way_and_releases_those_waiting_behind_it() {
        let line = ExportLine::new(AppWake::default());
        let under_way = line.join(PhotoId::numbered(1));
        let waiting = reaching(line.join(PhotoId::numbered(2)), &[Stage::Rendering]);
        let opening = line.join(PhotoId::numbered(3));
        assert!(line.someone_is_opening());

        line.give_up_behind_the_one_under_way();

        assert_eq!(waiting.recv_timeout(NEVER), Ok(Err(GivenUp)));
        assert_eq!(opening.reach(Stage::Rendering), Err(GivenUp));
        assert_eq!(under_way.reach(Stage::Writing), Ok(()));
        assert!(
            !line.someone_is_opening(),
            "a given up photo holds no other one back"
        );
        assert!(!line.leave(PhotoId::numbered(1), ItsEngine::Held));
        assert!(line.leave(PhotoId::numbered(2), ItsEngine::Held));
        let retried = line.join(PhotoId::numbered(1));
        line.give_up_behind_the_one_under_way();
        assert!(
            !line.leave(retried.id, ItsEngine::Held),
            "a given up photo still in the line is not the one under way"
        );
    }

    #[test]
    fn a_lost_engine_gives_up_those_behind_unless_its_own_photo_was_already_given_up() {
        let line = ExportLine::new(AppWake::default());
        let [first, second] = [1, 2].map(PhotoId::numbered);
        line.join(first);
        line.join(second);
        assert!(!line.leave(first, ItsEngine::WasLost));
        let retried = line.join(first);
        assert!(line.leave(second, ItsEngine::WasLost));
        assert_eq!(
            retried.reach(Stage::Rendering),
            Ok(()),
            "what a given up photo lost is no reason to give up the retry behind it"
        );
    }
}
