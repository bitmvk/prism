use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum OpenStage {
    None,
    Embedded,
    Binned,
    Full,
}

pub(crate) struct SessionStore;

impl EditStore for SessionStore {
    fn load(&self, _: &SourceId) -> Result<Option<prism_core::edit::SavedRecord>, IoError> {
        Ok(None)
    }
    fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
        Ok(())
    }
}

pub(crate) struct Opened {
    pub(crate) rec: EditRecord,
    pub(crate) name: String,
    pub(crate) open_gen: u64,
    pub(crate) use_binned_stage: bool,
    pub(crate) key: SourceId,
    pub(crate) source_exif: Option<Arc<[u8]>>,
}

const CONTENT_KEY_XXH64_SEED: u64 = 0;

pub(crate) fn content_key(bytes: &[u8]) -> SourceId {
    key_of(
        twox_hash::XxHash64::oneshot(CONTENT_KEY_XXH64_SEED, bytes),
        bytes.len() as u64,
    )
}

pub(crate) fn key_of(hash: u64, len: u64) -> SourceId {
    SourceId(format!("photo-{hash:016x}-{len}"))
}

pub(crate) struct EmbeddedOut {
    pub(crate) open_gen: u64,
    pub(crate) w: u32,
    pub(crate) h: u32,
    pub(crate) rgba: Vec<u8>,
}

pub(crate) struct ProxyUpgradeOut {
    pub(crate) open_gen: u64,
    pub(crate) edit_rev: u64,
    pub(crate) crop_view: Option<CropView>,
    pub(crate) preview: PreviewOut,
}

#[derive(Debug)]
pub(crate) struct OpenErr {
    pub(crate) msg: String,
    pub(crate) kind: OpenFailure,
    pub(crate) previous_photo_released: bool,
    pub(crate) open_gen: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenFailure {
    Unreadable,
    Empty,
    Superseded,
    Engine,
}

impl OpenErr {
    pub(crate) fn before_engine_touched(
        kind: OpenFailure,
        msg: impl Into<String>,
        open_gen: u64,
    ) -> Self {
        Self {
            msg: msg.into(),
            kind,
            previous_photo_released: false,
            open_gen,
        }
    }

    pub(crate) fn after_previous_released(msg: impl Into<String>, open_gen: u64) -> Self {
        Self {
            msg: msg.into(),
            kind: OpenFailure::Engine,
            previous_photo_released: true,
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

    #[cfg(test)]
    pub(crate) fn open(&mut self, handle: FileHandle) {
        self.open_with_store(handle, Arc::new(SessionStore));
    }

    #[cfg(test)]
    pub(crate) fn open_with_store(&mut self, handle: FileHandle, store: Arc<dyn EditStore>) {
        self.open_with(handle, store);
    }

    pub(crate) fn raw_tools(&self) -> Vec<&'static str> {
        DEFAULT_RAW_TOOLS
            .into_iter()
            .filter(|&t| t != VIGNETTE_CORRECTION || self.settings.raw_vignette_correction)
            .collect()
    }

    pub(crate) fn open_with(
        &mut self,
        handle: FileHandle,
        store: Arc<dyn EditStore>,
    ) {
        let Some(eng) = self.engine.clone() else {
            return;
        };
        library_ui::save_now(self);
        self.lib.screen = library_ui::Screen::Editor;
        let raw_tools = self.raw_tools();
        let open_gen = self.cancel_renders_and_claim_open_generation();
        self.open_in_flight = true;
        let (gens, lock, embedded_slot, waker) = (
            self.open_gen.clone(),
            self.render_lock.clone(),
            self.embedded_slot.clone(),
            self.waker.clone(),
        );
        let platform = self.lib.media.clone();
        self.opened.request(handle, move |h| {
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
                        &raw_tools,
                        Some(platform.as_ref()),
                        h,
                    )
                },
                |panic| OpenErr::after_previous_released(panic, open_gen),
            )
        });
    }

    fn cancel_renders_and_claim_open_generation(&mut self) -> u64 {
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
        self.open_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn open_result(&mut self, r: Result<Opened, OpenErr>) {
        let current = self.open_gen.load(Ordering::SeqCst);
        match r {
            Ok(o) if o.open_gen != current => {}
            Err(e) if e.open_gen != current => {}
            Ok(o) => {
                self.open_in_flight = false;
                self.generation.fetch_add(1, Ordering::SeqCst);
                let embedded_preview_on_screen = self.open_stage == OpenStage::Embedded
                    && self.embedded_open_gen == o.open_gen
                    && self.has_preview;
                let emb_frame_px = self.frame_px;
                self.rec = Some(o.rec);
                self.name = o.name;
                self.source_exif = o.source_exif;
                self.open_key = Some(o.key);
                self.reset_view_state();
                self.edit_rev += 1;
                if embedded_preview_on_screen {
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
                library_ui::opened(self);
            }
            Err(e) => {
                self.open_in_flight = false;
                if self.gpu_lost() {
                    self.engine_lost();
                    return;
                }
                if e.previous_photo_released {
                    self.rec = None;
                    self.name.clear();
                    self.reset_view_state();
                    self.has_preview = false;
                }
                self.show_toast(format!("Could not open: {}", e.msg), ToastKind::Error);
                library_ui::open_failed(self, e.kind);
            }
        }
    }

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
        self.source_exif = None;
        self.open_key = None;
        self.export_panel = None;
        self.reset_view_state();
        self.has_preview = false;
        self.preview = GpuImage::new();
        if !self.closed_export {
            self.free_sources(open_gen);
        }
    }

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
        &DEFAULT_RAW_TOOLS,
        None,
        handle,
    )
}

