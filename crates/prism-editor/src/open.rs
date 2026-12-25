use super::*;
use crate::document::DrawnVersion;
use crate::geometry::ImageSize;
use crate::gpu_image::GpuImage;
use crate::library::SavedEditStore;
use crate::release::{EarlierReleases, Released};
use crate::session::SessionLife;
use crate::turns::{Turn, TurnTaken};
use prism_core::io::{ReadSeek, SourceIo};
use prism_core::tool::Caller;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum OpenStage {
    #[default]
    None,
    Embedded,
    Binned,
    Full,
}

fn frame_of(picture: &GpuImage) -> ImageSize {
    let (width, height) = picture.size();
    ImageSize::new(width, height)
}

struct Unsaved;

impl EditStore for Unsaved {
    fn load(&self, _: &SourceId) -> Result<Option<prism_core::edit::SavedRecord>, IoError> {
        Ok(None)
    }
    fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
        Ok(())
    }
}

pub(crate) struct Persistence {
    store: Arc<dyn SavedEditStore>,
    library_photo: Option<crate::library::PhotoId>,
}

impl Persistence {
    #[cfg(test)]
    pub(crate) fn unsaved() -> Self {
        Self {
            store: Arc::new(Unsaved),
            library_photo: None,
        }
    }

    pub(crate) fn in_the_library(
        library: &crate::library::Library,
        photo: crate::library::PhotoId,
    ) -> Self {
        Self {
            store: library.store_for(photo),
            library_photo: Some(photo),
        }
    }

    #[cfg(test)]
    pub(crate) fn kept_by(store: Arc<dyn SavedEditStore>) -> Self {
        Self {
            store,
            library_photo: None,
        }
    }
}

pub(crate) struct Opened {
    pub(crate) source: prism_core::Source,
    pub(crate) rec: EditRecord,
    pub(crate) name: String,
    pub(crate) session_id: crate::session::SessionId,
    pub(crate) use_binned_stage: bool,
    pub(crate) key: SourceId,
    pub(crate) source_exif: Option<Arc<[u8]>>,
    pub(crate) contexts_not_followed: Vec<crate::follow_context::ContextNotFollowed>,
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
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct EmbeddedSlot(Arc<Mutex<Option<EmbeddedOut>>>);

impl EmbeddedSlot {
    pub(crate) fn take(&self) -> Option<EmbeddedOut> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn sender(&self) -> EmbeddedSender {
        EmbeddedSender(Arc::downgrade(&self.0))
    }
}

#[derive(Clone)]
struct EmbeddedSender(std::sync::Weak<Mutex<Option<EmbeddedOut>>>);

impl EmbeddedSender {
    fn is_awaited(&self) -> bool {
        self.0.strong_count() > 0
    }

    fn send(&self, preview: EmbeddedOut) -> bool {
        let Some(slot) = self.0.upgrade() else {
            return false;
        };
        *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(preview);
        true
    }
}

const PIXELS_PER_MEGAPIXEL: u64 = 1_000_000;
const MAKE_WHOSE_EXIF_JPEGS_ARE_RAWS: &[u8] = b"Konica Minolta Photo Imaging, Inc.";
const LONGEST_LEADING_EXIF_SEGMENT: usize = (64 << 10) + 4;

#[derive(Default)]
pub(crate) struct OpenTurns {
    reading: Turn,
    decoding: Turn,
    previewing: Turn,
}

impl OpenTurns {
    pub(crate) fn hold_back_the_decodes(&self) -> TurnTaken<'_> {
        self.decoding
            .take_while(|| true)
            .expect("a turn that is always wanted is taken")
    }

    fn let_the_superseded_leave(&self) {
        self.reading.let_the_unwanted_leave();
        self.decoding.let_the_unwanted_leave();
        self.previewing.let_the_unwanted_leave();
    }
}

#[derive(Clone)]
pub(crate) struct OpenRun {
    life: SessionLife,
    turns: Arc<OpenTurns>,
    embedded: EmbeddedSender,
    wake: crate::jobs::AppWake,
}

impl OpenRun {
    pub(crate) fn new(
        life: SessionLife,
        turns: &Arc<OpenTurns>,
        slot: &EmbeddedSlot,
        wake: &crate::jobs::AppWake,
    ) -> Self {
        Self {
            life,
            turns: Arc::clone(turns),
            embedded: slot.sender(),
            wake: wake.clone(),
        }
    }

    fn superseded(&self) -> OpenErr {
        OpenErr::of(OpenFailure::Superseded, "superseded", self.life.id())
    }

