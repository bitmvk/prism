use super::{WriterJob, Written};
use crate::jobs::{Job, QueueForTheRunningJobs};
use crate::kept_file::entries_of;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

pub(super) const ACTS_ONE_CLEANUP_STEP_RUNS_AT_MOST: usize = 32;

type Act = Box<dyn FnOnce(&mut Plan) + Send>;

#[derive(Default)]
pub(super) struct Plan(Vec<Act>);

impl Plan {
    pub(super) fn then(&mut self, act: impl FnOnce(&mut Plan) + Send + 'static) {
        self.0.push(Box::new(act));
    }

    pub(super) fn then_for_each<T: Send + 'static>(
        &mut self,
        items: impl IntoIterator<Item = T>,
        act: impl Fn(T) + Clone + Send + 'static,
    ) {
        for item in items {
            let act = act.clone();
            self.then(move |_| act(item));
        }
    }

    pub(super) fn then_remove_each(&mut self, files: impl IntoIterator<Item = PathBuf>) {
        self.then_for_each(files, |path| super::remove_file(&path));
    }

    pub(super) fn then_for_each_entry_of(
        &mut self,
        dir: PathBuf,
        act: impl Fn(std::fs::DirEntry) + Clone + Send + 'static,
    ) {
        self.then(move |plan| plan.then_for_each(entries(&dir).unwrap_or_default(), act));
    }

    pub(super) fn then_remove_the_dir(&mut self, dir: PathBuf, what: &'static str) {
        self.then_for_each_entry_of(dir.clone(), |e| super::remove_file(&e.path()));
        self.then(move |_| {
            if let Err(e) = std::fs::remove_dir_all(&dir)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("prism: can't empty {what}: {e}");
            }
        });
    }
}

pub(super) fn entries(dir: &Path) -> Option<Vec<std::fs::DirEntry>> {
    entries_of(dir)
        .inspect_err(|e| eprintln!("prism: can't list {}: {e}", dir.display()))
        .ok()
}

pub(super) struct Cleanup {
    acts: VecDeque<Act>,
    finished: Written,
}

impl Cleanup {
    pub(super) fn new(plan: Plan, finished: Written) -> Self {
        Self {
            acts: plan.0.into(),
            finished,
        }
    }

    fn take_a_step(&mut self) -> bool {
        for _ in 0..ACTS_ONE_CLEANUP_STEP_RUNS_AT_MOST {
            let Some(act) = self.acts.pop_front() else {
                break;
            };
            let mut planned_by_the_act = Plan::default();
            act(&mut planned_by_the_act);
            for next in planned_by_the_act.0.into_iter().rev() {
                self.acts.push_front(next);
            }
        }
        self.acts.is_empty()
    }

    pub(super) fn into_job(
        mut self,
        key: WriterJob,
        queue: QueueForTheRunningJobs<WriterJob, Written>,
    ) -> Job<Written> {
        assert!(
            key.is_cleanup(),
            "only a cleanup runs in steps behind the records: {key:?}"
        );
        Box::new(move || {
            if self.take_a_step() {
                return Ok(self.finished);
            }
            let rest = self.into_job(key.clone(), queue.clone());
            queue.push_ahead_of_unless_queued(key, rest, WriterJob::is_cleanup);
            Ok(Written::CleanupGoesOn)
        })
    }
}
