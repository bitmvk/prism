use crate::exec::{CachedFrame, LayerRaster, RangeInput};
use crate::gpu::Img;
use crate::io::SourceImage;
use crate::params::BlobRef;
use crate::plan::{Layout, Uniforms};
use crate::resolve::Resolved;
use crate::tool::{CpuImage, ProbeValue};
use crate::util::{ContentHash, LockExt, Lru, mix};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};

pub(crate) struct Key<K> {
    source: Arc<str>,
    hash: u64,
    kind: PhantomData<fn() -> K>,
}

impl<K> Key<K> {
    fn new(source: Arc<str>, hash: u64) -> Self {
        Self {
            source,
            hash,
            kind: PhantomData,
        }
    }

    pub(crate) fn then(&self, more: impl ContentHash) -> Self {
        Self::new(self.source.clone(), mix(self.hash, more.content_hash()))
    }

    pub(crate) fn derive<L>(&self, more: impl ContentHash) -> Key<L> {
        Key::new(self.source.clone(), mix(self.hash, more.content_hash()))
    }
}

impl<K> Clone for Key<K> {
    fn clone(&self) -> Self {
        Self::new(self.source.clone(), self.hash)
    }
}

impl<K> PartialEq for Key<K> {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.source == other.source
    }
}

impl<K> Eq for Key<K> {}

impl<K> Hash for Key<K> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.source.hash(state);
        self.hash.hash(state);
    }
}

impl<K> std::fmt::Debug for Key<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Key({}, {:016x})", self.source, self.hash)
    }
}

pub(crate) struct SourceInputs {
    id: Arc<str>,
    hash: u64,
}

impl SourceInputs {
    pub(crate) fn of(src: &SourceImage) -> Self {
        Self {
            id: src.id.0.as_str().into(),
            hash: (src.content_hash, src.size, src.proxy_bin_factor()).content_hash(),
        }
    }

    pub(crate) fn key<K>(&self, rest: impl ContentHash) -> Key<K> {
        Key::new(self.id.clone(), mix(self.hash, rest.content_hash()))
    }
}

pub(crate) struct DevelopInputs {
    source: SourceInputs,
    hash: u64,
}

impl DevelopInputs {
    pub(crate) fn of(src: &SourceImage, res: &Resolved, data_gen: u64) -> Self {
        Self::with_raw_key(src, res, res.raw_key(), data_gen)
    }

    pub(crate) fn with_raw_key(src: &SourceImage, res: &Resolved, raw_key: u64, data_gen: u64) -> Self {
        let source = SourceInputs::of(src);
        let hash = mix(source.hash, (data_gen, res.working_key(), raw_key).content_hash());
        Self { source, hash }
    }

    pub(crate) fn key<K>(&self, rest: impl ContentHash) -> Key<K> {
        Key::new(self.source.id.clone(), mix(self.hash, rest.content_hash()))
    }

    pub(crate) fn content(&self) -> u64 {
        self.hash
    }
}

pub(crate) enum FrameKey {}
pub(crate) enum MaskLayerKey {}
pub(crate) enum RangeInputKey {}
pub(crate) enum RangeMaskKey {}
pub(crate) enum ProbeInputKey {}
pub(crate) enum ProbeStatKey {}
pub(crate) enum LayoutKey {}
pub(crate) enum UniformsKey {}
pub(crate) enum UploadKey {}

pub(crate) trait Cached: Sized {
    type Value: Clone;
    fn lru(caches: &Caches) -> &Mutex<Lru<Key<Self>, Self::Value>>;
}

macro_rules! cached {
    ($kind:ty => $value:ty, $field:ident) => {
        impl Cached for $kind {
            type Value = $value;
            fn lru(caches: &Caches) -> &Mutex<Lru<Key<Self>, $value>> {
                &caches.$field
            }
        }
    };
}

cached!(FrameKey => CachedFrame, frames);
cached!(MaskLayerKey => LayerRaster, mask_layers);
cached!(RangeInputKey => RangeInput, range_inputs);
cached!(RangeMaskKey => Img, range_masks);
cached!(ProbeInputKey => Arc<CpuImage>, probe_inputs);
cached!(ProbeStatKey => Arc<ProbeValue>, probe_stats);
cached!(LayoutKey => Arc<Layout>, layouts);
cached!(UniformsKey => Arc<Uniforms>, uniforms);
cached!(UploadKey => Img, uploads);