fn bail_if_superseded(gens: &AtomicU64, open_gen: u64) -> Result<(), OpenErr> {
    if gens.load(Ordering::SeqCst) != open_gen {
        return Err(OpenErr::before_engine_touched(
            OpenFailure::Superseded,
            "superseded",
            open_gen,
        ));
    }
    Ok(())
}

fn publish_embedded_preview_unless_edited(
    eng: &Engine,
    bytes: &Arc<Vec<u8>>,
    store: &dyn EditStore,
    key: &SourceId,
    gens: &AtomicU64,
    open_gen: u64,
    embedded_slot: &Mutex<Option<EmbeddedOut>>,
    waker: Option<&Waker>,
) {
    let saved = store.load(key).ok().flatten().and_then(|s| eng.admit(s).ok());
    if saved.as_ref().is_some_and(|r| !r.stack.is_empty()) {
        return;
    }
    let preview_src = MemorySource {
        id: key.clone(),
        bytes: bytes.clone(),
    };
    let Ok(Some((size, rgba))) = Engine::embedded_preview(&preview_src) else {
        return;
    };
    if gens.load(Ordering::SeqCst) != open_gen {
        return;
    }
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_photo_with(
    eng: &Engine,
    gens: &AtomicU64,
    open_gen: u64,
    lock: &Mutex<()>,
    embedded_slot: &Mutex<Option<EmbeddedOut>>,
    waker: Option<&Waker>,
    store: &dyn EditStore,
    raw_tools: &[&str],
    platform: Option<&dyn media::Media>,
    handle: FileHandle,
) -> Result<Opened, OpenErr> {
    let bytes: Arc<Vec<u8>> = Arc::new(handle.read_bytes().map_err(|e| {
        OpenErr::before_engine_touched(
            OpenFailure::Unreadable,
            format!("read failed: {e}"),
            open_gen,
        )
    })?);
    if bytes.is_empty() {
        return Err(OpenErr::before_engine_touched(
            OpenFailure::Empty,
            "the file is empty",
            open_gen,
        ));
    }
    let name = handle.name().to_string();
    let key = content_key(&bytes);
    bail_if_superseded(gens, open_gen)?;
    publish_embedded_preview_unless_edited(
        eng,
        &bytes,
        store,
        &key,
        gens,
        open_gen,
        embedded_slot,
        waker,
    );
    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
    bail_if_superseded(gens, open_gen)?;
    eng.clear_sources();
    let (size, rec) = open_bytes(eng, bytes.clone(), store, &key, raw_tools, platform)
        .map_err(|e| OpenErr::after_previous_released(e, open_gen))?;
    let source_exif = crate::exif::extract(&bytes).map(Arc::from);
    drop(bytes);
    let use_binned_stage = should_use_binned_stage(eng, &rec, size);
    Ok(Opened {
        rec,
        name,
        open_gen,
        use_binned_stage,
        key,
        source_exif,
    })
}

pub(crate) fn open_bytes(
    eng: &Engine,
    bytes: Arc<Vec<u8>>,
    store: &dyn EditStore,
    key: &SourceId,
    raw_tools: &[&str],
    platform: Option<&dyn media::Media>,
) -> Result<(prism_core::Size, EditRecord), String> {
    let src = MemorySource {
        id: key.clone(),
        bytes,
    };
    let saved = store.load(&src.id).map_err(|e| e.to_string())?.is_some();
    let (size, source, cfa, mut rec) = match eng.open(&src, store) {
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
        Err(e) if !media::is_heif(&src.bytes) => return Err(e.to_string()),
        Err(e) => {
            let max = eng.max_megapixels();
            let max_pixels = match max {
                0 => u64::MAX,
                m => m as u64 * 1_000_000,
            };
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
            let saved = store.load(&src.id).map_err(|e| e.to_string())?;
            let rec = match saved {
                Some(saved) => eng.admit(saved).map_err(|e| e.to_string())?,
                None => fresh,
            };
            (size, source, None, rec)
        }
    };
    if rec.source.id != source.id {
        refit_record_to_other_bytes(eng, &mut rec, source, cfa.as_ref(), raw_tools);
    }
    if !saved {
        add_default_raw_tools(eng, &mut rec, raw_tools);
    }
    Ok((size, rec))
}

fn refit_record_to_other_bytes(
    eng: &Engine,
    rec: &mut EditRecord,
    source: SourceRef,
    cfa: Option<&prism_core::io::Cfa>,
    raw_tools: &[&str],
) {
    rec.source = source;
    match cfa {
        Some(cfa) if rec.raw.is_none() => {
            if let Some(def) = eng.demosaic_tools(cfa).first().copied() {
                rec.raw = Some(RawBlock {
                    demosaic: rec.instance(def),
                    tools: vec![],
                });
                add_default_raw_tools(eng, rec, raw_tools);
            }
        }
        Some(_) => {}
        None => rec.raw = None,
    }
}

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

pub(crate) const DEFAULT_RAW_TOOLS: [&str; 1] = [VIGNETTE_CORRECTION];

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
