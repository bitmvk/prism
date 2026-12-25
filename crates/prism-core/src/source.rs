use crate::cache::Caches;
use crate::gpu::Staging;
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
        let (released, was_the_last_one_open) = {
            let mut open = self.table.open.lock();
            let still_this_one = open
                .get(id)
                .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self));
            if still_this_one {
                open.remove(id);
            }
            (still_this_one, open.is_empty())
        };
        if released {
            self.table.forget_everywhere(id);
        }
        if was_the_last_one_open {
            self.table.release_staging_everywhere();
        }
    }
}

#[derive(Default)]
pub(crate) struct SourceTable {
    open: Leaf<HashMap<String, Weak<Opened>>>,
    followers: Leaf<Vec<Follower>>,
}

struct Follower {
    caches: Weak<Caches>,
    staging: Weak<Staging>,
}

impl SourceTable {
    pub(crate) fn memory_follows(&self, caches: &Arc<Caches>, staging: &Arc<Staging>) {
        let mut followers = self.followers.lock();
        followers.retain(|follower| follower.caches.strong_count() > 0);
        followers.push(Follower {
            caches: Arc::downgrade(caches),
            staging: Arc::downgrade(staging),
        });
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
        for caches in self.still_alive(|follower| &follower.caches) {
            caches.forget_source(id);
        }
    }

    fn release_staging_everywhere(&self) {
        for staging in self.still_alive(|follower| &follower.staging) {
            staging.release();
        }
    }

    fn still_alive<T>(&self, part: impl Fn(&Follower) -> &Weak<T>) -> Vec<Arc<T>> {
        (self.followers.lock().iter())
            .filter_map(|follower| part(follower).upgrade())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use crate::geom::Size;
    use crate::gpu::Img;
    use crate::testing::{add_photo, rgb_source};

    fn upload_enough_to_keep_staging(eng: &Engine) {
        let size = Size::new(1024, 1024);
        let img = Img::new(eng.gpu(), size, wgpu::TextureFormat::R32Float, "large");
        img.fill_rows(eng.gpu(), |_, row: &mut [f32]| row.fill(1.0));
    }

    #[test]
    fn memory_of_an_engine_that_is_gone_is_no_longer_followed() {
        let registry = || crate::registry::Registry::new(crate::registry::DeviceLimits::DESKTOP);
        let eng = crate::engine::KeyedEngine::new(crate::testing::gpu(), registry()).engine;
        for _ in 0..3 {
            drop(eng.with_registry(registry()));
        }
        let _alive = eng.with_registry(registry());
        let photo = add_photo(&eng, rgb_source("photo", Size::new(8, 8), |_, _| [0.5; 3]));
        assert_eq!(photo.handle.0.table.followers.lock().len(), 2);
    }

    #[test]
    fn upload_staging_lives_until_the_last_open_source_of_every_engine_closes() {
        let eng = crate::engine::KeyedEngine::new(
            crate::testing::gpu(),
            crate::registry::Registry::new(crate::registry::DeviceLimits::DESKTOP),
        )
        .engine;
        let sibling = eng.with_registry(crate::registry::Registry::new(
            crate::registry::DeviceLimits::DESKTOP,
        ));
        let engines = [&eng, &sibling.engine];
        let copying = || engines.map(|eng| eng.gpu().staging().uploads_copying());
        let size = Size::new(8, 8);
        let first = add_photo(&eng, rgb_source("first", size, |_, _| [0.5; 3]));
        let second = add_photo(&eng, rgb_source("second", size, |_, _| [0.5; 3]));
        engines.into_iter().for_each(upload_enough_to_keep_staging);
        assert_eq!(copying(), [1, 1]);
        drop(first);
        assert_eq!(copying(), [1, 1], "another photo is still open");
        drop(second);
        assert_eq!(copying(), [0, 0], "no photo is open");
    }

    #[test]
    fn a_finished_render_keeps_one_upload_buffer() {
        const UPLOADED_IN_SEVERAL_BANDS: Size = Size::new(2048, 1536);
        let eng = crate::engine::KeyedEngine::new(
            crate::testing::gpu(),
            crate::registry::Registry::new(crate::registry::DeviceLimits::DESKTOP),
        )
        .engine;
        let photo = add_photo(
            &eng,
            rgb_source("several bands", UPLOADED_IN_SEVERAL_BANDS, |_, _| [0.5; 3]),
        );
        let request = crate::RenderRequest::full(crate::RenderScale::SOURCE);
        let render = crate::render::Render::final_render(request);
        (eng.render(&photo, &render, crate::render::Working)).unwrap();
        assert_eq!(eng.gpu().staging().uploads_copying(), 1);
    }
}