pub(crate) struct ProxyEntry {
    pub(crate) key: u64,
    pub(crate) content_key: u64,
    pub(crate) scale: f32,
    pub(crate) img: Img,
}

pub(crate) type ProxySlot = (Arc<str>, bool);

struct Budgets {
    frames: u64,
    uploads: u64,
    mask_layers: u64,
    range_inputs: u64,
    range_masks: u64,
    probe_inputs: u64,
    probe_stats: u64,
    layouts: u64,
    uniforms: u64,
    blob_textures: u64,
}

impl Budgets {
    fn split(total: u64) -> Self {
        const MASK_LAYERS: u64 = 64 << 20;
        const RANGE_INPUTS: u64 = 64 << 20;
        const RANGE_MASKS: u64 = 128 << 20;
        const PROBE_INPUTS: u64 = 8 << 20;
        const PROBE_STATS: u64 = 8 << 20;
        const LAYOUTS: u64 = 1 << 20;
        const UNIFORMS: u64 = 32 << 20;
        const BLOB_TEXTURES: u64 = 64 << 20;
        let half = total / 2;
        Self {
            frames: total,
            uploads: half,
            mask_layers: MASK_LAYERS.min(half),
            range_inputs: RANGE_INPUTS.min(half),
            range_masks: RANGE_MASKS.min(half),
            probe_inputs: PROBE_INPUTS.min(half),
            probe_stats: PROBE_STATS.min(half),
            layouts: LAYOUTS.min(half),
            uniforms: UNIFORMS.min(half),
            blob_textures: BLOB_TEXTURES.min(half),
        }
    }
}

pub(crate) struct Caches {
    budget: Mutex<u64>,
    frames: Mutex<Lru<Key<FrameKey>, CachedFrame>>,
    mask_layers: Mutex<Lru<Key<MaskLayerKey>, LayerRaster>>,
    range_inputs: Mutex<Lru<Key<RangeInputKey>, RangeInput>>,
    range_masks: Mutex<Lru<Key<RangeMaskKey>, Img>>,
    probe_inputs: Mutex<Lru<Key<ProbeInputKey>, Arc<CpuImage>>>,
    probe_stats: Mutex<Lru<Key<ProbeStatKey>, Arc<ProbeValue>>>,
    layouts: Mutex<Lru<Key<LayoutKey>, Arc<Layout>>>,
    uniforms: Mutex<Lru<Key<UniformsKey>, Arc<Uniforms>>>,
    uploads: Mutex<Lru<Key<UploadKey>, Img>>,
    blob_textures: Mutex<Lru<BlobRef, Img>>,
    proxies: Mutex<HashMap<ProxySlot, ProxyEntry>>,
    analysis_bases: Mutex<HashMap<Arc<str>, ProxyEntry>>,
}

impl Caches {
    pub(crate) fn new(budget: u64) -> Self {
        let b = Budgets::split(budget);
        Self {
            budget: Mutex::new(budget),
            frames: Mutex::new(Lru::new(b.frames)),
            mask_layers: Mutex::new(Lru::new(b.mask_layers)),
            range_inputs: Mutex::new(Lru::new(b.range_inputs)),
            range_masks: Mutex::new(Lru::new(b.range_masks)),
            probe_inputs: Mutex::new(Lru::new(b.probe_inputs)),
            probe_stats: Mutex::new(Lru::new(b.probe_stats)),
            layouts: Mutex::new(Lru::new(b.layouts)),
            uniforms: Mutex::new(Lru::new(b.uniforms)),
            uploads: Mutex::new(Lru::new(b.uploads)),
            blob_textures: Mutex::new(Lru::new(b.blob_textures)),
            proxies: Mutex::default(),
            analysis_bases: Mutex::default(),
        }
    }

    pub(crate) fn set_budget(&self, budget: u64) {
        let b = Budgets::split(budget);
        *self.budget.lock_ok() = budget;
        self.frames.lock_ok().set_budget(b.frames);
        self.mask_layers.lock_ok().set_budget(b.mask_layers);
        self.range_inputs.lock_ok().set_budget(b.range_inputs);
        self.range_masks.lock_ok().set_budget(b.range_masks);
        self.probe_inputs.lock_ok().set_budget(b.probe_inputs);
        self.probe_stats.lock_ok().set_budget(b.probe_stats);
        self.layouts.lock_ok().set_budget(b.layouts);
        self.uniforms.lock_ok().set_budget(b.uniforms);
        self.uploads.lock_ok().set_budget(b.uploads);
        self.blob_textures.lock_ok().set_budget(b.blob_textures);
    }