    fn take<'t>(&self, turn: &'t Turn) -> Result<TurnTaken<'t>, OpenErr> {
        turn.take_while(|| !self.life.ended())
            .ok_or_else(|| self.superseded())
    }
}

pub(crate) struct ProxyUpgradeOut {
    pub(crate) session_id: crate::session::SessionId,
    pub(crate) edit_rev: DrawnVersion,
    pub(crate) crop_view: Option<CropView>,
    pub(crate) preview: PreviewOut,
}

#[derive(Debug)]
pub(crate) struct OpenErr {
    pub(crate) msg: String,
    pub(crate) kind: OpenFailure,
    pub(crate) session_id: crate::session::SessionId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenFailure {
    Unreadable,
    Empty,
    Superseded,
    Engine,
}

impl OpenErr {
    pub(crate) fn of(
        kind: OpenFailure,
        msg: impl Into<String>,
        session_id: crate::session::SessionId,
    ) -> Self {
        Self {
            msg: msg.into(),
            kind,
            session_id,
        }
    }

    pub(crate) fn in_the_engine(
        msg: impl Into<String>,
        session_id: crate::session::SessionId,
    ) -> Self {
        Self::of(OpenFailure::Engine, msg, session_id)
    }
}

impl State {
    fn early_picture_on_stage(&self) -> Option<&GpuImage> {
        let early = self.opening.as_ref()?.early_picture.as_ref();
        early.filter(|_| !self.has_preview)
    }

    pub(crate) fn picture_on_stage(&self) -> Option<&GpuImage> {
        match self.has_preview {
            true => Some(&self.preview),
            false => self.early_picture_on_stage(),
        }
    }

    pub(crate) fn early_picture_aspect(&self) -> Option<crate::geometry::Aspect> {
        let early = self.early_picture_on_stage()?;
        Some(crate::geometry::Aspect::of_frame(frame_of(early)))
    }

    pub(crate) fn poll_the_embedded_preview(&mut self) -> crate::needs::Needs {
        let slot = match &self.opening {
            Some(opening) => Some(&opening.embedded),
            None => self.session.shown.awaited_preview.as_ref(),
        };
        let out = slot.and_then(EmbeddedSlot::take);
        let (Some(out), Some(eng)) = (out, self.engine.get()) else {
            return crate::needs::Needs::NOTHING;
        };
        let early = GpuImage::upload(eng, out.w, out.h, &out.rgba);
        if early.mark().is_none() {
            return crate::needs::Needs::NOTHING;
        }
        match &mut self.opening {
            Some(opening) => opening.early_picture = Some(early),
            None => self.show_until_the_first_render(early),
        }
        crate::needs::Needs::REBUILD
    }

    fn show_until_the_first_render(&mut self, early: GpuImage) {
        self.session.shown.frame_px = frame_of(&early);
        self.session.shown.base_frame_px = frame_of(&early);
        self.set_preview(early);
        self.has_preview = true;
        self.set_open_stage(OpenStage::Embedded);
    }

    pub(crate) fn show_a_render(&mut self, picture: GpuImage, frame_px: ImageSize) {
        if !frame_px.is_empty() {
            self.session.shown.frame_px = frame_px;
            self.session.shown.base_frame_px = frame_px;
        }
        self.set_preview(picture);
        self.has_preview = true;
        self.session.shown.awaited_preview = None;
    }

