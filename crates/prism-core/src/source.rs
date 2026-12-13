use crate::cache::Caches;
use crate::io::SourceImage;
use crate::lock::Leaf;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

#[derive(Clone)]
#[must_use = "the source closes when its last handle drops"]
pub struct Source(Arc<Opened>);

impl Source {
    pub fn image(&self) -> &Arc<SourceImage> {
        &self.0.image
    }
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Source").field(&self.0.image.id).finish()
    }
}

pub(crate) struct Opened {
    image: Arc<SourceImage>,
    binned: std::sync::OnceLock<Option<Arc<SourceImage>>>,
    table: Arc<SourceTable>,
}

impl Opened {
    pub(crate) fn image(&self) -> &Arc<SourceImage> {
        &self.image
    }

    pub(crate) fn binned(
        &self,
        bin: impl FnOnce(&SourceImage) -> Option<SourceImage>,
    ) -> Option<Arc<SourceImage>> {
        self.binned
            .get_or_init(|| bin(&self.image).map(Arc::new))
            .clone()
    }

    pub(crate) fn binned_if_built(&self) -> Option<Arc<SourceImage>> {
        self.binned.get().cloned().flatten()
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let id = &self.image.id.0;
        let released = {
            let mut open = self.table.open.lock();
            let still_this_one = open
                .get(id)
                .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self));
            if still_this_one {
                open.remove(id);
            }
            still_this_one
        };
        if released {
            self.table.forget_everywhere(id);
        }
    }
}

#[derive(Default)]
pub(crate) struct SourceTable {
    open: Leaf<HashMap<String, Weak<Opened>>>,
    caches: Leaf<Vec<Weak<Caches>>>,
}

impl SourceTable {
    pub(crate) fn caches_follow(&self, caches: &Arc<Caches>) {
        self.caches.lock().push(Arc::downgrade(caches));
    }

    pub(crate) fn insert(self: &Arc<Self>, image: SourceImage) -> Source {
        let id = image.id.0.clone();
        let mut open = self.open.lock();
        let live = open.get(&id).and_then(Weak::upgrade);
        if let Some(same) = live
            .as_ref()
            .filter(|live| live.image.content_hash == image.content_hash)
        {
            let shared = Source(same.clone());
            drop(open);
            return shared;
        }
        let opened = Arc::new(Opened {
            image: Arc::new(image),
            binned: std::sync::OnceLock::new(),
            table: self.clone(),
        });
        let replaced = open.insert(id.clone(), Arc::downgrade(&opened)).is_some();
        drop(open);
        drop(live);
        if replaced {
            self.forget_everywhere(&id);
        }
        Source(opened)
    }

    pub(crate) fn get(&self, id: &str) -> Option<Arc<Opened>> {
        self.open.lock().get(id).and_then(Weak::upgrade)
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn len(&self) -> usize {
        self.open
            .lock()
            .values()
            .filter(|w| w.strong_count() > 0)
            .count()
    }

    fn forget_everywhere(&self, id: &str) {
        let following: Vec<Arc<Caches>> = self
            .caches
            .lock()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for caches in following {
            caches.forget_source(id);
        }
    }
}