    pub(crate) fn budget(&self) -> u64 {
        *self.budget.lock_ok()
    }

    pub(crate) fn get<K: Cached>(&self, key: &Key<K>) -> Option<K::Value> {
        K::lru(self).lock_ok().get(key)
    }

    pub(crate) fn put<K: Cached>(&self, key: Key<K>, value: K::Value, bytes: u64) {
        K::lru(self).lock_ok().put(key, value, bytes);
    }

    pub(crate) fn get_or_build<K: Cached, E>(
        &self,
        key: Key<K>,
        build: impl FnOnce() -> Result<(K::Value, u64), E>,
    ) -> Result<K::Value, E> {
        if let Some(hit) = self.get(&key) {
            return Ok(hit);
        }
        let (value, bytes) = build()?;
        self.put(key, value.clone(), bytes);
        Ok(value)
    }

    pub(crate) fn blob_texture(&self, blob: &BlobRef, build: impl FnOnce() -> Option<Img>) -> Option<Img> {
        if let Some(hit) = self.blob_textures.lock_ok().get(blob) {
            return Some(hit);
        }
        let img = build()?;
        let bytes = crate::exec::img_bytes(&img);
        self.blob_textures.lock_ok().put(blob.clone(), img.clone(), bytes);
        Some(img)
    }

    pub(crate) fn proxy<T>(&self, slot: &ProxySlot, read: impl FnOnce(Option<&ProxyEntry>) -> T) -> T {
        read(self.proxies.lock_ok().get(slot))
    }

    pub(crate) fn keep_proxy(&self, slot: ProxySlot, entry: ProxyEntry) {
        let mut proxies = self.proxies.lock_ok();
        let (id, binned) = slot.clone();
        proxies.insert(slot, entry);
        if !binned {
            proxies.remove(&(id, true));
        }
    }

    pub(crate) fn analysis_base(&self, source: &str, key: u64) -> Option<Img> {
        self.analysis_bases
            .lock_ok()
            .get(source)
            .filter(|e| e.key == key)
            .map(|e| e.img.clone())
    }

    pub(crate) fn keep_analysis_base(&self, source: Arc<str>, entry: ProxyEntry) {
        self.analysis_bases.lock_ok().insert(source, entry);
    }

    pub(crate) fn clear(&self) {
        self.frames.lock_ok().clear();
        self.mask_layers.lock_ok().clear();
        self.range_inputs.lock_ok().clear();
        self.range_masks.lock_ok().clear();
        self.probe_inputs.lock_ok().clear();
        self.probe_stats.lock_ok().clear();
        self.layouts.lock_ok().clear();
        self.uniforms.lock_ok().clear();
        self.uploads.lock_ok().clear();
        self.blob_textures.lock_ok().clear();
        self.proxies.lock_ok().clear();
        self.analysis_bases.lock_ok().clear();
    }

    pub(crate) fn forget_source(&self, id: &str) {
        fn drop_source<K: Cached>(caches: &Caches, id: &str) {
            K::lru(caches).lock_ok().retain(|k| &*k.source != id);
        }
        drop_source::<FrameKey>(self, id);
        drop_source::<MaskLayerKey>(self, id);
        drop_source::<RangeInputKey>(self, id);
        drop_source::<RangeMaskKey>(self, id);
        drop_source::<ProbeInputKey>(self, id);
        drop_source::<ProbeStatKey>(self, id);
        drop_source::<LayoutKey>(self, id);
        drop_source::<UniformsKey>(self, id);
        drop_source::<UploadKey>(self, id);
        self.proxies.lock_ok().retain(|(source, _), _| &**source != id);
        self.analysis_bases.lock_ok().remove(id);
    }

    pub(crate) fn upload_stats(&self) -> (usize, u64) {
        let uploads = self.uploads.lock_ok();
        (uploads.len(), uploads.bytes())
    }

    pub(crate) fn frame_stats(&self) -> (usize, u64) {
        let frames = self.frames.lock_ok();
        (frames.len(), frames.bytes())
    }

    pub(crate) fn proxy_bytes(&self) -> u64 {
        self.proxies
            .lock_ok()
            .values()
            .map(|e| crate::exec::img_bytes(&e.img))
            .sum()
    }

    pub(crate) fn forget_uploads(&self) {
        self.uploads.lock_ok().clear();
    }
}