    pub(crate) fn set_open_stage(&mut self, stage: OpenStage) {
        if self.session.shown.open_stage != stage {
            self.session.shown.open_stage = stage;
            if stage != OpenStage::None {
                crate::test_seam::note(crate::test_seam::Seen::OpenStage(stage));
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn open(&mut self, handle: FileHandle) {
        self.open_photo(handle, Persistence::unsaved());
    }

    pub(crate) fn raw_defaults(&self) -> RawDefaults {
        RawDefaults {
            vignette_correction: self.settings.raw_vignette_correction,
        }
    }

    pub(crate) fn open_photo(&mut self, handle: FileHandle, persistence: Persistence) {
        crate::diag::log(format!("open_photo start name={}", handle.name()));
        let Some(eng) = self.engine.cloned() else {
            return;
        };
        library_ui::save_now(self);
        self.lib.show(library_ui::Screen::Editor);
        let raw_defaults = self.raw_defaults();
        let raw_tools = raw_defaults.tools();
        self.stop_rendering_the_photo_being_replaced();
        self.trim_what_can_be_rebuilt_off_the_ui_thread();
        let earlier_releases = self.released.everything_given_so_far();
        self.photo_loader.begin_opening(self.clock);
        let opening = self.opening.insert(crate::session::Opening::new(
            &self.wake,
            persistence.library_photo,
        ));
        opening.raw_defaults = raw_defaults;
        self.open_turns.let_the_superseded_leave();
        self.released.let_the_unwanted_leave();
        let run = OpenRun::new(
            opening.life(),
            &self.open_turns,
            &opening.embedded,
            &self.wake,
        );
        let platform = self.lib.media.clone();
        let store = persistence.store;
        let session_id = opening.id();
        opening.opened.request(move || {
            let h = handle;
            guard(
                move || {
                    open_photo_with(
                        &eng,
                        &run,
                        store.as_ref(),
                        &raw_tools,
                        Some(platform.as_ref()),
                        earlier_releases,
                        h,
                    )
                },
                |panic| OpenErr::in_the_engine(panic, session_id),
            )
        });
    }

    fn stop_rendering_the_photo_being_replaced(&mut self) {
        self.preview_asks.supersede();
        self.tile_worker.cancel();
        self.clear_render_busy();
        self.end_original_hold();
        self.session.original.supersede();
    }

    pub(crate) fn open_result(&mut self, r: Result<Opened, OpenErr>) {
        let current = self.opening.as_ref().map(|o| o.id());
        match r {
            Ok(o) if Some(o.session_id) != current => {}
            Err(e) if Some(e.session_id) != current => {}
            Ok(o) => self.land_an_open(o),
            Err(e) => {
                crate::diag::log(format!("open_photo failed kind={:?} msg={}", e.kind, e.msg));
                let opening = self.opening.take().expect("a result of the open in flight");
                if self.gpu_lost() {
                    self.engine_lost();
                    return;
                }
                let ours = opening.library_photo().is_some();
                if self.session.doc.rec().is_some() {
                    self.render(Quality::Final);
                }
                self.toast_what_happened(format!("Could not open: {}", e.msg), ToastKind::Error);
                library_ui::open_failed(self, e.kind, ours);
            }
        }
    }

    pub(crate) fn land_an_open(&mut self, o: Opened) {
        let mut opening = match self.opening.take() {
            Some(opening) if opening.id() == o.session_id => opening,
            other => {
                self.opening = other;
                crate::session::Opening::new(&self.wake, None)
            }
        };
        let library_photo = opening.library_photo();
        library_ui::save_now(self);
        self.preview_asks.supersede();
        let early_picture = opening.early_picture.take();
        let awaited_preview = std::mem::take(&mut opening.embedded);
        let use_binned_stage = o.use_binned_stage;
        crate::diag::log(format!(
            "open_photo landed name={} binned={use_binned_stage}",
            o.name
        ));
        self.close_what_belongs_to_the_photo_being_left();
        let (session, not_followed) = crate::session::Session::of_an_open(opening, o);
        self.replace_session(session);
        self.report_contexts_not_followed(not_followed);
        self.stop_showing_the_preview();
        match early_picture {
            Some(early) => self.show_until_the_first_render(early),
            None => self.session.shown.awaited_preview = Some(awaited_preview),
        }
        self.session.shown.uses_binned_stage = use_binned_stage;
        self.render(Quality::Final);
        library_ui::opened(self, library_photo);
    }

    pub(crate) fn end_session(&mut self) {
        let had_photo = self.session.photo.source.is_some() || self.has_preview;
        self.preview_asks.supersede();
        self.close_what_belongs_to_the_photo_being_left();
        self.replace_session(crate::session::Session::none(&self.wake));
        self.opening = None;
        self.open_turns.let_the_superseded_leave();
        self.released.let_the_unwanted_leave();
        self.clear_render_busy();
        self.session.original.rendering_stopped();
        self.lib.editing = None;
        export_ui::close(self);
        self.stop_showing_the_preview();
        let left = std::mem::take(&mut self.preview);
        if had_photo {
            let engine = self.engine.cloned();
            self.released.release_later(Box::new(move || {
                crate::test_seam::reached(crate::test_seam::At::PhotoReleaseStarted);
                drop(left);
                if let Some(engine) = engine {
                    engine.trim_caches();
                }
            }));
        } else {
            self.released.drop_later(left);
        }
    }
}

const LARGEST_PREVIEW_SHOWN_AS_IT_IS: u32 = 2 * PREVIEW_LONG_EDGE as u32;

pub(crate) fn fit_embedded_rgba(w: u32, h: u32, rgba: Vec<u8>) -> (u32, u32, Vec<u8>) {
    let long = w.max(h);
    if long <= LARGEST_PREVIEW_SHOWN_AS_IT_IS || w == 0 || h == 0 {
        return (w, h, rgba);
    }
    let scale = PREVIEW_LONG_EDGE / long as f32;
    let nw = ((w as f32 * scale).round() as u32).max(1);
    let nh = ((h as f32 * scale).round() as u32).max(1);
    let Some(img) = image::RgbaImage::from_raw(w, h, rgba) else {
        return (w, h, Vec::new());
    };
    let resized = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
    (nw, nh, resized.into_raw())
}

pub(crate) fn open_photo_here(
    eng: &Engine,
    life: &SessionLife,
    handle: FileHandle,
) -> Result<Opened, OpenErr> {
    let run = OpenRun::new(
        life.clone(),
        &Arc::default(),
        &EmbeddedSlot::default(),
        &crate::jobs::AppWake::default(),
    );
    open_photo_with(
        eng,
        &run,
        &Unsaved,
        &DEFAULT_RAW_TOOLS,
        None,
        EarlierReleases::default(),
        handle,
    )
}

const EMBEDDED_PREVIEW_THREAD: &str = "embedded preview";

fn send_the_embedded_preview_beside_the_decode(file: BytesHandedToTheDecoder, run: OpenRun) {
    let spawned = crate::test_seam::spawn(EMBEDDED_PREVIEW_THREAD, move || {
        crate::test_seam::reached(crate::test_seam::At::EmbeddedPreviewStarted);
        send_the_embedded_preview(file, &run);
        crate::test_seam::reached(crate::test_seam::At::EmbeddedPreviewFinished);
    });
    if let Err(e) = spawned {
        crate::diag::log(format!("open_photo no preview thread: {e}"));
    }
}

fn send_the_embedded_preview(file: BytesHandedToTheDecoder, run: &OpenRun) {
    let awaited = || run.embedded.is_awaited();
    let Some(_one_at_a_time) = run.turns.previewing.take_while(awaited) else {
        return;
    };
    crate::test_seam::note(crate::test_seam::Seen::EmbeddedPreviewDecoded);
    let Ok(Some((size, rgba))) = Engine::embedded_preview_at_least(&file, PREVIEW_LONG_EDGE as u32)
    else {
        return;
    };
    if !awaited() {
        return;
    }
    let (w, h, rgba) = fit_embedded_rgba(size.w, size.h, rgba);
    if run.embedded.send(EmbeddedOut { w, h, rgba }) {
        run.wake.wake();
    }
}

pub(crate) enum SavedEdits {
    Nothing,
    Admitted(Box<EditRecord>),
    Refused(String),
}

impl SavedEdits {
    pub(crate) fn read(
        eng: &Engine,
        store: &dyn SavedEditStore,
        id: &SourceId,
    ) -> Result<Self, IoError> {
        let Some(saved) = store.load(id)? else {
            return Ok(Self::Nothing);
        };
        Ok(match saved.admit(eng) {
            Ok(rec) => Self::Admitted(Box::new(rec)),
            Err(why) => Self::Refused(why.to_string()),
        })
    }

    fn holds_a_tool(&self) -> bool {
        matches!(self, Self::Admitted(rec) if !rec.stack().is_empty())
    }
}

pub(crate) fn open_photo_with(
    eng: &Engine,
    run: &OpenRun,
    store: &dyn SavedEditStore,
    raw_tools: &[&str],
    platform: Option<&dyn media::Media>,
    earlier_releases: EarlierReleases,
    handle: FileHandle,
) -> Result<Opened, OpenErr> {
    let result = open_photo_with_inner(
        eng,
        run,
        store,
        raw_tools,
        platform,
        earlier_releases,
        handle,
    );
    if let Err(e) = &result {
        crate::diag::log(format!("open_photo error={}", e.msg));
    }
    result
}

fn open_photo_with_inner(
    eng: &Engine,
    run: &OpenRun,
    store: &dyn SavedEditStore,
    raw_tools: &[&str],
    platform: Option<&dyn media::Media>,
    earlier_releases: EarlierReleases,
    handle: FileHandle,
) -> Result<Opened, OpenErr> {
    let session_id = run.life.id();
    let name = handle.name().to_string();
    let reading = run.take(&run.turns.reading)?;
    let bytes: Arc<Vec<u8>> = Arc::new(handle.read_bytes().map_err(|e| {
        OpenErr::of(
            OpenFailure::Unreadable,
            format!("read failed: {e}"),
            session_id,
        )
    })?);
    drop(reading);
    crate::test_seam::note_a_file_in_memory(&bytes);
    crate::diag::log(format!(
        "open_photo read_bytes len={} name={name}",
        bytes.len()
    ));
    if bytes.is_empty() {
        return Err(OpenErr::of(
            OpenFailure::Empty,
            "the file is empty",
            session_id,
        ));
    }
    let key = content_key(&bytes);
    let source_exif = crate::exif::extract(&bytes).map(Arc::from);
    let shows_an_embedded_preview = media::raw_signature(&bytes);
    let read_saved_edits = || {
        SavedEdits::read(eng, store, &key)
            .map_err(|e| OpenErr::in_the_engine(e.to_string(), session_id))
    };
    let read_to_decide_on_the_preview = match shows_an_embedded_preview {
        true => Some(read_saved_edits()?),
        false => None,
    };
    if (read_to_decide_on_the_preview.as_ref()).is_some_and(|saved| !saved.holds_a_tool()) {
        send_the_embedded_preview_beside_the_decode(
            BytesHandedToTheDecoder::new(key.clone(), bytes.clone()),
            run.clone(),
        );
    }
    let released = earlier_releases
        .wait_while(|| !run.life.ended())
        .ok_or_else(|| run.superseded())?;
    let decoding = run.take(&run.turns.decoding)?;
    crate::test_seam::reached(crate::test_seam::At::FullOpenDecodeStarting);
    let saved = match read_to_decide_on_the_preview {
        Some(saved) => saved,
        None => read_saved_edits()?,
    };
    let (size, source, rec, contexts_not_followed) =
        open_bytes(eng, bytes, saved, &key, raw_tools, platform, released)
            .map_err(|e| OpenErr::in_the_engine(e, session_id))?;
    let kind = match &source.image().pixels {
        SourcePixels::Rgb8(pixels) => format!("rgb8(ch={})", pixels.channels),
        SourcePixels::Rgb(_) => "rgb32f".to_string(),
        SourcePixels::Mosaic(_) => "mosaic".to_string(),
    };
    crate::diag::log(format!(
        "open_photo decoded size={}x{} kind={kind}",
        size.w, size.h
    ));
    drop(decoding);
    let use_binned_stage = eng.has_a_quick_binned_stage(&rec);
    Ok(Opened {
        source,
        rec,
        name,
        session_id,
        use_binned_stage,
        key,
        source_exif,
        contexts_not_followed,
    })
}

struct BytesHandedToTheDecoder {
    id: SourceId,
    bytes: Mutex<Option<Arc<Vec<u8>>>>,
}

impl BytesHandedToTheDecoder {
    fn new(id: SourceId, bytes: Arc<Vec<u8>>) -> Self {
        Self {
            id,
            bytes: Mutex::new(Some(bytes)),
        }
    }
}

impl SourceIo for BytesHandedToTheDecoder {
    fn id(&self) -> SourceId {
        self.id.clone()
    }

    fn read(&self) -> Result<Box<dyn ReadSeek>, IoError> {
        Err(std::io::Error::other("the file's bytes were already handed over").into())
    }

    fn bytes(&self) -> Option<Arc<Vec<u8>>> {
        self.bytes.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

fn most_pixels_decoded(max_megapixels: u32) -> u64 {
    match max_megapixels {
        0 => u64::MAX,
        m => u64::from(m) * PIXELS_PER_MEGAPIXEL,
    }
}

pub(crate) fn within_the_decode_limit(
    (width, height): (u32, u32),
    max_megapixels: u32,
) -> Result<(), String> {
    if u64::from(width) * u64::from(height) <= most_pixels_decoded(max_megapixels) {
        return Ok(());
    }
    Err(IoError::TooLarge {
        width,
        height,
        max_megapixels,
    }
    .to_string())
}

pub(crate) fn size_in_the_header_of_a_picture_that_is_never_a_raw(
    bytes: &[u8],
) -> Option<Result<(u32, u32), String>> {
    use image::ImageFormat;
    let format = image::guess_format(bytes).ok()?;
    let never_a_raw = match format {
        ImageFormat::Png | ImageFormat::WebP | ImageFormat::OpenExr => true,
        ImageFormat::Jpeg => !bytes[..bytes.len().min(LONGEST_LEADING_EXIF_SEGMENT)]
            .windows(MAKE_WHOSE_EXIF_JPEGS_ARE_RAWS.len())
            .any(|w| w == MAKE_WHOSE_EXIF_JPEGS_ARE_RAWS),
        _ => false,
    };
    never_a_raw.then(|| {
        image::ImageReader::with_format(std::io::Cursor::new(bytes), format)
            .into_dimensions()
            .map_err(|e| IoError::Decode(e.to_string()).to_string())
    })
}

pub(crate) fn open_bytes(
    eng: &Engine,
    bytes: Arc<Vec<u8>>,
    saved: SavedEdits,
    key: &SourceId,
    raw_tools: &[&str],
    platform: Option<&dyn media::Media>,
    _nothing_released_earlier_is_still_held: Released,
) -> Result<
    (
        prism_core::Size,
        prism_core::Source,
        EditRecord,
        Vec<crate::follow_context::ContextNotFollowed>,
    ),
    String,
> {
    crate::test_seam::reached(crate::test_seam::At::FileDecodeStarting);
    let heif_bytes = media::is_heif(&bytes).then(|| bytes.clone());
    let src = BytesHandedToTheDecoder::new(key.clone(), bytes);
    let img = match prism_core::io::SourceImage::decode_with_limit(&src, eng.max_megapixels()) {
        Ok(img) => img,
        Err(e) => {
            let Some(bytes) = heif_bytes else {
                return Err(e.to_string());
            };
            let max = eng.max_megapixels();
            let max_pixels = most_pixels_decoded(max);
            if let Some(size) = media::heif_size(&bytes) {
                within_the_decode_limit(size, max)?;
            }
            let decoded = platform.map(|m| platform_source(m, &src.id, &bytes, max_pixels));
            let Some(img) = decoded.transpose()?.flatten() else {
                return Err(e.to_string());
            };
            img
        }
    };
    let saved = match saved {
        SavedEdits::Nothing => None,
        SavedEdits::Admitted(rec) => Some(*rec),
        SavedEdits::Refused(why) => return Err(why),
    };
    let size = img.size;
    let cfa = match &img.pixels {
        SourcePixels::Mosaic(m) => Some(m.cfa.clone()),
        SourcePixels::Rgb(_) | SourcePixels::Rgb8(_) => None,
    };
    let source = SourceRef {
        id: img.id.clone(),
        content_hash: img.content_hash,
    };
    let (handle, fresh) = eng.add_source(img).map_err(|e| e.to_string())?;
    let nothing_was_saved = saved.is_none();
    let mut rec = saved.unwrap_or(fresh);
    let contexts_not_followed = match rec.source().id != source.id {
        true => refit_record_to_other_bytes(eng, &mut rec, source, cfa.as_ref(), raw_tools),
        false => Vec::new(),
    };
    if nothing_was_saved {
        rec.edit(eng.registry(), |rec| {
            add_default_raw_tools(eng, rec, raw_tools)
        });
    }
    Ok((size, handle, rec, contexts_not_followed))
}

fn refit_record_to_other_bytes(
    eng: &Engine,
    rec: &mut EditRecord,
    source: SourceRef,
    cfa: Option<&prism_core::io::Cfa>,
    raw_tools: &[&str],
) -> Vec<crate::follow_context::ContextNotFollowed> {
    rec.edit(eng.registry(), |rec| {
        rec.set_source(source);
        match cfa {
            Some(cfa) if rec.raw().is_none() => {
                if let Some(def) = eng.demosaic_tools(cfa).first().copied() {
                    let demosaic = rec.instance(def);
                    rec.set_raw(Some(RawBlock {
                        demosaic,
                        tools: vec![],
                    }));
                    add_default_raw_tools(eng, rec, raw_tools);
                }
            }
            Some(_) => {}
            None => rec.set_raw(None),
        }
        crate::follow_context::follow_a_changed_context(
            eng,
            Caller::Plan,
            rec,
            &crate::follow_context::ContextsSeen::Unknown,
        )
    })
}

fn compact_opaque_rgba(mut rgba: Vec<u8>) -> (Vec<u8>, u8) {
    if rgba.as_chunks::<4>().0.iter().all(|p| p[3] == u8::MAX) {
        let mut dst = 0;
        for src in (0..rgba.len()).step_by(4) {
            rgba[dst] = rgba[src];
            rgba[dst + 1] = rgba[src + 1];
            rgba[dst + 2] = rgba[src + 2];
            dst += 3;
        }
        rgba.truncate(dst);
        rgba.shrink_to_fit();
        return (rgba, 3);
    }
    (rgba, 4)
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
    let lut: [f32; 256] = std::array::from_fn(|v| space.transfer.decode(v as f64 / 255.0) as f32);
    let (pixels, channels) = compact_opaque_rgba(t.rgba);
    Ok(Some(prism_core::io::SourceImage::new(
        id.clone(),
        prism_core::util::hash_bytes(bytes),
        prism_core::Size::new(t.width, t.height),
        space.primaries,
        SourcePixels::Rgb8(prism_core::io::Rgb8Pixels::new(pixels, channels, lut)),
    )))
}

pub(crate) const DEFAULT_RAW_TOOLS: [&str; 2] = [RAW_NOISE_REDUCTION, VIGNETTE_CORRECTION];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RawDefaults {
    pub(crate) vignette_correction: bool,
}

impl RawDefaults {
    pub(crate) fn tools(self) -> Vec<&'static str> {
        DEFAULT_RAW_TOOLS
            .into_iter()
            .filter(|&t| t != VIGNETTE_CORRECTION || self.vignette_correction)
            .collect()
    }
}

pub(crate) fn add_default_raw_tools(eng: &Engine, rec: &mut RecordEdit<'_>, tools: &[&str]) {
    for &tool in tools {
        let Some(def) = eng.registry().tool(&ToolId::new(tool)) else {
            continue;
        };
        let missing = rec
            .raw()
            .is_some_and(|r| r.tools.iter().all(|t| t.tool() != &def.id));
        if missing {
            let inst = rec.instance(def);
            rec.raw_mut()
                .expect("checked above: the record has a raw block")
                .tools
                .push(inst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_preview_above_twice_the_preview_size_is_resized() {
        let fitted = |width: u32| {
            let (w, h, rgba) = fit_embedded_rgba(width, 1, vec![7; width as usize * 4]);
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            w
        };
        assert_eq!(
            fitted(LARGEST_PREVIEW_SHOWN_AS_IT_IS),
            LARGEST_PREVIEW_SHOWN_AS_IT_IS
        );
        assert_eq!(
            fitted(LARGEST_PREVIEW_SHOWN_AS_IT_IS + 1),
            PREVIEW_LONG_EDGE as u32
        );
    }

    #[test]
    fn the_bytes_handed_to_the_decoder_are_not_kept_behind_it() {
        let bytes = Arc::new(vec![1, 2, 3]);
        let source = BytesHandedToTheDecoder::new(SourceId("a".into()), bytes.clone());
        let handed = source.bytes().expect("the first reader gets them");
        assert_eq!(Arc::strong_count(&bytes), 2);
        drop(handed);
        assert_eq!(Arc::strong_count(&bytes), 1);
        assert!(source.bytes().is_none() && source.read().is_err());
    }

    #[test]
    fn compact_opaque_rgba_compacts_opaque_pixels_to_three_channels() {
        let rgba = vec![1, 2, 3, 255, 4, 5, 6, 255];
        assert_eq!(compact_opaque_rgba(rgba), (vec![1, 2, 3, 4, 5, 6], 3));
    }

    #[test]
    fn compact_opaque_rgba_keeps_translucent_pixels_at_four_channels() {
        let rgba = vec![1, 2, 3, 255, 4, 5, 6, 128];
        let expected = rgba.clone();
        assert_eq!(compact_opaque_rgba(rgba), (expected, 4));
    }

    struct CountingStore {
        saved: serde_json::Value,
        loads: std::sync::atomic::AtomicUsize,
    }

    impl CountingStore {
        fn holding(saved: serde_json::Value) -> Self {
            Self {
                saved,
                loads: Default::default(),
            }
        }

        fn loads(&self) -> usize {
            self.loads.load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    impl EditStore for CountingStore {
        fn load(&self, _: &SourceId) -> Result<Option<prism_core::edit::SavedRecord>, IoError> {
            self.loads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(Some(prism_core::edit::SavedRecord::from_value(
                self.saved.clone(),
            )))
        }
        fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
            Ok(())
        }
    }

    struct UnreadableStore {
        loads: std::sync::atomic::AtomicUsize,
    }

    impl EditStore for UnreadableStore {
        fn load(&self, _: &SourceId) -> Result<Option<prism_core::edit::SavedRecord>, IoError> {
            self.loads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(IoError::Io(std::io::Error::other("the disk is gone")))
        }
        fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
            Ok(())
        }
    }

    fn open_from(
        eng: &Engine,
        store: &dyn SavedEditStore,
        file: Vec<u8>,
    ) -> Result<Opened, OpenErr> {
        let run = OpenRun::new(
            SessionLife::begin(),
            &Arc::default(),
            &EmbeddedSlot::default(),
            &crate::jobs::AppWake::default(),
        );
        let handle = FileHandle::from_bytes("saved", file);
        open_photo_with(
            eng,
            &run,
            store,
            &[],
            None,
            EarlierReleases::default(),
            handle,
        )
    }

    fn a_raw_and_a_png() -> [(&'static str, Vec<u8>); 2] {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("a PNG");
        [
            ("a raw", media::test_files::dng(1)),
            ("a PNG", png.into_inner()),
        ]
    }

    fn engine_counting_migration_attempts(attempts: Arc<std::sync::atomic::AtomicUsize>) -> Engine {
        let mut grade = crate::app_tests::test_tool("grade", vec![]);
        grade.version = 2;
        grade.callbacks.set_migrate(prism_core::tool::Migrations {
            steps_from: [1].into(),
            run: Arc::new(move |_, _| {
                attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Err(prism_core::tool::HookError {
                    reason: "out of memory".into(),
                    fault: prism_core::tool::HookFault::OutOfMemory,
                })
            }),
        });
        let mut registry = prism_core::Registry::new(prism_core::DeviceLimits::DESKTOP);
        registry
            .install(&prism_tools::Builtins)
            .expect("the built-ins register");
        registry.add_tool(grade).expect("the test tool registers");
        crate::render::make_engine_with(prism_core::testing::gpu(), registry)
            .expect("an engine")
            .engine
    }

    #[test]
    fn a_photo_opens_with_one_read_and_one_admission_of_its_saved_edits() {
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let eng = engine_counting_migration_attempts(attempts.clone());
        let grade = eng.registry().tool(&ToolId::new("grade")).expect("added");
        for (what, file) in a_raw_and_a_png() {
            let mut record = EditRecord::new(SourceRef {
                id: content_key(&file),
                content_hash: prism_core::util::hash_bytes(&file),
            });
            let at_the_old_version = record.instance(grade).as_saved_at_version(1, |_| ());
            record.edit_as_an_older_app_saved_it(|record| {
                record.set_stack(vec![prism_core::edit::StackEntry::Tool(at_the_old_version)])
            });
            let store = CountingStore::holding(serde_json::to_value(&record).unwrap());
            attempts.store(0, std::sync::atomic::Ordering::Relaxed);
            let opened = open_from(&eng, &store, file).map_err(|e| e.msg);
            assert_eq!(opened.expect("it opens").rec.stack().len(), 1, "{what}");
            assert_eq!(store.loads(), 1, "{what}: one read");
            assert_eq!(
                attempts.load(std::sync::atomic::Ordering::Relaxed),
                1,
                "{what}: each admission retries a migration that ran out of memory, so one ran"
            );
        }
    }

    #[test]
    fn a_record_the_app_cannot_read_is_read_once_and_reported_as_admit_reports_it() {
        let eng = crate::render::make_engine(prism_core::testing::gpu())
            .expect("an engine")
            .engine;
        let broken = serde_json::json!({ "format_version": u32::MAX });
        let why = eng
            .admit(prism_core::edit::SavedRecord::from_value(broken.clone()))
            .expect_err("a record from a newer app is refused")
            .to_string();
        for (what, file) in a_raw_and_a_png() {
            let store = CountingStore::holding(broken.clone());
            let opened = open_from(&eng, &store, file).map_err(|e| e.msg);
            assert_eq!(opened.map(|_| ()).expect_err("it does not open"), why);
            assert_eq!(store.loads(), 1, "{what}: one read");
        }
    }

    #[test]
    fn saved_edits_that_cannot_be_read_are_asked_for_once_and_the_photo_does_not_open() {
        let eng = crate::render::make_engine(prism_core::testing::gpu())
            .expect("an engine")
            .engine;
        for (what, file) in a_raw_and_a_png() {
            let store = UnreadableStore {
                loads: Default::default(),
            };
            let opened = open_from(&eng, &store, file).map_err(|e| e.msg);
            let why = opened.map(|_| ()).expect_err("it does not open");
            assert!(why.contains("the disk is gone"), "{what}: {why}");
            let loads = store.loads.load(std::sync::atomic::Ordering::Relaxed);
            assert_eq!(loads, 1, "{what}: one read");
        }
    }

    #[test]
    fn only_a_raw_large_enough_to_bin_shows_a_binned_preview_first() {
        use prism_core::{Size, testing};
        let eng = crate::render::make_engine(testing::gpu())
            .expect("an engine")
            .engine;
        let bayer = prism_core::io::Cfa::bayer("RGGB");
        let (large, small) = (Size::new(3600, 40), Size::new(1800, 40));
        let raw = |name, size| testing::mosaic_source(name, size, bayer.clone(), |_, _| 0.2);
        let photos = [
            (raw("a large raw", large), true),
            (raw("a small raw", small), false),
            (testing::flat_source("a picture", large, [0.2; 3]), false),
        ];
        for (photo, binned) in photos {
            let name = photo.id.0.clone();
            let (_source, rec) = eng.add_source(photo).expect("it is added");
            assert_eq!(eng.has_a_quick_binned_stage(&rec), binned, "{name}");
        }
    }
}
