//! Opening photos: the open plan, embedded previews and raw proxies, re-editable
//! originals and the default raw tools.

use super::*;

/// Progression of the currently opened photo's preview source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum OpenStage {
    /// No pixels displayed yet for this photo.
    None,
    /// Stage 1: unedited embedded JPEG extracted from the RAW before full decode.
    Embedded,
    /// Stage 2: edited preview developed from the engine's CFA-aware binned source.
    Binned,
    /// Stage 3: full-quality preview proxy ready (or small photo that skipped Stage 2).
    Full,
}

/// Edits kept for the session only (a photo opened outside the library: tests and the
/// desktop scene).
pub(crate) struct SessionStore;

impl EditStore for SessionStore {
    fn load(&self, _: &SourceId) -> Result<Option<EditRecord>, IoError> {
        Ok(None)
    }
    fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
        Ok(())
    }
}

pub(crate) struct Opened {
    pub(crate) rec: EditRecord,
    pub(crate) name: String,
    /// The open generation this answer belongs to. `open_result` ignores answers whose
    /// generation no longer matches: a newer open (or a GPU reset, which also bumps the
    /// counter) superseded them, and their worker left the engine untouched.
    pub(crate) open_gen: u64,
    /// True when the opened source is large enough to benefit from a Stage-2 binned develop
    /// before building the full-quality preview proxy in the background.
    pub(crate) use_binned_stage: bool,
    /// The opened file's content key: where the library keeps its edits. The record's own
    /// source differs when the file is a re-editable export ([`nd_export`]): the record then
    /// edits the original inside it, or linked by it.
    pub(crate) key: SourceId,
    /// The original the record edits, for exports.
    pub(crate) original: Arc<nd_export::Original>,
    /// Something to tell the user about the open (a re-editable export opened as a plain
    /// photo, and why).
    pub(crate) notice: Option<String>,
}

/// Finds a library photo's file by its content key (re-editable exports of raws link their
/// original by it). Called on the open worker.
pub(crate) type FindOriginal = Arc<dyn Fn(&SourceId) -> Option<FileHandle> + Send + Sync>;

/// The content key of a photo file's bytes: the source id of a record that edits these bytes,
/// the key a library entry keeps its edits under (its file's key, which for a re-editable
/// export differs from its record's source: the original's), and what a re-editable export
/// of a raw links its original by.
/// `photo-<xxh64 of the bytes, seed 0, 16 lowercase hex digits>-<byte length>`: a stable,
/// documented hash, since the key is written into files (`docs/formats/reeditable-jpeg.md`).
/// Identity comes from the bytes, not the display name: two photos with the same file name
/// are different sources.
pub(crate) fn content_key(bytes: &[u8]) -> SourceId {
    key_of(twox_hash::XxHash64::oneshot(0, bytes), bytes.len() as u64)
}

