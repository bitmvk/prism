use crate::edit::{BlobContent, InstanceId};
use crate::error::{ToolFailure, ToolFailures};
use crate::exec::{CachedFramePixels, FramePixels, LayerRaster, RangeInput, Region};
use crate::gpu::{Img, LutVolume, RecordingKit, ScratchPool};
use crate::io::SourceImage;
use crate::lock::Leaf;
use crate::params::Params;
use crate::plan::{Layout, Uniforms};
use crate::resolve::RunView;
use crate::tool::{CpuImage, ParamReads, ProbeValue, ReachPx, Recorded};
use crate::util::{ContentHash, Lru, mix};
use crate::wgsl::Resources;
use std::any::Any;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::sync::{Arc, Weak};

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

    pub(crate) fn digest(&self) -> u64 {
        self.hash
    }

    pub(crate) fn of_content(content: u64) -> Self {
        static SHARED_BY_EVERY_SOURCE: std::sync::OnceLock<Arc<str>> = std::sync::OnceLock::new();
        Self::new(
            SHARED_BY_EVERY_SOURCE.get_or_init(|| "".into()).clone(),
            content,
        )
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

#[derive(Clone)]
pub(crate) struct SourceInputs {
    id: Arc<str>,
    hash: u64,
}

impl SourceInputs {
    pub(crate) fn of(src: &SourceImage) -> Self {
        Self {
            id: src.id.0.as_str().into(),
            hash: (src.content_hash, src.size, src.bin_factor()).content_hash(),
        }
    }

    pub(crate) fn key<K>(&self, rest: impl ContentHash) -> Key<K> {
        Key::new(self.id.clone(), mix(self.hash, rest.content_hash()))
    }

    pub(crate) fn id(&self) -> Arc<str> {
        self.id.clone()
    }
}

#[derive(Clone)]
pub(crate) struct WorkingInputs {
    source: SourceInputs,
    hash: u64,
}

impl WorkingInputs {
    pub(crate) fn of(src: &SourceImage, res: RunView, data_gen: u64) -> Self {
        let source = SourceInputs::of(src);
        let hash = mix(source.hash, (data_gen, res.working_key()).content_hash());
        Self { source, hash }
    }

    pub(crate) fn source(&self) -> &SourceInputs {
        &self.source
    }

    pub(crate) fn key<K>(&self, rest: impl ContentHash) -> Key<K> {
        Key::new(self.source.id.clone(), mix(self.hash, rest.content_hash()))
    }

    pub(crate) fn developed_by(&self, raw_key: u64) -> DevelopInputs {
        DevelopInputs {
            source: self.source.id.clone(),
            hash: mix(self.hash, raw_key),
        }
    }
}

#[derive(Clone)]
pub(crate) struct DevelopInputs {
    source: Arc<str>,
    hash: u64,
}

impl DevelopInputs {
    pub(crate) fn of(src: &SourceImage, res: RunView, data_gen: u64) -> Self {
        Self::with_raw_key(src, res, res.raw_key(), data_gen)
    }

    pub(crate) fn with_raw_key(
        src: &SourceImage,
        res: RunView,
        raw_key: u64,
        data_gen: u64,
    ) -> Self {
        WorkingInputs::of(src, res, data_gen).developed_by(raw_key)
    }

    pub(crate) fn key<K>(&self, rest: impl ContentHash) -> Key<K> {
        Key::new(self.source.clone(), mix(self.hash, rest.content_hash()))
    }
}

pub(crate) enum FrameKey {}
pub(crate) enum MaskLayerKey {}
pub(crate) enum RangeInputKey {}
pub(crate) enum RangeMaskKey {}
pub(crate) enum ProbeInputKey {}
pub(crate) enum ProbeSiteKey {}
pub(crate) enum LayoutKey {}
pub(crate) enum UniformsKey {}
pub(crate) enum UploadKey {}
pub(crate) enum ProxyContentKey {}
pub(crate) enum ProxyKey {}
pub(crate) enum AnalysisBaseKey {}
pub(crate) enum AtlasKey {}
pub(crate) enum LutKey {}
pub(crate) enum DataKey {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadAgain {
    ByLaterStepsOfTheRender,
    OnlyByLaterRenders,
}

pub(crate) trait Cached: Sized {
    type Value: Send + Sync + 'static;
    const READ_AGAIN: ReadAgain;
    fn lru(caches: &Caches) -> &Leaf<Lru<Key<Self>, Self::Value>>;
}

macro_rules! cached {
    ($kind:ty => $value:ty, $field:ident, $read_again:ident) => {
        impl Cached for $kind {
            type Value = $value;
            const READ_AGAIN: ReadAgain = ReadAgain::$read_again;
            fn lru(caches: &Caches) -> &Leaf<Lru<Key<Self>, $value>> {
                &caches.$field
            }
        }
    };
}

cached!(FrameKey => CachedFramePixels, frames, OnlyByLaterRenders);
cached!(MaskLayerKey => LayerRaster, mask_layers, OnlyByLaterRenders);
cached!(UploadKey => Img, uploads, OnlyByLaterRenders);
cached!(RangeInputKey => RangeInput, range_inputs, ByLaterStepsOfTheRender);
cached!(RangeMaskKey => Img, range_masks, ByLaterStepsOfTheRender);
cached!(ProbeInputKey => CpuImage, probe_inputs, ByLaterStepsOfTheRender);
cached!(ProbeSiteKey => ProbeOutcomes, probe_stats, ByLaterStepsOfTheRender);

#[derive(Clone)]
pub(crate) enum ProbeOutcome {
    Computed(Arc<ProbeValue>),
    Failed(ToolFailure),
}

impl ProbeOutcome {
    const FAILURE_BYTES: u64 = 256;

    fn bytes(&self) -> u64 {
        match self {
            ProbeOutcome::Computed(value) => 64 + 4 * value.data.len() as u64,
            ProbeOutcome::Failed(_) => Self::FAILURE_BYTES,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct ProbeOutcomes(Vec<ProbeOutcomeFor>);

#[derive(Clone)]
struct ProbeOutcomeFor {
    reads: ParamReads,
    values_read: u64,
    outcome: ProbeOutcome,
}

impl ProbeOutcomes {
    const KEPT_PER_SITE: usize = 8;

    fn position_for(&self, params: &Params) -> Option<usize> {
        self.0
            .iter()
            .position(|o| o.reads.values_in(params) == o.values_read)
    }

    fn promoted(&self, at: usize) -> Self {
        let mut outcomes = self.0.clone();
        let hit = outcomes.remove(at);
        outcomes.insert(0, hit);
        Self(outcomes)
    }

    fn with(&self, params: &Params, recorded: Recorded<ProbeOutcome>) -> Self {
        let newest = ProbeOutcomeFor {
            values_read: recorded.reads.values_in(params),
            reads: recorded.reads,
            outcome: recorded.value,
        };
        Self(
            std::iter::once(newest)
                .chain(self.0.iter().cloned())
                .take(Self::KEPT_PER_SITE)
                .collect(),
        )
    }

    fn bytes(&self) -> u64 {
        self.0.iter().map(|o| o.outcome.bytes()).sum()
    }
}

impl Caches {
    pub(crate) fn probe_outcome(
        &self,
        site: &Key<ProbeSiteKey>,
        params: &Params,
        hold: &Hold,
    ) -> Option<ProbeOutcome> {
        let outcomes = self.get(site, hold)?;
        let at = outcomes.position_for(params)?;
        let hit = outcomes.0[at].outcome.clone();
        if at > 0 {
            let promoted = outcomes.promoted(at);
            let bytes = promoted.bytes();
            drop(self.put(site.clone(), promoted, bytes, hold));
        }
        Some(hit)
    }

    pub(crate) fn remember_probe(
        &self,
        site: Key<ProbeSiteKey>,
        params: &Params,
        recorded: Recorded<ProbeOutcome>,
        hold: &Hold,
    ) {
        let earlier = self
            .get(&site, hold)
            .map(|o| (*o).clone())
            .unwrap_or_default();
        let outcomes = earlier.with(params, recorded);
        let bytes = outcomes.bytes();
        drop(self.put(site, outcomes, bytes, hold));
    }
}
cached!(LayoutKey => Layout, layouts, ByLaterStepsOfTheRender);
cached!(UniformsKey => Uniforms, uniforms, ByLaterStepsOfTheRender);
cached!(AtlasKey => Img, atlases, ByLaterStepsOfTheRender);
cached!(LutKey => LutVolume, luts, ByLaterStepsOfTheRender);
cached!(DataKey => wgpu::Buffer, data_buffers, ByLaterStepsOfTheRender);

pub(crate) struct ProxyEntry {
    pub(crate) key: Key<ProxyKey>,
    pub(crate) content_key: Key<ProxyContentKey>,
    pub(crate) scale: crate::scale::ReadScale,
    pub(crate) img: Img,
}

pub(crate) struct AnalysisBase {
    pub(crate) key: Key<AnalysisBaseKey>,
    pub(crate) reader: AnalysisReader,
    pub(crate) developed_directly: bool,
    pub(crate) img: Img,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub(crate) enum AnalysisReader {
    RangeMasks,
    Probes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) enum AnalysisDevelop {
    DirectOrFromACachedProxy,
    AlwaysDirect,
}

impl AnalysisDevelop {
    pub(crate) const ALL: [Self; 2] = [Self::DirectOrFromACachedProxy, Self::AlwaysDirect];
}

type AnalysisSlot = (Arc<str>, AnalysisReader);

pub(crate) type ProxySlot = (Arc<str>, bool);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Store {
    Frames,
    Uploads,
    MaskLayers,
    RangeInputs,
    RangeMasks,
    ProbeInputs,
    ProbeStats,
    Layouts,
    Uniforms,
    BlobTextures,
    Proxies,
    AnalysisBases,
    Atlases,
    Luts,
    DataBuffers,
    Scratch,
}

const MIB: u64 = 1 << 20;

impl Store {
    pub(crate) const ALL: [Store; 16] = [
        Store::Frames,
        Store::Uploads,
        Store::MaskLayers,
        Store::RangeInputs,
        Store::RangeMasks,
        Store::ProbeInputs,
        Store::ProbeStats,
        Store::Layouts,
        Store::Uniforms,
        Store::BlobTextures,
        Store::Proxies,
        Store::AnalysisBases,
        Store::Atlases,
        Store::Luts,
        Store::DataBuffers,
        Store::Scratch,
    ];

    fn lends_to_a_drag(self) -> bool {
        !matches!(self, Store::Frames | Store::MaskLayers | Store::Scratch)
    }

    const fn phone_share(self) -> u64 {
        match self {
            Store::Frames => 76 * MIB,
            Store::Uploads => 64 * MIB,
            Store::MaskLayers => 40 * MIB,
            Store::RangeInputs => 64 * MIB,
            Store::RangeMasks => 128 * MIB,
            Store::ProbeInputs => 8 * MIB,
            Store::ProbeStats => 8 * MIB,
            Store::Layouts => 4 * MIB,
            Store::Uniforms => 2 * MIB,
            Store::BlobTextures => LARGEST_BLOB_TEXTURE,
            Store::Proxies => 64 * MIB,
            Store::AnalysisBases => 64 * MIB,
            Store::Atlases => 4 * MIB,
            Store::Luts => 6 * MIB,
            Store::DataBuffers => 4 * MIB,
            Store::Scratch => crate::gpu::ENCODER_RETAINS_AT_MOST,
        }
    }

    const fn desktop_share(self) -> u64 {
        match self {
            Store::Frames => 256 * MIB,
            Store::Uploads => 128 * MIB,
            Store::MaskLayers => 64 * MIB,
            Store::RangeInputs => 64 * MIB,
            Store::RangeMasks => 128 * MIB,
            Store::ProbeInputs => 8 * MIB,
            Store::ProbeStats => 8 * MIB,
            Store::Layouts => 8 * MIB,
            Store::Uniforms => 4 * MIB,
            Store::BlobTextures => LARGEST_BLOB_TEXTURE,
            Store::Proxies => 256 * MIB,
            Store::AnalysisBases => 128 * MIB,
            Store::Atlases => 8 * MIB,
            Store::Luts => 12 * MIB,
            Store::DataBuffers => 8 * MIB,
            Store::Scratch => 192 * MIB,
        }
    }

    const fn low_ram_phone_share(self) -> u64 {
        match self {
            Store::Frames => 40 * MIB,
            Store::Proxies => 36 * MIB,
            Store::Uploads => 20 * MIB,
            Store::Scratch => 36 * MIB,
            Store::RangeMasks => 24 * MIB,
            Store::RangeInputs => 16 * MIB,
            Store::AnalysisBases => 16 * MIB,
            Store::MaskLayers => 12 * MIB,
            Store::BlobTextures => 16 * MIB,
            Store::ProbeInputs => 2 * MIB,
            Store::ProbeStats => 2 * MIB,
            Store::Layouts => 2 * MIB,
            Store::Uniforms => MIB,
            Store::Atlases => 2 * MIB,
            Store::Luts => 3 * MIB,
            Store::DataBuffers => 2 * MIB,
        }
    }

    pub(crate) fn share_of(self, total: u64) -> u64 {
        let table = ShareTable::for_total(total);
        let scaled = |share: u64| (share as u128 * total as u128 / table.total() as u128) as u64;
        match self {
            Store::Frames => {
                let rest: u64 = Store::ALL
                    .iter()
                    .filter(|&&s| s != Store::Frames)
                    .map(|&s| scaled(table.share(s)))
                    .sum();
                total.saturating_sub(rest + scaled(table.binned_sources_reserve()))
            }
            other => scaled(table.share(other)),
        }
    }
}

const BAKED_MASK_BYTES_PER_PX: u64 = 1;
const LARGEST_SOURCE_PX: u64 =
    crate::io::SourceImage::DEFAULT_MAX_MEGAPIXELS as u64 * crate::io::PX_PER_MEGAPIXEL;
const LARGEST_BLOB_TEXTURE: u64 = (LARGEST_SOURCE_PX * BAKED_MASK_BYTES_PER_PX).div_ceil(MIB) * MIB;

#[derive(Clone, Copy)]
enum ShareTable {
    LowRamPhone,
    Phone,
    Desktop,
}

impl ShareTable {
    const fn for_total(total: u64) -> Self {
        if total >= DESKTOP_CACHE_TOTAL {
            ShareTable::Desktop
        } else if total >= PHONE_CACHE_TOTAL {
            ShareTable::Phone
        } else {
            ShareTable::LowRamPhone
        }
    }

    const fn share(self, s: Store) -> u64 {
        match self {
            ShareTable::LowRamPhone => s.low_ram_phone_share(),
            ShareTable::Phone => s.phone_share(),
            ShareTable::Desktop => s.desktop_share(),
        }
    }

    const fn binned_sources_reserve(self) -> u64 {
        match self {
            ShareTable::LowRamPhone => 26 * MIB,
            ShareTable::Phone => 96 * MIB,
            ShareTable::Desktop => 192 * MIB,
        }
    }

    const fn total(self) -> u64 {
        let mut total = self.binned_sources_reserve();
        let mut i = 0;
        while i < Store::ALL.len() {
            total += self.share(Store::ALL[i]);
            i += 1;
        }
        total
    }
}

pub const PHONE_CACHE_TOTAL: u64 = ShareTable::Phone.total();

pub const DESKTOP_CACHE_TOTAL: u64 = ShareTable::Desktop.total();

trait OfSource {
    fn of_source(&self, id: &str) -> bool;
}

impl<K> OfSource for Key<K> {
    fn of_source(&self, id: &str) -> bool {
        &*self.source == id
    }
}

impl OfSource for ProxySlot {
    fn of_source(&self, id: &str) -> bool {
        &*self.0 == id
    }
}

impl OfSource for AnalysisSlot {
    fn of_source(&self, id: &str) -> bool {
        &*self.0 == id
    }
}

impl OfSource for Arc<str> {
    fn of_source(&self, id: &str) -> bool {
        &**self == id
    }
}

impl OfSource for BlobContent {
    fn of_source(&self, _: &str) -> bool {
        false
    }
}

trait Budgeted {
    fn set_budget(&mut self, bytes: u64);
    fn trim(&mut self);
    fn clear(&mut self);
    fn forget_source(&mut self, id: &str);
    fn bytes(&self) -> u64;
    #[cfg(test)]
    fn pretend_to_hold(&mut self, bytes: u64);
}

impl<K: Eq + Hash + Clone + OfSource, V> Budgeted for Lru<K, V> {
    fn set_budget(&mut self, bytes: u64) {
        Lru::set_budget(self, bytes);
    }

    fn trim(&mut self) {
        Lru::trim(self);
    }

    fn clear(&mut self) {
        Lru::clear(self);
    }

    fn forget_source(&mut self, id: &str) {
        self.retain(|k| !k.of_source(id));
    }

    fn bytes(&self) -> u64 {
        Lru::bytes(self)
    }

    #[cfg(test)]
    fn pretend_to_hold(&mut self, bytes: u64) {
        Lru::pretend_to_hold(self, bytes);
    }
}

impl Budgeted for ScratchPool {
    fn set_budget(&mut self, bytes: u64) {
        ScratchPool::set_budget(self, bytes);
    }

    fn trim(&mut self) {
        ScratchPool::trim(self);
    }

    fn clear(&mut self) {
        ScratchPool::clear(self);
    }

    fn forget_source(&mut self, _: &str) {}

    fn bytes(&self) -> u64 {
        ScratchPool::bytes(self)
    }

    #[cfg(test)]
    fn pretend_to_hold(&mut self, _: u64) {
        unreachable!("no test fills the scratch pool: a drag borrows nothing from it");
    }
}

pub(crate) struct Hold<'c> {
    caches: &'c Caches,
    held: Leaf<Vec<Arc<dyn Any + Send + Sync>>>,
}

impl<'c> Hold<'c> {
    pub(crate) fn new(caches: &'c Caches) -> Self {
        Self {
            caches,
            held: Leaf::default(),
        }
    }

    pub(crate) fn keep<V: Send + Sync + 'static>(&self, value: Arc<V>) -> Arc<V> {
        self.held.lock().push(value.clone());
        value
    }

    fn keep_if_read_again<K: Cached>(&self, value: Arc<K::Value>) -> Arc<K::Value> {
        match K::READ_AGAIN {
            ReadAgain::ByLaterStepsOfTheRender => self.keep(value),
            ReadAgain::OnlyByLaterRenders => value,
        }
    }
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        let released = std::mem::take(&mut *self.held.lock());
        drop(released);
        self.caches.trim();
    }
}

const IDLE_SHARES_PER_LOAN_TO_MASK_LAYERS: u64 = 4;

struct LoanToADrag {
    for_both: u64,
    for_mask_layers: u64,
}

type ScaleBits = u32;
type InputDigest = u64;
type DraggedTile = (Region, ScaleBits);

struct Drag {
    of: InstanceId,
    passes: HashMap<DraggedTile, PassesSeen>,
    masks_of_the_layer: HashMap<InputDigest, Key<MaskLayerKey>>,
    mattes: HashMap<InputDigest, u64>,
    first_reach_at: HashMap<ScaleBits, ReachPx>,
    changed_the_reach: bool,
    uniforms_too_large_to_cache: Option<KeptUniforms>,
    analysis_before_the_dragged_tool: HashMap<AnalysedTile, KeptPrefix>,
    can_reuse_an_analysis: bool,
}

impl Drag {
    fn kept_bytes(&self) -> u64 {
        let uniforms = self
            .uniforms_too_large_to_cache
            .iter()
            .map(|kept| kept.bytes);
        let kept = self.analysis_before_the_dragged_tool.values();
        let prefixes = kept.map(|kept| kept.prefix.bytes());
        uniforms.chain(prefixes).sum()
    }

    fn give_up_what_exceeds(&mut self, bytes_it_may_keep: u64) {
        if self.kept_bytes() > bytes_it_may_keep {
            self.keep_no_more_analyses();
        }
        if self.kept_bytes() > bytes_it_may_keep {
            self.uniforms_too_large_to_cache = None;
        }
    }

    fn keep_no_more_analyses(&mut self) {
        self.analysis_before_the_dragged_tool.clear();
        self.can_reuse_an_analysis = false;
    }

    fn keep_analysis_while_frames_reuse_it(
        &mut self,
        tile: AnalysedTile,
        prefix: AnalysisPrefix,
        bytes_it_may_keep: u64,
    ) {
        let replaced = (self.analysis_before_the_dragged_tool)
            .extract_if(|earlier, _| earlier.is_replaced_by(&tile));
        let went_unused_in_a_row = (replaced.map(|(_, earlier)| earlier.went_unused_in_a_row()))
            .max()
            .unwrap_or(0);
        let fits = self.kept_bytes() + prefix.bytes() <= bytes_it_may_keep;
        if went_unused_in_a_row > ANALYSES_THAT_MAY_GO_UNUSED_IN_A_ROW || !fits {
            self.keep_no_more_analyses();
        }
        if self.can_reuse_an_analysis {
            let kept = KeptPrefix {
                prefix,
                reused: false,
                went_unused_in_a_row_before_it: went_unused_in_a_row,
            };
            self.analysis_before_the_dragged_tool.insert(tile, kept);
        }
    }
}

const ANALYSES_THAT_MAY_GO_UNUSED_IN_A_ROW: u32 = 1;

struct KeptPrefix {
    prefix: AnalysisPrefix,
    reused: bool,
    went_unused_in_a_row_before_it: u32,
}

impl KeptPrefix {
    fn went_unused_in_a_row(&self) -> u32 {
        match self.reused {
            true => 0,
            false => self.went_unused_in_a_row_before_it + 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct AnalysedTile {
    pub(crate) read_by: InstanceId,
    pub(crate) region: Region,
}

impl AnalysedTile {
    fn is_replaced_by(&self, newer: &Self) -> bool {
        self.read_by == newer.read_by && !self.region.intersect(newer.region).is_empty()
    }
}

#[derive(Clone)]
pub(crate) struct AnalysisPrefix {
    pub(crate) entries_run: usize,
    pub(crate) key: Key<FrameKey>,
    pub(crate) result: FramePixels,
}

impl AnalysisPrefix {
    fn bytes(&self) -> u64 {
        crate::exec::img_bytes(&self.result.img)
    }
}

struct KeptUniforms {
    _resources: Arc<Resources>,
    bytes: u64,
}

struct PassesSeen {
    input: u64,
    outputs: Vec<Option<u64>>,
    changed: Vec<bool>,
}

pub(crate) struct Caches {
    total: Leaf<u64>,
    frames: Leaf<Lru<Key<FrameKey>, CachedFramePixels>>,
    mask_layers: Leaf<Lru<Key<MaskLayerKey>, LayerRaster>>,
    range_inputs: Leaf<Lru<Key<RangeInputKey>, RangeInput>>,
    range_masks: Leaf<Lru<Key<RangeMaskKey>, Img>>,
    probe_inputs: Leaf<Lru<Key<ProbeInputKey>, CpuImage>>,
    probe_stats: Leaf<Lru<Key<ProbeSiteKey>, ProbeOutcomes>>,
    layouts: Leaf<Lru<Key<LayoutKey>, Layout>>,
    uniforms: Leaf<Lru<Key<UniformsKey>, Uniforms>>,
    newest_uniform_resources: Leaf<Weak<Resources>>,
    uploads: Leaf<Lru<Key<UploadKey>, Img>>,
    blob_textures: Leaf<Lru<BlobContent, Img>>,
    proxies: Leaf<Lru<ProxySlot, ProxyEntry>>,
    analysis_bases: Leaf<Lru<AnalysisSlot, AnalysisBase>>,
    atlases: Leaf<Lru<Key<AtlasKey>, Img>>,
    luts: Leaf<Lru<Key<LutKey>, LutVolume>>,
    data_buffers: Leaf<Lru<Key<DataKey>, wgpu::Buffer>>,
    scratch: Leaf<ScratchPool>,
    recording_kits: Leaf<Vec<RecordingKit>>,
    drag: Leaf<Option<Drag>>,
    pub(crate) tool_failures: ToolFailures,
}

impl Caches {
    pub(crate) fn new(total: u64) -> Self {
        fn lru<K: Eq + Hash + Clone, V>(s: Store, total: u64) -> Leaf<Lru<K, V>> {
            Leaf::new(Lru::new(s.share_of(total)))
        }
        Self {
            total: Leaf::new(total),
            frames: lru(Store::Frames, total),
            mask_layers: lru(Store::MaskLayers, total),
            range_inputs: lru(Store::RangeInputs, total),
            range_masks: lru(Store::RangeMasks, total),
            probe_inputs: lru(Store::ProbeInputs, total),
            probe_stats: lru(Store::ProbeStats, total),
            layouts: lru(Store::Layouts, total),
            uniforms: lru(Store::Uniforms, total),
            newest_uniform_resources: Leaf::default(),
            uploads: lru(Store::Uploads, total),
            blob_textures: lru(Store::BlobTextures, total),
            proxies: lru(Store::Proxies, total),
            analysis_bases: lru(Store::AnalysisBases, total),
            atlases: lru(Store::Atlases, total),
            luts: lru(Store::Luts, total),
            data_buffers: lru(Store::DataBuffers, total),
            scratch: Leaf::new(ScratchPool::new(Store::Scratch.share_of(total))),
            recording_kits: Leaf::default(),
            drag: Leaf::default(),
            tool_failures: ToolFailures::default(),
        }
    }

    fn store(&self, s: Store) -> &Leaf<dyn Budgeted> {
        match s {
            Store::Frames => &self.frames,
            Store::Uploads => &self.uploads,
            Store::MaskLayers => &self.mask_layers,
            Store::RangeInputs => &self.range_inputs,
            Store::RangeMasks => &self.range_masks,
            Store::ProbeInputs => &self.probe_inputs,
            Store::ProbeStats => &self.probe_stats,
            Store::Layouts => &self.layouts,
            Store::Uniforms => &self.uniforms,
            Store::BlobTextures => &self.blob_textures,
            Store::Proxies => &self.proxies,
            Store::AnalysisBases => &self.analysis_bases,
            Store::Atlases => &self.atlases,
            Store::Luts => &self.luts,
            Store::DataBuffers => &self.data_buffers,
            Store::Scratch => &self.scratch,
        }
    }

    pub(crate) fn set_total(&self, total: u64) {
        *self.total.lock() = total;
        for s in Store::ALL {
            self.store(s).lock().set_budget(s.share_of(total));
        }
        self.lend_idle_shares_to_the_drag();
    }

    fn idle_shares(&self) -> u64 {
        let total = self.total();
        (Store::ALL.into_iter())
            .filter(|s| s.lends_to_a_drag())
            .map(|s| {
                s.share_of(total)
                    .saturating_sub(self.store(s).lock().bytes())
            })
            .sum()
    }

    fn bytes_the_drag_may_keep(&self) -> u64 {
        let mask_layers_hold = self.mask_layers.lock().bytes();
        let borrowed_by_mask_layers =
            mask_layers_hold.saturating_sub(self.share(Store::MaskLayers));
        self.idle_shares().saturating_sub(borrowed_by_mask_layers)
    }

    fn lend_idle_shares_to_the_drag(&self) {
        if let Some(loan) = self.loan_to_the_drag() {
            self.lend(loan);
        }
    }

    fn loan_to_the_drag(&self) -> Option<LoanToADrag> {
        let may_keep = self.bytes_the_drag_may_keep();
        let kept_by_the_drag = {
            let mut drag = self.drag.lock();
            let drag = drag.as_mut()?;
            drag.give_up_what_exceeds(may_keep);
            drag.kept_bytes()
        };
        let total = self.total();
        let idle = self.idle_shares();
        let shares = Store::Frames.share_of(total) + Store::MaskLayers.share_of(total);
        let for_both = (shares + idle).saturating_sub(kept_by_the_drag);
        let lent = for_both.saturating_sub(shares);
        let for_mask_layers =
            Store::MaskLayers.share_of(total) + lent / IDLE_SHARES_PER_LOAN_TO_MASK_LAYERS;
        Some(LoanToADrag {
            for_both,
            for_mask_layers,
        })
    }

    fn lend(&self, loan: LoanToADrag) {
        let LoanToADrag {
            for_both,
            for_mask_layers,
        } = loan;
        let mask_layers_hold = {
            let mut mask_layers = self.mask_layers.lock();
            mask_layers.set_budget(for_mask_layers);
            mask_layers.bytes()
        };
        let for_frames = for_both.saturating_sub(mask_layers_hold);
        self.frames.lock().set_budget(for_frames);
        let the_drag_ended_meanwhile = self.drag.lock().is_none();
        if the_drag_ended_meanwhile {
            self.take_the_loan_back();
        }
    }

    fn take_the_loan_back(&self) {
        for s in [Store::Frames, Store::MaskLayers] {
            let share = self.share(s);
            self.store(s).lock().set_budget(share);
        }
    }

    pub(crate) fn newest_uniform_resources(&self) -> Option<Arc<Resources>> {
        self.newest_uniform_resources.lock().upgrade()
    }

    pub(crate) fn note_newest_uniforms(&self, uniforms: &Uniforms) {
        *self.newest_uniform_resources.lock() = Arc::downgrade(&uniforms.res);
        let bytes = uniforms.bytes();
        let outgrew_the_cache = bytes > self.share(Store::Uniforms);
        if let Some(drag) = self.drag.lock().as_mut() {
            drag.uniforms_too_large_to_cache = outgrew_the_cache.then(|| KeptUniforms {
                _resources: uniforms.res.clone(),
                bytes,
            });
        }
    }

    fn forget_the_analysis_before_the_dragged_tool(&self) {
        if let Some(drag) = self.drag.lock().as_mut() {
            drag.analysis_before_the_dragged_tool.clear();
        }
    }

    pub(crate) fn analysis_before_the_dragged_tool(
        &self,
        starts_this_analysis: impl Fn(&AnalysisPrefix) -> bool,
    ) -> Option<AnalysisPrefix> {
        let mut drag = self.drag.lock();
        let mut kept = drag.as_mut()?.analysis_before_the_dragged_tool.values_mut();
        let reused = kept.find(|kept| starts_this_analysis(&kept.prefix))?;
        reused.reused = true;
        Some(reused.prefix.clone())
    }

    #[cfg(test)]
    pub(crate) fn analyses_kept_by_the_drag(&self) -> Vec<AnalysisPrefix> {
        let drag = self.drag.lock();
        (drag.iter())
            .flat_map(|drag| drag.analysis_before_the_dragged_tool.values())
            .map(|kept| kept.prefix.clone())
            .collect()
    }

    pub(crate) fn keep_analysis_before_the_dragged_tool(
        &self,
        of: InstanceId,
        tile: AnalysedTile,
        prefix: AnalysisPrefix,
    ) {
        let may_keep = self.bytes_the_drag_may_keep();
        if let Some(drag) = self.drag.lock().as_mut().filter(|drag| drag.of == of) {
            drag.keep_analysis_while_frames_reuse_it(tile, prefix, may_keep);
        }
        self.lend_idle_shares_to_the_drag();
    }

    pub(crate) fn frames_budget(&self) -> u64 {
        self.frames.lock().budget()
    }

    pub(crate) fn total(&self) -> u64 {
        *self.total.lock()
    }

    pub(crate) fn share(&self, s: Store) -> u64 {
        s.share_of(self.total())
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn bytes(&self, s: Store) -> u64 {
        self.store(s).lock().bytes()
    }

    fn trim(&self) {
        for s in Store::ALL {
            self.store(s).lock().trim();
        }
        self.unbind_dead_textures_from_parked_recordings();
    }

    fn unbind_dead_textures_from_parked_recordings(&self) {
        for kit in self.recording_kits.lock().iter_mut() {
            kit.unbind_dead_textures();
        }
    }

    #[cfg(test)]
    pub(crate) fn a_parked_recording_binds_a_dead_texture(&self) -> bool {
        (self.recording_kits.lock().iter()).any(RecordingKit::binds_a_dead_texture)
    }

    pub(crate) fn follow_the_drag(&self, live: Option<InstanceId>) {
        let Some(of) = live else {
            return self.end_the_drag();
        };
        let mut drag = self.drag.lock();
        if drag.as_ref().is_none_or(|drag| drag.of != of) {
            *drag = Some(Drag {
                of,
                passes: HashMap::new(),
                masks_of_the_layer: HashMap::new(),
                mattes: HashMap::new(),
                first_reach_at: HashMap::new(),
                changed_the_reach: false,
                uniforms_too_large_to_cache: None,
                analysis_before_the_dragged_tool: HashMap::new(),
                can_reuse_an_analysis: true,
            });
        }
        drop(drag);
        self.lend_idle_shares_to_the_drag();
    }

    pub(crate) fn end_the_drag(&self) {
        *self.drag.lock() = None;
        self.take_the_loan_back();
    }

    fn stores_after_ending_the_drag(&self) -> impl Iterator<Item = &Leaf<dyn Budgeted>> {
        self.end_the_drag();
        Store::ALL.into_iter().map(|s| self.store(s))
    }

    pub(crate) fn forget_the_mask_replaced_by_the_drag(
        &self,
        of: InstanceId,
        input: InputDigest,
        now: &Key<MaskLayerKey>,
    ) {
        let replaced = (self.drag.lock().as_mut())
            .filter(|drag| drag.of == of)
            .and_then(|drag| drag.masks_of_the_layer.insert(input, now.clone()))
            .filter(|before| before != now);
        if let Some(replaced) = replaced {
            self.mask_layers.lock().forget(&replaced);
        }
    }

    pub(crate) fn the_drag_kept_the_matte(
        &self,
        of: InstanceId,
        input: InputDigest,
        matte: u64,
    ) -> bool {
        (self.drag.lock().as_mut())
            .filter(|drag| drag.of == of)
            .is_some_and(|drag| drag.mattes.insert(input, matte) == Some(matte))
    }

    pub(crate) fn the_drag_changed_the_reach(
        &self,
        of: InstanceId,
        scale: ScaleBits,
        reach: ReachPx,
    ) -> bool {
        let mut drag = self.drag.lock();
        let Some(drag) = drag.as_mut().filter(|drag| drag.of == of) else {
            return false;
        };
        drag.changed_the_reach |= *drag.first_reach_at.entry(scale).or_insert(reach) != reach;
        drag.changed_the_reach
    }

    pub(crate) fn passes_changed_by_the_drag(
        &self,
        of: InstanceId,
        tile: DraggedTile,
        input: u64,
        outputs: Vec<Option<u64>>,
    ) -> Option<Vec<bool>> {
        let mut drag = self.drag.lock();
        let seen_in = &mut drag.as_mut().filter(|drag| drag.of == of)?.passes;
        let Some(seen) = seen_in.get_mut(&tile).filter(|seen| seen.input == input) else {
            let changed = vec![false; outputs.len()];
            let first = PassesSeen {
                input,
                outputs,
                changed,
            };
            seen_in.insert(tile, first);
            return None;
        };
        let now_and_before = outputs.iter().zip(&seen.outputs);
        for (changed, (now, before)) in seen.changed.iter_mut().zip(now_and_before) {
            *changed |= now != before;
        }
        seen.outputs = outputs;
        Some(seen.changed.clone())
    }

    pub(crate) fn release_idle(&self) {
        for store in self.stores_after_ending_the_drag() {
            store.lock().clear();
        }
        self.recording_kits.lock().clear();
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn clear(&self) {
        for store in self.stores_after_ending_the_drag() {
            store.lock().clear();
        }
        self.unbind_dead_textures_from_parked_recordings();
    }

    pub(crate) fn forget_renders_of_source(&self, id: &str) {
        for s in [
            Store::Frames,
            Store::MaskLayers,
            Store::RangeInputs,
            Store::RangeMasks,
            Store::ProbeInputs,
            Store::ProbeStats,
        ] {
            self.store(s).lock().forget_source(id);
        }
        self.forget_the_analysis_before_the_dragged_tool();
        self.unbind_dead_textures_from_parked_recordings();
    }

    pub(crate) fn forget_source(&self, id: &str) {
        for store in self.stores_after_ending_the_drag() {
            store.lock().forget_source(id);
        }
        self.unbind_dead_textures_from_parked_recordings();
        self.tool_failures.forget_source(id);
    }

    pub(crate) fn get<K: Cached>(&self, key: &Key<K>, hold: &Hold) -> Option<Arc<K::Value>> {
        let hit = K::lru(self).lock().get(key)?;
        Some(hold.keep_if_read_again::<K>(hit))
    }

    pub(crate) fn put<K: Cached>(
        &self,
        key: Key<K>,
        value: K::Value,
        bytes: u64,
        hold: &Hold,
    ) -> Arc<K::Value> {
        let value = hold.keep_if_read_again::<K>(Arc::new(value));
        K::lru(self).lock().put(key, value.clone(), bytes);
        self.lend_idle_shares_to_the_drag();
        value
    }

    pub(crate) fn get_or_build<K: Cached, E>(
        &self,
        key: Key<K>,
        hold: &Hold,
        build: impl FnOnce() -> Result<(K::Value, u64), E>,
    ) -> Result<Arc<K::Value>, E> {
        if let Some(hit) = self.get(&key, hold) {
            return Ok(hit);
        }
        let (value, bytes) = build()?;
        Ok(self.put(key, value, bytes, hold))
    }

    pub(crate) fn get_or_make<K: Cached>(
        &self,
        key: Key<K>,
        hold: &Hold,
        make: impl FnOnce() -> (K::Value, u64),
    ) -> Arc<K::Value> {
        match self.get_or_build(key, hold, || Ok::<_, std::convert::Infallible>(make())) {
            Ok(value) => value,
        }
    }

    pub(crate) fn scratch_texture(
        &self,
        size: crate::geom::Size,
        format: wgpu::TextureFormat,
    ) -> Option<Img> {
        self.scratch.lock().take(size, format)
    }

    pub(crate) fn return_scratch(&self, img: Img) {
        self.scratch.lock().give(img);
    }

    pub(crate) fn lend_new_scratch(&self, img: &Img) {
        self.scratch.lock().lend_new(img);
    }

    pub(crate) fn take_recording_kit(&self) -> RecordingKit {
        self.recording_kits.lock().pop().unwrap_or_default()
    }

    pub(crate) fn give_back_recording_kit(&self, kit: RecordingKit) {
        const RECORDINGS_LIVE_AT_ONCE: usize = 4;
        let mut kits = self.recording_kits.lock();
        if kits.len() < RECORDINGS_LIVE_AT_ONCE {
            kits.push(kit);
        }
    }

    pub(crate) fn scratch_kept_elsewhere(&self, img: &Img) {
        self.scratch.lock().kept_elsewhere(img);
    }

    pub(crate) fn blob_texture(
        &self,
        blob: &BlobContent,
        hold: &Hold,
        build: impl FnOnce() -> Option<Img>,
    ) -> Option<Arc<Img>> {
        let hit = self.blob_textures.lock().get(blob);
        if let Some(hit) = hit {
            return Some(hold.keep(hit));
        }
        let img = hold.keep(Arc::new(build()?));
        let bytes = crate::exec::img_bytes(&img);
        self.blob_textures
            .lock()
            .put(blob.clone(), img.clone(), bytes);
        self.lend_idle_shares_to_the_drag();
        Some(img)
    }

    pub(crate) fn proxy(&self, slot: &ProxySlot, hold: &Hold) -> Option<Arc<ProxyEntry>> {
        let hit = self.proxies.lock().get(slot)?;
        Some(hold.keep(hit))
    }

    pub(crate) fn keep_proxy(&self, slot: ProxySlot, entry: ProxyEntry, hold: &Hold) {
        let bytes = crate::exec::img_bytes(&entry.img);
        let entry = hold.keep(Arc::new(entry));
        let mut proxies = self.proxies.lock();
        let (id, binned) = slot.clone();
        proxies.put(slot, entry, bytes);
        if !binned {
            proxies.retain(|(source, binned)| !(*binned && *source == id));
        }
        drop(proxies);
        self.lend_idle_shares_to_the_drag();
    }

    pub(crate) fn analysis_base(
        &self,
        key: &Key<AnalysisBaseKey>,
        reader: AnalysisReader,
        develop: AnalysisDevelop,
        hold: &Hold,
    ) -> Option<Img> {
        let hit = self
            .analysis_bases
            .lock()
            .get(&(key.source.clone(), reader))?;
        let developed_as_asked = match develop {
            AnalysisDevelop::DirectOrFromACachedProxy => true,
            AnalysisDevelop::AlwaysDirect => hit.developed_directly,
        };
        (hit.key == *key && developed_as_asked).then(|| hold.keep(hit).img.clone())
    }

    pub(crate) fn keep_analysis_base(&self, base: AnalysisBase, hold: &Hold) {
        let bytes = crate::exec::img_bytes(&base.img);
        let slot = (base.key.source.clone(), base.reader);
        let base = hold.keep(Arc::new(base));
        self.analysis_bases.lock().put(slot, base, bytes);
        self.lend_idle_shares_to_the_drag();
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn upload_stats(&self) -> (usize, u64) {
        let uploads = self.uploads.lock();
        (uploads.len(), uploads.bytes())
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn frame_stats(&self) -> (usize, u64) {
        let frames = self.frames.lock();
        (frames.len(), frames.bytes())
    }

    pub(crate) fn forget_uploads(&self) {
        self.uploads.lock().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE_LARGEST_SOURCE: crate::geom::Size = crate::geom::Size::new(8192, 6144);
    const PHONE_MAX_TILE_SIDE: u64 = 2048;
    const PHONE_LARGEST_MASK_SIDE: u64 = 3072;
    const PHONE_PREVIEW_PROXY_LONG_EDGE: u64 = 2263;
    const ANALYSIS_LONG_EDGE: u64 = crate::engine::RANGE_ANALYSIS_LONG_EDGE as u64;
    const PROBE_LONG_EDGE: u64 = 128;
    const ANALYSIS_BASES_KEPT_TOGETHER: u64 = 2;
    const RGBA32F_BYTES: u64 = 16;
    const RGBA16F_BYTES: u64 = 8;
    const R32F_BYTES: u64 = 4;
    const LARGEST_LUTS_IN_ONE_PLAN: u64 = 2;
    const CURVE_ROWS_IN_ONE_PLAN: u64 = 64;
    const LAYOUT_OF_A_LONG_STACK: u64 = 64 << 10;
    const STROKE_DABS_OF_A_LONG_PAINTING: u64 = 100_000;

    fn square(side: u64, texel: u64) -> u64 {
        side * side * texel
    }

    fn binned_sources_reserve_of(total: u64) -> u64 {
        let table = ShareTable::for_total(total);
        (table.binned_sources_reserve() as u128 * total as u128 / table.total() as u128) as u64
    }

    fn binned_bytes_of(source: crate::geom::Size) -> u64 {
        const RGB_HAS_NO_CFA_PERIOD: u32 = 1;
        let bin = crate::raw::quick_bin_factor(source, RGB_HAS_NO_CFA_PERIOD).unwrap_or(1) as u64;
        (source.w as u64).div_ceil(bin) * (source.h as u64).div_ceil(bin) * RGBA32F_BYTES
    }

    fn largest_phone_entry(store: Store) -> u64 {
        match store {
            Store::Frames | Store::Uploads => square(PHONE_MAX_TILE_SIDE, RGBA32F_BYTES),
            Store::MaskLayers => square(PHONE_LARGEST_MASK_SIDE, R32F_BYTES),
            Store::BlobTextures => LARGEST_SOURCE_PX * BAKED_MASK_BYTES_PER_PX,
            Store::RangeInputs => square(ANALYSIS_LONG_EDGE, RGBA16F_BYTES),
            Store::RangeMasks => square(ANALYSIS_LONG_EDGE, R32F_BYTES),
            Store::ProbeInputs => square(PROBE_LONG_EDGE, RGBA32F_BYTES),
            Store::ProbeStats => crate::tool::ProbeValue::MAX_DATA as u64 * 4,
            Store::Layouts => LAYOUT_OF_A_LONG_STACK,
            Store::Uniforms => LAYOUT_OF_A_LONG_STACK,
            Store::Atlases => {
                CURVE_ROWS_IN_ONE_PLAN * crate::wgsl::ATLAS_WIDTH as u64 * RGBA32F_BYTES
            }
            Store::Luts => {
                let side = crate::lut::LARGEST_LUT_SIZE as u64;
                LARGEST_LUTS_IN_ONE_PLAN * side.pow(3) * RGBA16F_BYTES
            }
            Store::DataBuffers => {
                STROKE_DABS_OF_A_LONG_PAINTING * crate::wgsl::DAB_LEN as u64 * R32F_BYTES
            }
            Store::Proxies => {
                let long = PHONE_PREVIEW_PROXY_LONG_EDGE;
                long * (long * 3).div_ceil(4) * RGBA16F_BYTES
            }
            Store::Scratch => square(PHONE_MAX_TILE_SIDE, RGBA32F_BYTES),
            Store::AnalysisBases => {
                ANALYSIS_BASES_KEPT_TOGETHER * square(ANALYSIS_LONG_EDGE, RGBA16F_BYTES)
            }
        }
    }

    #[test]
    fn the_binned_sources_reserve_holds_the_largest_phone_source_binned() {
        for total in [PHONE_CACHE_TOTAL, DESKTOP_CACHE_TOTAL] {
            assert!(
                binned_sources_reserve_of(total) >= binned_bytes_of(PHONE_LARGEST_SOURCE),
                "at {} MiB",
                total / MIB
            );
        }
    }

    #[test]
    fn every_store_appears_once_in_the_share_table() {
        for (i, s) in Store::ALL.iter().enumerate() {
            assert!(!Store::ALL[..i].contains(s), "{s:?} is listed twice");
        }
    }

    #[test]
    fn low_ram_phones_keep_frames_and_proxies_and_shares_sum_to_the_total() {
        for total in [256 * MIB, 384 * MIB] {
            let at = |s: Store| s.share_of(total);
            assert!(
                at(Store::Frames) >= 40 * MIB,
                "frames at {} MiB",
                total / MIB
            );
            assert!(
                at(Store::Proxies) >= 36 * MIB,
                "proxies at {} MiB",
                total / MIB
            );
            let sum: u64 = Store::ALL.iter().map(|&s| s.share_of(total)).sum();
            assert_eq!(
                sum + binned_sources_reserve_of(total),
                total,
                "shares of {total}"
            );
        }
    }

    #[test]
    fn the_shares_sum_to_the_total() {
        for total in [
            0,
            1 << 10,
            64 * MIB,
            PHONE_CACHE_TOTAL,
            DESKTOP_CACHE_TOTAL,
            3 * PHONE_CACHE_TOTAL + 7,
        ] {
            let sum: u64 = Store::ALL.iter().map(|s| s.share_of(total)).sum();
            assert_eq!(
                sum + binned_sources_reserve_of(total),
                total,
                "shares of {total}"
            );
        }
    }

    #[test]
    fn no_phone_share_is_below_what_the_cache_had_before_one_total() {
        let at_phone = |s: Store| s.share_of(PHONE_CACHE_TOTAL);
        assert!(at_phone(Store::Frames) >= 64 * MIB);
        assert!(at_phone(Store::Uploads) >= 48 * MIB);
        assert!(at_phone(Store::MaskLayers) >= 32 * MIB);
        assert!(at_phone(Store::RangeInputs) >= 64 * MIB);
        assert!(at_phone(Store::RangeMasks) >= 128 * MIB);
        assert!(at_phone(Store::Proxies) >= 64 * MIB);
        assert_eq!(PHONE_CACHE_TOTAL, 822 * MIB);
    }

    #[test]
    fn no_desktop_share_is_below_what_the_desktop_cache_had_before_one_total() {
        let at_desktop = |s: Store| s.share_of(DESKTOP_CACHE_TOTAL);
        assert!(at_desktop(Store::Frames) >= 256 * MIB);
        assert!(at_desktop(Store::Uploads) >= 128 * MIB);
        assert!(at_desktop(Store::MaskLayers) >= 64 * MIB);
        assert!(at_desktop(Store::RangeInputs) >= 64 * MIB);
        assert!(at_desktop(Store::RangeMasks) >= 128 * MIB);
        assert!(at_desktop(Store::ProbeInputs) >= 8 * MIB);
        assert!(at_desktop(Store::ProbeStats) >= 8 * MIB);
        assert!(at_desktop(Store::Proxies) >= 256 * MIB);
        assert_eq!(DESKTOP_CACHE_TOTAL, 1526 * MIB);
    }

    #[test]
    fn the_pool_holds_everything_one_encoder_releases() {
        for total in [PHONE_CACHE_TOTAL, DESKTOP_CACHE_TOTAL] {
            assert!(
                Store::Scratch.share_of(total) >= crate::gpu::ENCODER_RETAINS_AT_MOST,
                "at {} MiB",
                total / MIB
            );
        }
    }

    #[test]
    fn every_share_holds_the_largest_entry_the_phone_can_make() {
        for s in Store::ALL {
            for total in [PHONE_CACHE_TOTAL, DESKTOP_CACHE_TOTAL] {
                assert!(
                    s.share_of(total) >= largest_phone_entry(s),
                    "{s:?} at {} MiB: {} < {}",
                    total / MIB,
                    s.share_of(total),
                    largest_phone_entry(s)
                );
            }
        }
    }

    #[test]
    fn an_entry_only_its_tile_reads_is_not_pinned_by_the_render() {
        let gpu = crate::testing::gpu();
        let caches = Caches::new(0);
        let key = || Key::<UploadKey>::new("s".into(), 1);
        let hold = Hold::new(&caches);
        let upload = Img::new(
            &gpu,
            crate::geom::Size::new(4, 4),
            wgpu::TextureFormat::R32Float,
            "upload",
        );
        drop(caches.put(key(), upload, 1 << 20, &hold));
        assert!(
            hold.held.lock().is_empty(),
            "the render's hold does not keep it"
        );
        caches.trim();
        assert!(
            !caches.uploads.lock().contains(&key()),
            "trimmed while the render still runs, once its tile let go"
        );
    }

    #[test]
    fn a_render_holds_only_the_analysis_base_it_uses() {
        let gpu = crate::testing::gpu().counted_separately();
        let live_bytes = || gpu.texture_memory().live_bytes;
        let key = |content: u64| Key::<AnalysisBaseKey>::new("s".into(), content);
        let before = live_bytes();
        let held_by_a_render_asking_for = |content: u64, develop: AnalysisDevelop| {
            let caches = Caches::new(PHONE_CACHE_TOTAL);
            let from_a_proxy = AnalysisBase {
                key: key(1),
                reader: AnalysisReader::RangeMasks,
                developed_directly: false,
                img: Img::new(
                    &gpu,
                    crate::geom::Size::new(64, 64),
                    wgpu::TextureFormat::Rgba16Float,
                    "base",
                ),
            };
            caches.keep_analysis_base(from_a_proxy, &Hold::new(&caches));
            let render = Hold::new(&caches);
            let used = caches
                .analysis_base(&key(content), AnalysisReader::RangeMasks, develop, &render)
                .is_some();
            caches.release_idle();
            (used, live_bytes() - before)
        };
        let base_bytes = square(64, RGBA16F_BYTES);
        let as_a_view = AnalysisDevelop::DirectOrFromACachedProxy;
        assert_eq!(
            held_by_a_render_asking_for(1, as_a_view),
            (true, base_bytes)
        );
        assert_eq!(held_by_a_render_asking_for(2, as_a_view), (false, 0));
        let as_an_export = AnalysisDevelop::AlwaysDirect;
        assert_eq!(held_by_a_render_asking_for(1, as_an_export), (false, 0));
    }

    #[test]
    fn a_probe_outcome_read_again_outlives_newer_ones_it_was_older_than() {
        let caches = Caches::new(u64::MAX);
        let hold = Hold::new(&caches);
        let site = || Key::<ProbeSiteKey>::new("s".into(), 1);
        let params_with = |a: f32| {
            let mut p = Params::default();
            p.set("a", a);
            p
        };
        let reads_a = || crate::tool::ParamReads::Paths(vec![crate::params::ParamPath::key("a")]);
        let remember = |a: f32| {
            let outcome = ProbeOutcome::Computed(Arc::new(ProbeValue {
                stat: [a, 0.0, 0.0, 0.0],
                data: Vec::new(),
            }));
            caches.remember_probe(
                site(),
                &params_with(a),
                Recorded::new(outcome, reads_a(), Default::default()),
                &hold,
            );
        };
        for a in 0..ProbeOutcomes::KEPT_PER_SITE {
            remember(a as f32);
        }
        assert!(
            caches
                .probe_outcome(&site(), &params_with(0.0), &hold)
                .is_some(),
            "the oldest is still kept"
        );
        remember(100.0);
        assert!(
            caches
                .probe_outcome(&site(), &params_with(0.0), &hold)
                .is_some(),
            "read again, it moved ahead of the others"
        );
        assert!(
            caches
                .probe_outcome(&site(), &params_with(1.0), &hold)
                .is_none(),
            "the least recently read went instead"
        );
    }

    #[test]
    fn a_held_entry_survives_trimming_until_its_hold_ends() {
        let caches = Caches::new(0);
        let key = || Key::<ProbeSiteKey>::new("s".into(), 1);
        let hold = Hold::new(&caches);
        let value = ProbeValue {
            stat: [0.0; 4],
            data: Vec::new(),
        };
        let computed = Recorded::reading_everything(ProbeOutcome::Computed(Arc::new(value)));
        caches.remember_probe(key(), &Params::default(), computed, &hold);
        assert!(
            caches.probe_stats.lock().contains(&key()),
            "over a zero budget, still held by the render"
        );
        drop(hold);
        assert!(
            !caches.probe_stats.lock().contains(&key()),
            "trimmed when the render's hold ends"
        );
    }

    #[test]
    fn releasing_idle_caches_frees_retained_buffers_but_not_entries_a_render_holds() {
        let caches = Caches::new(PHONE_CACHE_TOTAL);
        let key = Key::<ProbeSiteKey>::new("s".into(), 1);
        let hold = Hold::new(&caches);
        let kept = caches.put(key.clone(), ProbeOutcomes::default(), 1, &hold);
        caches.recording_kits.lock().push(RecordingKit::default());
        assert_eq!(caches.recording_kits.lock().len(), 1);
        caches.release_idle();
        assert!(!caches.probe_stats.lock().contains(&key));
        assert!(caches.recording_kits.lock().is_empty());
        assert_eq!(
            Arc::strong_count(&kept),
            2,
            "the render's hold keeps its entry alive"
        );
        drop(hold);
        assert_eq!(
            Arc::strong_count(&kept),
            1,
            "the entry is freed when the render's hold drops"
        );
    }

    fn held_and_promised(caches: &Caches) -> u64 {
        let held: u64 = (Store::ALL.into_iter())
            .filter(|s| !matches!(s, Store::Frames | Store::Scratch))
            .map(|s| caches.bytes(s))
            .sum();
        let kept_by_the_drag = caches.drag.lock().as_ref().map_or(0, Drag::kept_bytes);
        held + caches.frames_budget() + caches.share(Store::Scratch) + kept_by_the_drag
    }

    fn hold_a_probe_input(caches: &Caches, content: u64, bytes: u64) {
        let hold = Hold::new(caches);
        let key = Key::<ProbeInputKey>::of_content(content);
        caches.put(
            key,
            CpuImage {
                size: crate::geom::Size::new(0, 0),
                data: Vec::new(),
            },
            bytes,
            &hold,
        );
    }

    #[test]
    fn a_drag_borrows_only_what_other_stores_do_not_hold() {
        for total in [256 * MIB, PHONE_CACHE_TOTAL, DESKTOP_CACHE_TOTAL] {
            let caches = Caches::new(total);
            let most = total - binned_sources_reserve_of(total);
            let share = caches.share(Store::Frames);
            caches.follow_the_drag(Some(DRAGGED));
            let lent = caches.frames_budget();
            assert!(lent > share, "{lent} of {share}");
            assert!(held_and_promised(&caches) <= most);
            const HELD_BY_ANOTHER_STORE: u64 = MIB;
            hold_a_probe_input(&caches, 1, HELD_BY_ANOTHER_STORE);
            assert_eq!(
                caches.frames_budget(),
                lent - HELD_BY_ANOTHER_STORE,
                "a store that needs its share again gets it back at once"
            );
            assert!(held_and_promised(&caches) <= most);
            caches.follow_the_drag(None);
            assert_eq!(caches.frames_budget(), share, "the loan ends with the drag");
        }
    }

    #[test]
    fn dabs_a_drag_keeps_past_their_share_come_out_of_what_it_borrows() {
        const DABS_OF_A_LONG_PAINTING_BYTES: usize =
            STROKE_DABS_OF_A_LONG_PAINTING as usize * crate::wgsl::DAB_LEN * R32F_BYTES as usize;
        let caches = Caches::new(PHONE_CACHE_TOTAL);
        let budgets = || (caches.frames_budget(), caches.mask_layers.lock().budget());
        caches.follow_the_drag(Some(DRAGGED));
        let (frames, mask_layers) = budgets();
        let small = Uniforms::holding_data_of(MIB as usize);
        caches.note_newest_uniforms(&small);
        caches.lend_idle_shares_to_the_drag();
        drop(small);
        assert_eq!(budgets(), (frames, mask_layers));
        assert!(caches.newest_uniform_resources().is_none());

        let large = Uniforms::holding_data_of(DABS_OF_A_LONG_PAINTING_BYTES);
        caches.note_newest_uniforms(&large);
        caches.lend_idle_shares_to_the_drag();
        drop(large);
        let kept = DABS_OF_A_LONG_PAINTING_BYTES as u64;
        assert_eq!(caches.frames_budget(), frames - kept);
        assert!(caches.mask_layers.lock().budget() < mask_layers);
        assert!(caches.newest_uniform_resources().is_some());

        caches.release_idle();
        caches.follow_the_drag(Some(DRAGGED));
        assert!(caches.newest_uniform_resources().is_none());
        assert_eq!(budgets(), (frames, mask_layers));
    }

    const DRAGGED: InstanceId = InstanceId(1);
    const ANALYSIS_TILE: Region = Region::new(0, 0, 512, 512);
    const LARGEST_ANALYSIS: Region = Region::new(0, 0, 2048, 1536);
    const RANGE_MASK: InstanceId = InstanceId(3);

    fn read_by(read_by: InstanceId, region: Region) -> AnalysedTile {
        AnalysedTile { read_by, region }
    }
    const PHONE_TOTALS: [u64; 2] = [256 * MIB, PHONE_CACHE_TOTAL];

    fn analysis_of(gpu: &crate::gpu::GpuContext, tile: Region) -> AnalysisPrefix {
        AnalysisPrefix {
            entries_run: 1,
            key: Key::of_content(1),
            result: FramePixels {
                img: Img::new(gpu, tile.size(), crate::wgsl::WORKING, "analysis"),
                frame: crate::exec::FrameExtent {
                    pt: [tile.w as f32, tile.h as f32],
                },
                origin: tile.origin(),
            },
        }
    }

    fn a_drag_that_keeps_dabs_and_an_analysis(total: u64) -> Caches {
        const DABS_BYTES: usize =
            STROKE_DABS_OF_A_LONG_PAINTING as usize * crate::wgsl::DAB_LEN * R32F_BYTES as usize;
        let caches = Caches::new(total);
        caches.follow_the_drag(Some(DRAGGED));
        caches.note_newest_uniforms(&Uniforms::holding_data_of(DABS_BYTES));
        caches.keep_analysis_before_the_dragged_tool(
            DRAGGED,
            read_by(RANGE_MASK, LARGEST_ANALYSIS),
            analysis_of(&crate::testing::gpu(), LARGEST_ANALYSIS),
        );
        assert_eq!(caches.analyses_kept_by_the_drag().len(), 1);
        assert!(caches.newest_uniform_resources().is_some());
        let mask_layers = caches.share(Store::MaskLayers);
        (caches.mask_layers.lock()).pretend_to_hold(mask_layers);
        caches
    }

    fn lending_stores() -> impl Iterator<Item = Store> {
        Store::ALL.into_iter().filter(|s| s.lends_to_a_drag())
    }

    #[test]
    fn a_drag_gives_up_what_it_keeps_before_frames_lose_their_share_as_other_stores_fill() {
        for total in PHONE_TOTALS {
            let caches = a_drag_that_keeps_dabs_and_an_analysis(total);
            let most = total - binned_sources_reserve_of(total);
            let share = caches.share(Store::Frames);
            for filled in lending_stores() {
                let full = caches.share(filled);
                caches.store(filled).lock().pretend_to_hold(full);
                caches.lend_idle_shares_to_the_drag();
                let at = format!("{filled:?} filled at {} MiB", total / MIB);
                assert!(caches.frames_budget() >= share, "{at}");
                assert!(held_and_promised(&caches) <= most, "{at}");
            }
            assert!(caches.analyses_kept_by_the_drag().is_empty());
            assert!(caches.newest_uniform_resources().is_none());
            assert_eq!(caches.frames_budget(), share);
        }
    }

    #[test]
    fn frames_mask_layers_and_what_a_drag_keeps_never_borrow_the_same_idle_share() {
        const FRAME_BYTES: u64 = 4 * MIB;
        const MASK_BYTES: u64 = MIB;
        const RENDERS: u64 = 200;
        let gpu = crate::testing::gpu();
        let texel = Img::new(
            &gpu,
            crate::geom::Size::new(1, 1),
            wgpu::TextureFormat::R32Float,
            "texel",
        );
        for total in PHONE_TOTALS {
            let caches = a_drag_that_keeps_dabs_and_an_analysis(total);
            caches.mask_layers.lock().pretend_to_hold(0);
            let everything_but_scratch_and_binned_sources =
                total - binned_sources_reserve_of(total) - caches.share(Store::Scratch);
            let held = || {
                let stores = Store::ALL.into_iter().filter(|s| *s != Store::Scratch);
                let kept_by_the_drag = caches.drag.lock().as_ref().unwrap().kept_bytes();
                stores.map(|s| caches.bytes(s)).sum::<u64>() + kept_by_the_drag
            };
            let render = |frame: u64| {
                let hold = Hold::new(&caches);
                let frame_pixels = (texel.clone(), [1.0; 2], [0; 2]);
                let frame_key = Key::<FrameKey>::of_content(frame);
                caches.put(frame_key, frame_pixels, FRAME_BYTES, &hold);
                let mask = LayerRaster::without_dabs(texel.clone());
                let mask_key = Key::<MaskLayerKey>::of_content(frame);
                caches.put(mask_key, mask, MASK_BYTES, &hold);
                drop(hold);
                assert!(
                    held() <= everything_but_scratch_and_binned_sources,
                    "render {frame} at {} MiB",
                    total / MIB
                );
            };
            (0..RENDERS).for_each(render);
            let nearly_all = everything_but_scratch_and_binned_sources - FRAME_BYTES - MASK_BYTES;
            assert!(held() > nearly_all, "the idle shares are borrowed once");
            for filled in lending_stores() {
                let full = caches.share(filled);
                caches.store(filled).lock().pretend_to_hold(full);
                caches.lend_idle_shares_to_the_drag();
                assert!(held() <= everything_but_scratch_and_binned_sources);
            }
        }
    }

    #[test]
    fn a_drag_gives_up_its_analysis_before_its_dabs_and_both_before_mask_layers_in_use() {
        for total in PHONE_TOTALS {
            let caches = a_drag_that_keeps_dabs_and_an_analysis(total);
            let share = caches.share(Store::Frames);
            let kept = caches.drag.lock().as_ref().unwrap().kept_bytes();
            let mut must_stay_idle = kept;
            for lending in lending_stores() {
                let idle = must_stay_idle.min(caches.share(lending));
                must_stay_idle -= idle;
                let held = caches.share(lending) - idle;
                caches.store(lending).lock().pretend_to_hold(held);
            }
            caches.lend_idle_shares_to_the_drag();
            assert_eq!(caches.analyses_kept_by_the_drag().len(), 1);
            assert_eq!(caches.frames_budget(), share);

            let mask_layers_in_use_past_their_share = |bytes: u64| {
                let in_use = caches.share(Store::MaskLayers) + bytes;
                caches.mask_layers.lock().pretend_to_hold(in_use);
                caches.lend_idle_shares_to_the_drag();
                assert!(caches.frames_budget() >= share);
            };
            mask_layers_in_use_past_their_share(1);
            assert!(caches.analyses_kept_by_the_drag().is_empty());
            assert!(caches.newest_uniform_resources().is_some());
            mask_layers_in_use_past_their_share(kept);
            assert!(caches.newest_uniform_resources().is_none());
        }
    }

    #[test]
    fn a_drag_that_analyses_a_tile_again_twice_in_a_row_keeps_no_analysis_until_it_ends() {
        let gpu = crate::testing::gpu();
        let caches = Caches::new(PHONE_CACHE_TOTAL);
        let right_of = |tile: Region| Region::new(tile.w, 0, tile.w, tile.h);
        const ANOTHER_RANGE_MASK: InstanceId = InstanceId(4);
        let wider = Region::new(0, 0, ANALYSIS_TILE.w + 1, ANALYSIS_TILE.h);
        let keep_for = |mask: InstanceId, tile: Region| {
            let analysis = analysis_of(&gpu, tile);
            let tile = read_by(mask, tile);
            caches.keep_analysis_before_the_dragged_tool(DRAGGED, tile, analysis);
            caches.analyses_kept_by_the_drag().len()
        };
        let keep = |tile: Region| keep_for(RANGE_MASK, tile);
        for analysed_again in [ANALYSIS_TILE, wider] {
            caches.follow_the_drag(Some(DRAGGED));
            let lent = caches.frames_budget();
            assert_eq!(keep(ANALYSIS_TILE), 1);
            assert_eq!(keep(right_of(ANALYSIS_TILE)), 2, "another tile of it");
            assert_eq!(keep_for(ANOTHER_RANGE_MASK, wider), 3);
            assert!(
                keep(analysed_again) > 0,
                "a frame may change the reach once"
            );
            assert_eq!(keep(ANALYSIS_TILE), 0);
            assert_eq!(caches.frames_budget(), lent);
            assert_eq!(keep(ANALYSIS_TILE), 0);
            caches.end_the_drag();
        }
    }

    #[test]
    fn a_drag_that_reused_an_analysis_may_replace_it_whenever_a_frame_needs_another() {
        const REPLACEMENTS: usize = 5;
        let gpu = crate::testing::gpu();
        let caches = Caches::new(PHONE_CACHE_TOTAL);
        caches.follow_the_drag(Some(DRAGGED));
        let with_entries_run = |entries_run: usize| {
            let tile = read_by(RANGE_MASK, ANALYSIS_TILE);
            let analysis = AnalysisPrefix {
                entries_run,
                ..analysis_of(&gpu, ANALYSIS_TILE)
            };
            caches.keep_analysis_before_the_dragged_tool(DRAGGED, tile, analysis);
        };
        for entries_run in 1..=REPLACEMENTS {
            with_entries_run(entries_run);
            let reused = caches.analysis_before_the_dragged_tool(|_| true);
            assert_eq!(reused.map(|prefix| prefix.entries_run), Some(entries_run));
        }
        assert_eq!(caches.analyses_kept_by_the_drag().len(), 1);
    }

    #[test]
    fn an_analysis_a_drag_keeps_is_forgotten_with_its_photo_and_after_a_failed_render() {
        for forget in [Caches::forget_source, Caches::forget_renders_of_source] {
            let caches = a_drag_that_keeps_dabs_and_an_analysis(PHONE_CACHE_TOTAL);
            forget(&caches, "the photo of the drag");
            assert!(caches.analyses_kept_by_the_drag().is_empty());
        }
    }

    #[test]
    fn an_analysis_a_drag_keeps_comes_out_of_what_it_borrows_and_must_fit_in_it() {
        const ANOTHER_TOOL: InstanceId = InstanceId(2);
        let gpu = crate::testing::gpu();
        let keep = |caches: &Caches, dragged: InstanceId| {
            let analysis = analysis_of(&gpu, ANALYSIS_TILE);
            let tile = read_by(RANGE_MASK, ANALYSIS_TILE);
            caches.keep_analysis_before_the_dragged_tool(dragged, tile, analysis);
            (caches.analysis_before_the_dragged_tool(|_| true)).is_some()
        };
        let bytes = analysis_of(&gpu, ANALYSIS_TILE).bytes();
        let caches = Caches::new(PHONE_CACHE_TOTAL);
        caches.follow_the_drag(Some(DRAGGED));
        let lent = caches.frames_budget();
        assert!(!keep(&caches, ANOTHER_TOOL));
        assert!(keep(&caches, DRAGGED));
        assert_eq!(caches.frames_budget(), lent - bytes);
        caches.follow_the_drag(None);
        assert_eq!(caches.frames_budget(), caches.share(Store::Frames));

        let with_too_little_to_lend = Caches::new(bytes);
        with_too_little_to_lend.follow_the_drag(Some(DRAGGED));
        assert!(!keep(&with_too_little_to_lend, DRAGGED));
        with_too_little_to_lend.set_total(PHONE_CACHE_TOTAL);
        assert!(
            !keep(&with_too_little_to_lend, DRAGGED),
            "a drag that ran out of room once would only take the loan of the frames in turns"
        );
    }

    #[test]
    fn a_render_that_lends_to_a_drag_another_thread_just_ended_takes_the_loan_back() {
        let caches = Caches::new(PHONE_CACHE_TOTAL);
        caches.follow_the_drag(Some(DRAGGED));
        let loan = caches.loan_to_the_drag().expect("a drag is on");
        assert!(loan.for_mask_layers > caches.share(Store::MaskLayers));
        caches.end_the_drag();
        caches.lend(loan);
        assert_eq!(caches.frames_budget(), caches.share(Store::Frames));
        let mask_layers = caches.mask_layers.lock().budget();
        assert_eq!(mask_layers, caches.share(Store::MaskLayers));
    }

    #[test]
    fn letting_a_photo_or_every_cache_go_ends_the_drag_that_filled_them() {
        let at_full_size = crate::scale::ReadScale::SOURCE.bits();
        let reaching = |px| ReachPx { x: px, y: px };
        type Ending = (&'static str, fn(&Caches));
        let endings: [Ending; 4] = [
            ("the gesture ended", Caches::end_the_drag),
            ("the photo closed", |caches| caches.forget_source("photo")),
            ("the app went idle", Caches::release_idle),
            ("the caches were cleared", Caches::clear),
        ];
        for (what, end) in endings {
            let caches = a_drag_that_keeps_dabs_and_an_analysis(PHONE_CACHE_TOTAL);
            caches.the_drag_changed_the_reach(DRAGGED, at_full_size, reaching(1));
            assert!(caches.the_drag_changed_the_reach(DRAGGED, at_full_size, reaching(2)));
            end(&caches);
            assert!(caches.newest_uniform_resources().is_none(), "{what}");
            assert_eq!(
                caches.frames_budget(),
                caches.share(Store::Frames),
                "{what}, and the frames still borrow"
            );
            caches.follow_the_drag(Some(DRAGGED));
            assert!(caches.analyses_kept_by_the_drag().is_empty(), "{what}");
            assert!(
                !caches.the_drag_changed_the_reach(DRAGGED, at_full_size, reaching(3)),
                "{what}, and the next drag of the same id still knows the last one"
            );
        }
    }
}