/// [`content_key`] of everything `r` reads, streamed (a raw file need not fit in memory).
pub(crate) fn content_key_of(mut r: impl std::io::Read) -> std::io::Result<SourceId> {
    use std::hash::Hasher;
    let mut h = twox_hash::XxHash64::with_seed(0);
    let (mut buf, mut len) = (vec![0u8; 1 << 16], 0u64);
    loop {
        match r.read(&mut buf) {
            Ok(0) => return Ok(key_of(h.finish(), len)),
            Ok(n) => {
                h.write(&buf[..n]);
                len += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

pub(crate) fn key_of(hash: u64, len: u64) -> SourceId {
    SourceId(format!("photo-{hash:016x}-{len}"))
}

/// Stage-1 embedded JPEG preview delivered from the open worker before full RAW decode.
pub(crate) struct EmbeddedOut {
    pub(crate) open_gen: u64,
    pub(crate) w: u32,
    pub(crate) h: u32,
    pub(crate) rgba: Vec<u8>,
}

/// Stage-3 background full-quality proxy build result.
pub(crate) struct ProxyUpgradeOut {
    pub(crate) open_gen: u64,
    pub(crate) edit_rev: u64,
    pub(crate) crop_view: Option<CropView>,
    pub(crate) preview: PreviewOut,
}

/// Why an open failed. `cleared` says whether the previously open photo had already
/// been released from the engine when the failure happened: only then must the app drop
/// it. An early failure (unreadable or empty file) never touched the engine, so the
/// photo on screen — and its edits — stay exactly as they were.
#[derive(Debug)]
pub(crate) struct OpenErr {
    pub(crate) msg: String,
    pub(crate) kind: OpenFailure,
    pub(crate) cleared: bool,
    pub(crate) open_gen: u64,
}

/// What made an open fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenFailure {
    /// The file couldn't be read (it may be gone).
    Unreadable,
    /// The file is empty.
    Empty,
    /// A newer open (or a GPU reset) took its place.
    Superseded,
    /// The engine couldn't open it (not a photo it can decode, or a panic).
    Engine,
}

impl OpenErr {
    /// Failure before the engine was touched: the current photo is unaffected.
    pub(crate) fn early(kind: OpenFailure, msg: impl Into<String>, open_gen: u64) -> Self {
        Self {
            msg: msg.into(),
            kind,
            cleared: false,
            open_gen,
        }
    }

    /// Failure after `clear_sources`: the previously open photo is gone for good.
    pub(crate) fn cleared(msg: impl Into<String>, open_gen: u64) -> Self {
        Self {
            msg: msg.into(),
            kind: OpenFailure::Engine,
            cleared: true,
            open_gen,
        }
    }
}

impl State {
    pub(crate) fn set_open_stage(&mut self, stage: OpenStage) {
        if self.open_stage != stage {
            self.open_stage = stage;
            #[cfg(test)]
            if stage != OpenStage::None {
                self.open_stage_log.push(stage);
            }
        }
    }

    /// Opens `handle` outside the library (tests): its edits live for the session only.
    #[cfg(test)]
    pub(crate) fn open(&mut self, handle: FileHandle) {
        self.open_with_store(handle, Arc::new(SessionStore));
    }

    /// Opens `handle` in the editor as the next photo, with its edits loaded from `store`
    /// (see [`State::open_with`]); a re-editable export of a raw finds no original. (Tests;
    /// the app opens library photos.)
    #[cfg(test)]
    pub(crate) fn open_with_store(&mut self, handle: FileHandle, store: Arc<dyn EditStore>) {
        self.open_with(handle, store, None);
    }

    /// The raw tools a new raw photo's record gets ([`DEFAULT_RAW_TOOLS`], as Settings
    /// leave them).
    pub(crate) fn raw_tools(&self) -> Vec<&'static str> {
        DEFAULT_RAW_TOOLS
            .into_iter()
            .filter(|&t| t != VIGNETTE_CORRECTION || self.settings.raw_vignette_correction)
            .collect()
    }

    /// Opens `handle` in the editor as the next photo on a worker thread, releasing the
    /// previous one, with its edits loaded from and saved to `store`. A re-editable export
    /// ([`nd_export`]) opens its original instead, with its edits; `find` finds a linked
    /// original. Concurrent opens are latest-wins: the worker of a superseded open bails
    /// before touching the engine (see `open_photo`), so it can never wipe the newer photo's
    /// source out from under it.
    pub(crate) fn open_with(
        &mut self,
        handle: FileHandle,
        store: Arc<dyn EditStore>,
        find: Option<FindOriginal>,
    ) {
        let Some(eng) = self.engine.clone() else {
            return;
        };
        // The library photo being edited keeps its edits; the next one opens in the editor.
        library_ui::save_now(self);
        self.lib.screen = library_ui::Screen::Editor;
        let raw_tools = self.raw_tools();
        // Both bumps happen on the UI thread, the moment the picker answered: every
        // in-flight preview is stale from now on (its source is about to be freed), and
        // this open owns the generation the worker must still see to be allowed to
        // touch the engine.
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.tile_worker.cancel();
        self.proxy_upgrade.cancel();
        self.settle.cancel();
        self.clear_render_busy();
        self.end_original_hold();
        self.original_gen.fetch_add(1, Ordering::SeqCst);
        self.original_rendered.cancel();
        self.clear_original_busy();
        *self.embedded_slot.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let open_gen = self.open_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.open_in_flight = true;
        let (gens, lock, embedded_slot, waker) = (
            self.open_gen.clone(),
            self.render_lock.clone(),
            self.embedded_slot.clone(),
            self.waker.clone(),
        );
        let platform = self.lib.media.clone();
        self.opened.request(handle, move |h| {
            // A panicked open leaves the engine in an unknown state: assume the worst
            // (the previous photo was already released) and report it as such.
            guard(
                move || {
                    open_photo_with(
                        &eng,
                        &gens,
                        open_gen,
                        &lock,
                        &embedded_slot,
                        waker.as_ref(),
                        store.as_ref(),
                        find.as_ref(),
                        &raw_tools,
                        Some(platform.as_ref()),
                        h,
                    )
                },
                |panic| OpenErr::cleared(panic, open_gen),
            )
        });
    }

    /// Lands a finished open: a new photo replaces everything derived from the old one.
    /// An answer from a superseded open (a newer one requested, or a GPU reset — both
    /// bump the open generation) is ignored: its worker bailed without touching the
    /// engine, so the photo on screen stays exactly as it was.
    pub(crate) fn open_result(&mut self, r: Result<Opened, OpenErr>) {
        let current = self.open_gen.load(Ordering::SeqCst);
        match r {
            Ok(o) if o.open_gen != current => {}
            Err(e) if e.open_gen != current => {}
            Ok(o) => {
                self.open_in_flight = false;
                // Any render still in flight was for the previous photo (or a mid-open
                // edit of it): supersede it before swapping the record.
                self.generation.fetch_add(1, Ordering::SeqCst);
                // If Stage 1 already put this photo's embedded JPEG on screen, keep those
                // pixels visible while Stage 2 renders so there is never a black/empty gap.
                let keep_embedded = self.open_stage == OpenStage::Embedded
                    && self.embedded_open_gen == o.open_gen
                    && self.has_preview;
                let emb_frame_px = self.frame_px;
                self.rec = Some(o.rec);
                self.name = o.name;
                self.original = Some(o.original);
                self.open_key = Some(o.key);
                self.reset_view_state();
                self.edit_rev += 1;
                if keep_embedded {
                    self.has_preview = true;
                    self.frame_px = emb_frame_px;
                    self.base_frame_px = emb_frame_px;
                    self.open_stage = OpenStage::Embedded;
                    self.embedded_open_gen = o.open_gen;
                } else {
                    self.has_preview = false;
                }
                self.needs_full_proxy = o.use_binned_stage;
                self.render(Quality::Final);
                if let Some(n) = o.notice {
                    self.show_toast(n, ToastKind::Info);
                }
                library_ui::opened(self);
            }
            Err(e) => {
                self.open_in_flight = false;
                if self.gpu_lost() {
                    self.engine_lost();
                    return;
                }
                if e.cleared {
                    // The open already released the previous photo's pixels from the
                    // engine; show the empty state rather than a photo that can no
                    // longer render.
                    self.rec = None;
                    self.name.clear();
                    self.reset_view_state();
                    self.has_preview = false;
                }
                // An early failure (unreadable or empty file) never touched the engine:
                // the current photo, its edits and its preview are kept, and only a
                // transient toast reports the error.
                self.show_toast(format!("Could not open: {}", e.msg), ToastKind::Error);
                library_ui::open_failed(self, e.kind);
            }
        }
    }

    /// Closes the photo in the editor (leaving it for the Library): cancels its open and
    /// renders, drops everything derived from it, and frees its decoded pixels in the engine
    /// ([`State::free_sources`]). An export of this photo still rendering goes on: the pixels
    /// are freed once it lands, and until then no other photo opens
    /// ([`State::finishing_export`]).
    pub(crate) fn close_photo(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.opened.cancel();
        self.open_in_flight = false;
        self.proxy_upgrade.cancel();
        self.settle.cancel();
        self.slow_render.cancel();
        self.original_rendered.cancel();
        self.curve_hist_req.cancel();
        self.clear_render_busy();
        self.clear_original_busy();
        *self.embedded_slot.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let open_gen = self.open_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.lib.editing = None;
        if let Some(rec) = self.rec.take()
            && self.export_source.as_ref() == Some(&rec.source.id)
        {
            self.closed_export = true;
        }
        self.name.clear();
        self.original = None;
        self.open_key = None;
        self.export_panel = None;
        self.reset_view_state();
        self.has_preview = false;
        // The Library's thumbnail job already copied it.
        self.preview = GpuImage::new();
        if !self.closed_export {
            self.free_sources(open_gen);
        }
    }

    /// Frees the engine's decoded photos on a worker, under the render lock, unless an open
    /// newer than `open_gen` took over meanwhile (it frees them itself).
    pub(crate) fn free_sources(&self, open_gen: u64) {
        let Some(eng) = self.engine.clone() else {
            return;
        };
        let (lock, gens) = (self.render_lock.clone(), self.open_gen.clone());
        let spawned = std::thread::Builder::new()
            .name("prism-close".into())
            .spawn(move || {
                let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                if gens.load(Ordering::SeqCst) == open_gen {
                    eng.clear_sources();
                }
            });
        if let Err(e) = spawned {
            eprintln!("prism: can't free the closed photo: {e}");
        }
    }
}

/// Downscales an oversized embedded JPEG preview on CPU to fit within [`PREVIEW_LONG_EDGE`]
/// so Stage 1 uploads quickly to Rune without consuming excessive texture memory.
pub(crate) fn fit_embedded_rgba(w: u32, h: u32, rgba: Vec<u8>) -> (u32, u32, Vec<u8>) {
    let long = w.max(h);
    let max_long = PREVIEW_LONG_EDGE as u32;
    if long <= max_long || w == 0 || h == 0 {
        return (w, h, rgba);
    }
    let scale = max_long as f32 / long as f32;
    let nw = ((w as f32 * scale).round() as u32).max(1);
    let nh = ((h as f32 * scale).round() as u32).max(1);
    let Some(img) = image::RgbaImage::from_raw(w, h, rgba) else {
        return (w, h, Vec::new());
    };
    let resized = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
    (nw, nh, resized.into_raw())
}

/// Opens `handle` off the UI thread. `open_gen` is this open's identity in `gens`
/// (bumped by every open request and by `engine_lost`): the worker checks it before
/// and after acquiring `lock`, and a superseded open bails without touching the
/// engine — it can never wipe a newer photo's source out from under it. Early
/// failures (unreadable or empty file) happen before the engine is touched and leave
/// the current photo intact; everything from `clear_sources` on runs under `lock`, so
/// an in-flight preview or export never loses its source mid-render.
pub(crate) fn open_photo(
    eng: &Engine,
    gens: &AtomicU64,
    open_gen: u64,
    lock: &Mutex<()>,
    handle: FileHandle,
) -> Result<Opened, OpenErr> {
    let slot = Mutex::new(None);
    open_photo_with(
        eng,
        gens,
        open_gen,
        lock,
        &slot,
        None,
        &SessionStore,
        None,
        &DEFAULT_RAW_TOOLS,
        None,
        handle,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_photo_with(
    eng: &Engine,
    gens: &AtomicU64,
    open_gen: u64,
    lock: &Mutex<()>,
    embedded_slot: &Mutex<Option<EmbeddedOut>>,
    waker: Option<&Waker>,
    store: &dyn EditStore,
    find: Option<&FindOriginal>,
    raw_tools: &[&str],
    platform: Option<&dyn media::Media>,
    handle: FileHandle,
) -> Result<Opened, OpenErr> {
    // One read into memory, moved once into the shared buffer `MemorySource` hands the
    // decoder through `SourceIo::bytes`, so decoding reuses it without re-reading.
    // This stays outside `lock`: file I/O must not block rendering.
    let bytes: Arc<Vec<u8>> = Arc::new(handle.read_bytes().map_err(|e| {
        OpenErr::early(
            OpenFailure::Unreadable,
            format!("read failed: {e}"),
            open_gen,
        )
    })?);
    if bytes.is_empty() {
        return Err(OpenErr::early(
            OpenFailure::Empty,
            "the file is empty",
            open_gen,
        ));
    }
    let name = handle.name().to_string();
    // The name stays for display and the export suggestion.
    let key = content_key(&bytes);
    let mut plan = reeditable_original(bytes.clone(), key.clone(), find);
    // Stale while queued: a newer open (or a GPU reset) superseded this one; touching
    // the engine now could wipe the newer photo's source.
    if gens.load(Ordering::SeqCst) != open_gen {
        return Err(OpenErr::early(
            OpenFailure::Superseded,
            "superseded",
            open_gen,
        ));
    }
    // Stage 1: extract the largest embedded JPEG preview before full RAW decode (outside
    // `lock`, pure CPU). Skip when the photo has saved edits so we don't flash an unedited
    // embedded preview over edited work.
    let saved = plan.store(store, &key).load(&plan.id).ok().flatten();
    let has_saved_edits = saved.as_ref().is_some_and(|r| !r.stack.is_empty());
    let preview_src = MemorySource {
        id: plan.id.clone(),
        bytes: plan.bytes.clone(),
    };
    if !has_saved_edits
        && let Ok(Some((size, rgba))) = Engine::embedded_preview(&preview_src)
        && gens.load(Ordering::SeqCst) == open_gen
    {
        let (w, h, rgba) = fit_embedded_rgba(size.w, size.h, rgba);
        if w > 0 && h > 0 && !rgba.is_empty() && gens.load(Ordering::SeqCst) == open_gen {
            *embedded_slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(EmbeddedOut {
                open_gen,
                w,
                h,
                rgba,
            });
            if let Some(w) = waker {
                w();
            }
        }
    }
    drop(preview_src);
    // One GPU render at a time; a panic under the lock must not poison it.
    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
    // Stale after waiting behind a render: skip the engine work entirely.
    if gens.load(Ordering::SeqCst) != open_gen {
        return Err(OpenErr::early(
            OpenFailure::Superseded,
            "superseded",
            open_gen,
        ));
    }
    // Release the previous photo before decoding this one, so two full photos are
    // never in RAM at once. From here on a failed open leaves the app without a photo
    // rather than with one whose pixels are gone.
    eng.clear_sources();
    let (size, rec) = match open_plan(eng, &plan, store, &key, raw_tools, platform) {
        Ok(r) => r,
        // A re-editable export whose original or edits the engine can't use opens as the
        // JPEG it is.
        Err(e) if plan.file_record.is_some() => {
            eng.clear_sources();
            plan = Plan::fallback(
                bytes.clone(),
                key.clone(),
                format!("This photo's Prism edits can't be used ({e}): opened the JPEG"),
            );
            open_plan(eng, &plan, store, &key, raw_tools, platform)
                .map_err(|e| OpenErr::cleared(e, open_gen))?
        }
        Err(e) => return Err(OpenErr::cleared(e, open_gen)),
    };
    drop(bytes);
    let use_binned_stage = should_use_binned_stage(eng, &rec, size);
    // The file can be read again for an export that embeds the original; its bytes are not
    // kept.
    let file = Some(plan.linked.clone().unwrap_or(handle));
    let original = Arc::new(nd_export::Original::new(plan.id.clone(), &plan.bytes, file));
    Ok(Opened {
        rec,
        name,
        open_gen,
        use_binned_stage,
        key,
        original,
        notice: plan.notice,
    })
}

/// Opens `plan`'s bytes in the engine with the record [`Plan::store`] gives, then fits the
/// record to the source (see below). Bytes the engine can't decode (a HEIC) are decoded by
/// `platform` when given ([`platform_source`]). A record from a re-editable export must also
/// pass the engine's validation: it comes from a file, not from Prism's own store.
pub(crate) fn open_plan(
    eng: &Engine,
    plan: &Plan,
    store: &dyn EditStore,
    key: &SourceId,
    raw_tools: &[&str],
    platform: Option<&dyn media::Media>,
) -> Result<(prism_core::Size, EditRecord), String> {
    let src = MemorySource {
        id: plan.id.clone(),
        bytes: plan.bytes.clone(),
    };
    let store = plan.store(store, key);
    let saved = store.load(&src.id).map_err(|e| e.to_string())?.is_some();
    // What the record is fitted to: the source's size, reference and mosaic (a raw's).
    let (size, source, cfa, mut rec) = match eng.open(&src, &store) {
        Ok((img, rec)) => {
            let cfa = match &img.pixels {
                SourcePixels::Mosaic(m) => Some(m.cfa.clone()),
                SourcePixels::Rgb(_) => None,
            };
            let source = SourceRef {
                id: img.id.clone(),
                content_hash: img.content_hash,
            };
            (img.size, source, cfa, rec)
        }
        // Only a HEIF goes to the platform: any other error (over the size limit, a raw the
        // engine doesn't support) stands.
        Err(e) if !media::is_heif(&src.bytes) => return Err(e.to_string()),
        Err(e) => {
            let max = eng.max_megapixels();
            let max_pixels = match max {
                0 => u64::MAX,
                m => m as u64 * 1_000_000,
            };
            // Checked before decoding, as the engine checks the formats it decodes.
            if let Some((width, height)) = media::heif_size(&src.bytes)
                && width as u64 * height as u64 > max_pixels
            {
                let max_megapixels = max;
                return Err(IoError::TooLarge { width, height, max_megapixels }.to_string());
            }
            let decoded = platform.map(|m| platform_source(m, &src.id, &src.bytes, max_pixels));
            let Some(img) = decoded.transpose()?.flatten() else {
                return Err(e.to_string());
            };
            let (size, source) = (
                img.size,
                SourceRef {
                    id: img.id.clone(),
                    content_hash: img.content_hash,
                },
            );
            let fresh = eng.add_source(img).map_err(|e| e.to_string())?;
            let mut rec = store
                .load(&src.id)
                .map_err(|e| e.to_string())?
                .unwrap_or(fresh);
            eng.upgrade(&mut rec);
            (size, source, None, rec)
        }
    };
    // A library photo's record follows its entry, so it may have been made from the file's
    // bytes before another app changed them: it now edits these bytes, with a raw block only
    // if they are a raw mosaic (another app may have replaced the file with another format).
    if rec.source.id != source.id {
        rec.source = source;
        match &cfa {
            Some(cfa) if rec.raw.is_none() => {
                if let Some(def) = eng.demosaic_tools(cfa).first().copied() {
                    rec.raw = Some(RawBlock {
                        demosaic: rec.instance(def),
                        tools: vec![],
                    });
                    add_default_raw_tools(eng, &mut rec, raw_tools);
                }
            }
            Some(_) => {}
            None => rec.raw = None,
        }
    }
    if !saved {
        add_default_raw_tools(eng, &mut rec, raw_tools);
    }
    if plan.file_record.is_some() {
        let errors: Vec<String> = eng
            .validate(&rec)
            .into_iter()
            .filter_map(|i| match i {
                prism_core::Issue::Error { msg, .. } => Some(msg),
                prism_core::Issue::Advisory { .. } => None,
            })
            .collect();
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
    }
    Ok((size, rec))
}

/// Photo bytes the engine can't decode (a HEIC) decoded by `platform` at full size
/// ([`media::Media::decode_image`], at most `max_pixels`) as an sRGB source `id`; `None` when
/// it can't either.
pub(crate) fn platform_source(
    platform: &dyn media::Media,
    id: &SourceId,
    bytes: &[u8],
    max_pixels: u64,
) -> Result<Option<prism_core::io::SourceImage>, String> {
    let Some(t) = platform.decode_image(bytes, None, max_pixels)? else {
        return Ok(None);
    };
    let space = prism_core::ColorSpace::builtin("srgb").ok_or("no sRGB")?;
    let lut: Vec<f32> = (0..=255u8)
        .map(|v| space.transfer.decode(v as f64 / 255.0) as f32)
        .collect();
    let px = t
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            let c = |v: u8| lut[v as usize];
            [c(p[0]), c(p[1]), c(p[2]), p[3] as f32 / 255.0]
        })
        .collect();
    Ok(Some(prism_core::io::SourceImage::new(
        id.clone(),
        prism_core::util::hash_bytes(bytes),
        prism_core::Size::new(t.width, t.height),
        space.primaries,
        SourcePixels::Rgb(px),
    )))
}

/// What an open decodes, and with which record.
pub(crate) struct Plan {
    /// The bytes to decode: the file, or a re-editable export's original.
    pub(crate) bytes: Arc<Vec<u8>>,
    /// Their content key.
    pub(crate) id: SourceId,
    /// A re-editable export's own record (its original opens).
    pub(crate) file_record: Option<EditRecord>,
    /// The file is a re-editable export opened as its own JPEG: a kept record made for its
    /// original must not be applied to it.
    pub(crate) fallback: bool,
    /// The linked library photo opened as the original.
    pub(crate) linked: Option<FileHandle>,
    /// Why a re-editable export opens as a plain photo.
    pub(crate) notice: Option<String>,
}

impl Plan {
    /// The file itself.
    pub(crate) fn plain(bytes: Arc<Vec<u8>>, key: SourceId) -> Self {
        Self {
            bytes,
            id: key,
            file_record: None,
            fallback: false,
            linked: None,
            notice: None,
        }
    }

    /// A re-editable export opened as its own JPEG, saying why.
    pub(crate) fn fallback(bytes: Arc<Vec<u8>>, key: SourceId, notice: String) -> Self {
        Self {
            fallback: true,
            notice: Some(notice),
            ..Self::plain(bytes, key)
        }
    }

    /// The store the open reads: the record kept under the file's key `key` (see
    /// [`OpenStore`]).
    pub(crate) fn store<'a>(&'a self, inner: &'a dyn EditStore, key: &SourceId) -> OpenStore<'a> {
        OpenStore {
            inner,
            key: key.clone(),
            source: self.id.clone(),
            file_record: self.file_record.as_ref(),
            fallback: self.fallback,
        }
    }
}

/// What to open for the file `bytes` (content key `key`): a re-editable export's original
/// (embedded, or the linked library photo `find` finds) with the export's record, else the
/// file itself. A re-editable export that can't be used opens as its own JPEG, with a notice
/// saying why.
pub(crate) fn reeditable_original(bytes: Arc<Vec<u8>>, key: SourceId, find: Option<&FindOriginal>) -> Plan {
    // The reader is careful, but a panic in it (or the zstd decoder) must not lose the photo.
    let found = guard(
        || nd_export::read(&bytes),
        |p| format!("it crashed the reader ({p})"),
    );
    let fallback = |bytes, why: String| Plan::fallback(bytes, key.clone(), why);
    match found {
        Ok(None) => Plan::plain(bytes, key),
        Ok(Some(nd_export::Found::Embedded {
            original,
            source,
            record,
        })) => Plan {
            bytes: Arc::new(bytes[original].to_vec()),
            id: source,
            file_record: Some(record),
            fallback: false,
            linked: None,
            notice: None,
        },
        Ok(Some(nd_export::Found::Linked { source, record })) => {
            let Some(h) = find.and_then(|f| f(&source)) else {
                return fallback(
                    bytes,
                    "The original of this photo isn't in the library: opened the JPEG".into(),
                );
            };
            match h.read_bytes() {
                Err(e) => fallback(
                    bytes,
                    format!("The original of this photo couldn't be read ({e}): opened the JPEG"),
                ),
                Ok(b) if content_key(&b) != source => fallback(
                    bytes,
                    "The original of this photo changed since the export: opened the JPEG".into(),
                ),
                Ok(b) => Plan {
                    bytes: Arc::new(b),
                    id: source,
                    file_record: Some(record),
                    fallback: false,
                    linked: Some(h),
                    notice: None,
                },
            }
        }
        Err(e) => fallback(
            bytes,
            format!("This photo's Prism edits can't be used ({e}): opened the JPEG"),
        ),
    }
}

/// The edit store an open reads: the record kept under the file's own `key` (a library
/// entry's store ignores the key and gives the entry's).
/// - A re-editable export (`file_record` is its record): a kept record counts only if it
///   edits the same original (`source`); else the export's record does.
/// - A re-editable export opened as its own JPEG (`fallback`): a kept record counts only if
///   it edits this JPEG; one made for the original is not applied (it stays on disk until
///   the photo is edited).
/// - Any other file: the kept record, whatever it edits (another app may have changed the
///   file).
pub(crate) struct OpenStore<'a> {
    pub(crate) inner: &'a dyn EditStore,
    pub(crate) key: SourceId,
    pub(crate) source: SourceId,
    pub(crate) file_record: Option<&'a EditRecord>,
    pub(crate) fallback: bool,
}

impl EditStore for OpenStore<'_> {
    fn load(&self, _id: &SourceId) -> Result<Option<EditRecord>, IoError> {
        let kept = self.inner.load(&self.key)?;
        Ok(match (self.file_record, kept) {
            (Some(f), Some(k)) if k.source.id != self.source => Some(f.clone()),
            (Some(f), None) => Some(f.clone()),
            (None, Some(k)) if self.fallback && k.source.id != self.key => None,
            (_, kept) => kept,
        })
    }

    fn save(&self, _id: &SourceId, rec: &EditRecord) -> Result<(), IoError> {
        self.inner.save(&self.key, rec)
    }
}

/// Raw block tools a newly opened raw photo starts with (not one with saved edits). The
/// RAW panel's switches still take them off.
pub(crate) const DEFAULT_RAW_TOOLS: [&str; 1] = [VIGNETTE_CORRECTION];

/// Adds `tools` (some of [`DEFAULT_RAW_TOOLS`]: the Settings screen can leave Vignette
/// Correction out) to a new record's raw block (non-raw photos have none).
pub(crate) fn add_default_raw_tools(eng: &Engine, rec: &mut EditRecord, tools: &[&str]) {
    for &tool in tools {
        let Some(def) = eng.registry().tool(&ToolId::new(tool)) else {
            continue;
        };
        let missing = rec
            .raw
            .as_ref()
            .is_some_and(|r| r.tools.iter().all(|t| t.tool != def.id));
        if missing {
            let inst = rec.instance(def);
            if let Some(raw) = rec.raw.as_mut() {
                raw.tools.push(inst);
            }
        }
    }
}
