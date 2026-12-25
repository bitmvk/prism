use crate::export::{ExportChoice, ExportLocation};
use crate::jobs::Job;
use crate::library::{
    DevelopedWith, PRERENDERED_THUMB_LONG_EDGE_PX, Photo, PhotoId, SavedEditStore, ThumbWriter,
};
use crate::media::Media;
use crate::media::Thumb;
use crate::open::{
    OpenTurns, size_in_the_header_of_a_picture_that_is_never_a_raw, within_the_decode_limit,
};
use crate::release::EarlierReleases;
use crate::{PREVIEW_LONG_EDGE, SavedEdits, content_key, export, guard, open_bytes};
use prism_core::DynamicRange;
use prism_core::Engine;
use prism_core::Registry;
use prism_core::RenderScale;
use prism_core::edit::{Blobs, EditRecord, Instance, RecordEdit, SourceId, SourceRef, StackEntry};
use prism_core::engine::RenderRequest;
use prism_core::params::BlobBinding;
use prism_core::render::{Render, Rgb8};
use prism_core::tool::Caller;
use rune::FileHandle;
use std::sync::Arc;

pub(crate) mod line;

use line::{Stage, Turn};

#[derive(Clone)]
pub(crate) struct Ctx {
    pub(crate) eng: Arc<Engine>,
    pub(crate) developed_with: DevelopedWith,
    pub(crate) earlier_releases: EarlierReleases,
    pub(crate) platform: Option<Arc<dyn crate::media::Media>>,
}

#[derive(Clone)]
pub(crate) struct Copied {
    stack: Vec<StackEntry>,
    blobs: Blobs,
    pub(crate) left_out: LeftOut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LeftOut {
    pub(crate) masks: usize,
    pub(crate) tools: usize,
}

impl LeftOut {
    pub(crate) fn message(self) -> Option<String> {
        self.needing_their_photo()
            .map(|what| format!("{what} and weren't pasted"))
    }

    pub(crate) fn needing_their_photo(self) -> Option<String> {
        let n = |k: usize, what: &str| format!("{k} {what}{}", if k == 1 { "" } else { "s" });
        let what = match (self.masks, self.tools) {
            (0, 0) => return None,
            (m, 0) => n(m, "mask"),
            (0, t) => n(t, "tool"),
            (m, t) => format!("{} and {}", n(m, "mask"), n(t, "tool")),
        };
        let verb = if self.masks + self.tools == 1 {
            "needs its"
        } else {
            "need their"
        };
        Some(format!("{what} {verb} own photo"))
    }
}

impl Copied {
    pub(crate) fn of(registry: &Registry, rec: &EditRecord) -> Option<Self> {
        let mut left_out = LeftOut::default();
        let mut kept = rec.clone();
        kept.edit(registry, |kept| {
            keep_only_photo_independent_entries(registry, kept, &mut left_out)
        });
        if kept.stack().is_empty() {
            return None;
        }
        Some(Self {
            blobs: kept.blobs_used_by(kept.stack()),
            stack: kept.stack().to_vec(),
            left_out,
        })
    }

    pub(crate) fn paste_into(&self, registry: &Registry, rec: &mut EditRecord) {
        rec.edit(registry, |rec| rec.paste_stack(&self.stack, &self.blobs));
    }
}

pub(crate) fn keep_only_photo_independent_entries(
    registry: &Registry,
    rec: &mut RecordEdit<'_>,
    left_out: &mut LeftOut,
) {
    let holds_pixel_derived_blob = |i: &Instance| holds_pixel_derived_blob(registry, i);
    rec.retain(|e| match e {
        StackEntry::Tool(i) => {
            let left = holds_pixel_derived_blob(i);
            left_out.tools += usize::from(left);
            !left
        }
        StackEntry::Masked(m) => {
            let mut parts = m
                .mask
                .layers
                .iter()
                .map(|l| &l.source)
                .chain(&m.mask.modifiers);
            let left = parts.any(holds_pixel_derived_blob);
            left_out.masks += usize::from(left);
            !left
        }
    });
}

fn holds_pixel_derived_blob(registry: &Registry, i: &Instance) -> bool {
    let mut holds = false;
    i.for_each_blob(registry, &mut |_, binding| {
        holds |= binding != BlobBinding::Lut3d
    });
    holds
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DecodedBy {
    ThePaste,
    TheRefresh,
}

pub(crate) enum Done {
    Exported {
        warning: bool,
        jpeg_for_want_of_heic: bool,
    },
    Pasted {
        id: PhotoId,
        key: SourceId,
        rec: Box<EditRecord>,
        decoded: Option<prism_core::Source>,
    },
    PastedThumbRefreshed {
        id: PhotoId,
        writer: ThumbWriter,
        developed_with: DevelopedWith,
        thumb: Result<Thumb, String>,
        decoded_by: DecodedBy,
    },
    TheEngineWasLost,
}

fn unless_its_engine_is_lost(eng: Arc<Engine>, job: Job<Done>) -> Job<Done> {
    Box::new(move || match job() {
        Err(_) if eng.is_gpu_lost() => Ok(Done::TheEngineWasLost),
        r => r,
    })
}

struct Open {
    source: prism_core::Source,
    key: SourceId,
    rec: EditRecord,
    source_exif: Option<Vec<u8>>,
}

struct FileRead {
    bytes: Arc<Vec<u8>>,
    key: SourceId,
    saved: SavedEdits,
}

fn read(ctx: &Ctx, handle: FileHandle, store: &dyn SavedEditStore) -> Result<FileRead, String> {
    let bytes = Arc::new(
        handle
            .read_bytes()
            .map_err(|e| format!("read failed: {e}"))?,
    );
    if bytes.is_empty() {
        return Err("the file is empty".into());
    }
    let key = content_key(&bytes);
    let saved = SavedEdits::read(&ctx.eng, store, &key).map_err(|e| e.to_string())?;
    Ok(FileRead { bytes, key, saved })
}

fn decode(ctx: &Ctx, file: FileRead) -> Result<Open, String> {
    let FileRead { bytes, key, saved } = file;
    let source_exif = crate::exif::extract(&bytes);
    let released = ctx.earlier_releases.wait();
    let (_, source, rec, _contexts_not_followed_show_in_the_editor_not_in_a_batch) = open_bytes(
        &ctx.eng,
        bytes,
        saved,
        &key,
        &ctx.developed_with.raw_defaults.tools(),
        ctx.platform.as_deref(),
        released,
    )?;
    Ok(Open {
        source,
        key,
        rec,
        source_exif,
    })
}

fn open(ctx: &Ctx, handle: FileHandle, store: &dyn SavedEditStore) -> Result<Open, String> {
    read(ctx, handle, store).and_then(|file| decode(ctx, file))
}

enum PasteOnto {
    ARecordKnownWithoutDecoding { key: SourceId, rec: Box<EditRecord> },
    AFileThatHasToBeDecoded(FileRead),
}

fn paste_onto(eng: &Engine, file: FileRead) -> Result<PasteOnto, String> {
    let FileRead { bytes, key, saved } = file;
    let rec = match saved {
        SavedEdits::Admitted(rec) if rec.source().id == key => rec,
        SavedEdits::Refused(why) => return Err(why),
        SavedEdits::Nothing => match size_in_the_header_of_a_picture_that_is_never_a_raw(&bytes) {
            Some(size) => {
                within_the_decode_limit(size?, eng.max_megapixels())?;
                Box::new(EditRecord::new(SourceRef {
                    id: key.clone(),
                    content_hash: prism_core::util::hash_bytes(&bytes),
                }))
            }
            None => {
                return Ok(PasteOnto::AFileThatHasToBeDecoded(FileRead {
                    bytes,
                    key,
                    saved: SavedEdits::Nothing,
                }));
            }
        },
        saved_for_other_bytes @ SavedEdits::Admitted(_) => {
            return Ok(PasteOnto::AFileThatHasToBeDecoded(FileRead {
                bytes,
                key,
                saved: saved_for_other_bytes,
            }));
        }
    };
    Ok(PasteOnto::ARecordKnownWithoutDecoding { key, rec })
}

pub(crate) fn may_need_a_decode_to_be_pasted_onto(photo: &Photo) -> bool {
    let extension = std::path::Path::new(&photo.name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    let named_like_a_picture =
        extension.is_some_and(|e| EXTENSIONS_OF_PICTURES_THAT_ARE_NEVER_RAWS.contains(&e.as_str()));
    !photo.edited && !named_like_a_picture
}

const EXTENSIONS_OF_PICTURES_THAT_ARE_NEVER_RAWS: &[&str] = &["png", "jpg", "jpeg", "webp", "exr"];

pub(crate) struct ChoicePerRange {
    pub(crate) sdr: ExportChoice,
    pub(crate) hdr: ExportChoice,
    pub(crate) sdr_is_jpeg_for_want_of_heic: bool,
}

impl ChoicePerRange {
    fn of(&self, range: DynamicRange) -> &ExportChoice {
        match range {
            DynamicRange::Sdr => &self.sdr,
            DynamicRange::Hdr => &self.hdr,
        }
    }
}

pub(crate) fn export_job(
    ctx: Ctx,
    handle: FileHandle,
    store: Arc<dyn SavedEditStore>,
    choices: ChoicePerRange,
    media: Arc<dyn Media>,
    location: ExportLocation,
    turn: Turn,
) -> Job<Done> {
    unless_its_engine_is_lost(
        ctx.eng.clone(),
        Box::new(move || {
            let exported = guard(
                || {
                    let store = store.as_ref();
                    export_in_turn(
                        &ctx,
                        handle,
                        store,
                        &choices,
                        media.as_ref(),
                        &location,
                        &turn,
                    )
                },
                |p| format!("it crashed ({p})"),
            );
            turn.reach(Stage::Writing)?;
            exported
        }),
    )
}

fn export_in_turn(
    ctx: &Ctx,
    handle: FileHandle,
    store: &dyn SavedEditStore,
    choices: &ChoicePerRange,
    media: &dyn Media,
    location: &ExportLocation,
    turn: &Turn,
) -> Result<Done, String> {
    let stem = export::stem(handle.name()).to_string();
    let (range, choice, rendered) = {
        let photo_and_its_decoded_source = open(ctx, handle, store)?;
        let Open {
            rec, source_exif, ..
        } = &photo_and_its_decoded_source;
        turn.reach(Stage::Rendering)?;
        let range = rec.dynamic_range();
        let choice = choices.of(range);
        let rendered = export::render_photo(&ctx.eng, rec, source_exif.as_deref(), choice)?;
        (range, choice, rendered)
    };
    turn.reach(Stage::Encoding)?;
    let file = export::encode_file(rendered, media)?;
    turn.reach(Stage::Writing)?;
    let name = export::file_name(&stem, choice.format.extension());
    media.write_export(location, &name, choice.encoder().mime(), &file.bytes)?;
    Ok(Done::Exported {
        warning: file.warning.is_some(),
        jpeg_for_want_of_heic: choices.sdr_is_jpeg_for_want_of_heic && range == DynamicRange::Sdr,
    })
}

pub(crate) fn paste_job(
    ctx: Ctx,
    id: PhotoId,
    handle: FileHandle,
    store: Arc<dyn SavedEditStore>,
    copied: Arc<Copied>,
) -> Job<Done> {
    unless_its_engine_is_lost(
        ctx.eng.clone(),
        Box::new(move || {
            crate::test_seam::reached(crate::test_seam::At::PasteJobStarted);
            guard(
                || paste(&ctx, id, handle, store.as_ref(), &copied),
                |p| format!("it crashed ({p})"),
            )
        }),
    )
}

fn paste(
    ctx: &Ctx,
    id: PhotoId,
    handle: FileHandle,
    store: &dyn SavedEditStore,
    copied: &Copied,
) -> Result<Done, String> {
    let (key, mut rec, decoded) = match paste_onto(&ctx.eng, read(ctx, handle, store)?)? {
        PasteOnto::ARecordKnownWithoutDecoding { key, rec } => (key, *rec, None),
        PasteOnto::AFileThatHasToBeDecoded(file) => {
            let o = decode(ctx, file)?;
            (o.key, o.rec, Some(o.source))
        }
    };
    copied.paste_into(ctx.eng.registry(), &mut rec);
    let errors: Vec<String> = ctx
        .eng
        .validate(&rec)
        .into_iter()
        .filter_map(|i| match i {
            prism_core::Issue::Error { problem, .. } => Some(problem.to_string()),
            prism_core::Issue::Advisory { .. } => None,
        })
        .collect();
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(Done::Pasted {
        id,
        key,
        rec: Box::new(rec),
        decoded,
    })
}

pub(crate) fn refresh_pasted_thumb_job(
    ctx: Ctx,
    id: PhotoId,
    handle: FileHandle,
    store: Arc<dyn SavedEditStore>,
    writer: ThumbWriter,
    opens_wait_for_it: Option<Arc<OpenTurns>>,
) -> Job<Done> {
    Box::new(move || {
        let _no_open_decodes_beside_it = opens_wait_for_it
            .as_deref()
            .map(OpenTurns::hold_back_the_decodes);
        let thumb = guard(
            || {
                let o = open(&ctx, handle, store.as_ref())?;
                pasted_thumb(&ctx.eng, &o.rec)
            },
            |p| format!("it crashed ({p})"),
        );
        Ok(Done::PastedThumbRefreshed {
            id,
            writer,
            developed_with: ctx.developed_with,
            thumb,
            decoded_by: DecodedBy::TheRefresh,
        })
    })
}

pub(crate) fn thumb_of_the_pasted_decode_job(
    eng: Arc<Engine>,
    id: PhotoId,
    decoded: prism_core::Source,
    rec: Arc<EditRecord>,
    writer: ThumbWriter,
    developed_with: DevelopedWith,
) -> Job<Done> {
    Box::new(move || {
        let thumb = guard(|| pasted_thumb(&eng, &rec), |p| format!("it crashed ({p})"));
        drop(decoded);
        Ok(Done::PastedThumbRefreshed {
            id,
            writer,
            developed_with,
            thumb,
            decoded_by: DecodedBy::ThePaste,
        })
    })
}

fn pasted_thumb(eng: &Engine, rec: &EditRecord) -> Result<Thumb, String> {
    crate::test_seam::reached(crate::test_seam::At::PastedThumbRefreshStarted);
    render_prerendered_thumb(eng, rec)
}

pub(crate) fn render_prerendered_thumb(eng: &Engine, rec: &EditRecord) -> Result<Thumb, String> {
    render_small(eng, rec, PRERENDERED_THUMB_LONG_EDGE_PX)
}

pub(crate) fn develop_thumb(
    ctx: &Ctx,
    handle: FileHandle,
    store: &dyn SavedEditStore,
    long_edge: u32,
    free: impl FnOnce() -> bool,
) -> Result<Option<Thumb>, String> {
    if !free() {
        return Ok(None);
    }
    let r = guard(
        || open(ctx, handle, store).and_then(|o| render_small(&ctx.eng, &o.rec, long_edge)),
        |p| format!("it crashed ({p})"),
    );
    r.map(Some)
}

pub(crate) fn render_small(
    eng: &Engine,
    rec: &EditRecord,
    long_edge: u32,
) -> Result<Thumb, String> {
    let frame = eng
        .render_size(Caller::Plan, rec, RenderRequest::full(RenderScale::SOURCE))
        .map_err(|e| e.to_string())?;
    let fit_proxy_scale = RenderScale::fitting(PREVIEW_LONG_EDGE, frame);
    let scale = RenderScale::fitting(long_edge as f32, frame);
    let req = RenderRequest::full(scale)
        .develop_at(fit_proxy_scale)
        .binned();
    let ((size, rgb), _) = eng
        .render(rec, &Render::final_render(req), Rgb8)
        .map_err(|e| e.to_string())?;
    let rgba = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 255])
        .collect();
    Ok(Thumb {
        width: size.w,
        height: size.h,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core::edit::{InstanceId, Mask, MaskLayer, MaskStack, SourceRef};
    use prism_core::params::{ParamKind, ParamSpec, ParamValue};

    fn instance(id: u64, tool: &str) -> Instance {
        Instance::for_test(InstanceId::for_test(id), prism_core::ToolId(tool.into()))
    }

    fn registry() -> Registry {
        let spec = |key: &str, kind| ParamSpec {
            key: key.into(),
            label: key.into(),
            kind,
            hidden: false,
            gesture: true,
        };
        let mut registry = Registry::new(prism_core::DeviceLimits::DESKTOP);
        for def in [
            crate::app_tests::test_tool("bitmap", vec![spec("bitmap", ParamKind::Blob)]),
            crate::app_tests::test_tool("lut", vec![spec("lut", ParamKind::Lut3d)]),
            crate::app_tests::test_tool("heal", vec![spec("stamp", ParamKind::Blob)]),
        ] {
            registry.add_tool(def).unwrap();
        }
        registry
    }

    #[test]
    fn pasting_edits_made_with_tool_v1_brings_them_in_at_the_installed_v2() {
        let mut v2 = crate::app_tests::test_tool("grade", vec![]);
        v2.version = 2;
        v2.callbacks.set_migrate(prism_core::tool::Migrations {
            steps_from: [1].into(),
            run: std::sync::Arc::new(|_, p| Ok(p)),
        });
        let mut registry = Registry::new(prism_core::DeviceLimits::DESKTOP);
        registry.add_tool(v2).unwrap();
        let mut from = record();
        let at_v1 = allocated(&mut from, "grade");
        assert_eq!(at_v1.tool_version(), 1);
        from.edit_as_an_older_app_saved_it(|from| from.set_stack(vec![StackEntry::Tool(at_v1)]));
        let copied = Copied::of(&registry, &from).unwrap();
        let mut to = record();
        copied.paste_into(&registry, &mut to);
        let [StackEntry::Tool(pasted)] = to.stack() else {
            panic!("one pasted tool, got {:?}", to.stack());
        };
        assert_eq!(pasted.tool_version(), 2);
    }

    fn paste_ctx() -> Ctx {
        Ctx {
            eng: Arc::new(crate::app_tests::engine_with(vec![])),
            developed_with: DevelopedWith::default(),
            earlier_releases: EarlierReleases::default(),
            platform: None,
        }
    }

    fn picture(format: image::ImageFormat, width: u32, height: u32) -> Vec<u8> {
        let pixels = image::RgbImage::from_pixel(width, height, image::Rgb([40, 90, 140]));
        let mut file = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut file, format).expect("encodes");
        file.into_inner()
    }

    fn file_of(bytes: Vec<u8>, saved: SavedEdits) -> FileRead {
        FileRead {
            key: content_key(&bytes),
            bytes: Arc::new(bytes),
            saved,
        }
    }

    fn known_without_decoding(ctx: &Ctx, file: FileRead) -> Option<EditRecord> {
        match paste_onto(&ctx.eng, file).expect("can be pasted onto") {
            PasteOnto::ARecordKnownWithoutDecoding { rec, .. } => Some(*rec),
            PasteOnto::AFileThatHasToBeDecoded(_) => None,
        }
    }

    fn as_saved(rec: &EditRecord) -> serde_json::Value {
        serde_json::to_value(rec).expect("a record saves")
    }

    #[test]
    fn the_record_made_from_a_pictures_header_is_the_one_its_decode_gives() {
        let ctx = paste_ctx();
        for format in [image::ImageFormat::Png, image::ImageFormat::Jpeg] {
            let bytes = picture(format, 40, 30);
            let from_the_header =
                known_without_decoding(&ctx, file_of(bytes.clone(), SavedEdits::Nothing))
                    .expect("a picture needs no decode");
            let decoded = decode(&ctx, file_of(bytes, SavedEdits::Nothing)).expect("decodes");
            assert_eq!(
                as_saved(&from_the_header),
                as_saved(&decoded.rec),
                "{format:?}"
            );
        }
    }

    #[test]
    fn only_a_record_saved_for_the_same_bytes_spares_a_decode() {
        let ctx = paste_ctx();
        let raw = crate::app_tests::synthetic_dng(64, 48);
        let saved_for = |bytes: &[u8]| {
            SavedEdits::Admitted(Box::new(EditRecord::new(SourceRef {
                id: content_key(bytes),
                content_hash: 0,
            })))
        };
        let unsaved = file_of(raw.clone(), SavedEdits::Nothing);
        assert!(known_without_decoding(&ctx, unsaved).is_none());
        let saved = file_of(raw.clone(), saved_for(&raw));
        assert!(known_without_decoding(&ctx, saved).is_some());
        let changed = file_of(raw, saved_for(b"what the file held before"));
        assert!(known_without_decoding(&ctx, changed).is_none());
    }

    #[test]
    fn a_picture_whose_header_is_broken_or_too_large_is_refused() {
        let ctx = paste_ctx();
        ctx.eng.set_max_megapixels(1);
        let refusal = |bytes: Vec<u8>| {
            paste_onto(&ctx.eng, file_of(bytes, SavedEdits::Nothing))
                .err()
                .expect("refused")
        };
        let mut broken = picture(image::ImageFormat::Png, 40, 30);
        broken.truncate(12);
        assert!(refusal(broken).starts_with("decode: "));
        let large = picture(image::ImageFormat::Png, 1001, 1000);
        assert_eq!(
            refusal(large.clone()),
            decode(&ctx, file_of(large, SavedEdits::Nothing))
                .err()
                .expect("a decode refuses it too")
        );
    }

    fn record() -> EditRecord {
        EditRecord::new(SourceRef {
            id: SourceId("photo-a".into()),
            content_hash: 1,
        })
    }

    fn allocated(rec: &mut EditRecord, tool: &str) -> Instance {
        Instance::for_test(rec.alloc_id(), prism_core::ToolId(tool.into()))
    }

    #[test]
    fn pasted_edits_replace_the_stack_and_take_fresh_ids_from_the_target() {
        let mut from = record();
        let exposure = allocated(&mut from, "exposure");
        let mask_id = from.alloc_id();
        let gradient = allocated(&mut from, "gradient");
        let feather = allocated(&mut from, "feather");
        let contrast = allocated(&mut from, "contrast");
        let stack = vec![
            StackEntry::Tool(exposure),
            StackEntry::Masked(MaskStack::for_test(
                mask_id,
                Mask {
                    layers: vec![MaskLayer {
                        source: gradient,
                        combine: Default::default(),
                        density: 1.0,
                        invert: false,
                    }],
                    modifiers: vec![feather],
                    invert: false,
                },
                vec![StackEntry::Tool(contrast)],
            )),
        ];
        from.edit(&registry(), |from| from.set_stack(stack));
        assert!(
            Copied::of(&registry(), &record()).is_none(),
            "no edits, nothing to copy"
        );
        let copied = Copied::of(&registry(), &from).unwrap();

        let mut to = record();
        let targets_own = [to.alloc_id(), to.alloc_id()];
        let saturation =
            Instance::for_test(targets_own[1], prism_core::ToolId("saturation".into()));
        to.edit(&registry(), |to| {
            to.set_stack(vec![StackEntry::Tool(saturation)])
        });
        copied.paste_into(&registry(), &mut to);
        let mut ids = Vec::new();
        to.walk(|n, _| {
            ids.push(n.id());
            std::ops::ControlFlow::<()>::Continue(())
        });
        assert_eq!(ids.len(), 5, "every pasted node is in the target");
        assert!(
            ids.iter().all(|id| !targets_own.contains(id)),
            "no pasted id reuses one of the target's"
        );
        assert_eq!(
            to.check_ids(),
            Ok(()),
            "unique and below the target's next id"
        );
        assert_eq!(to.source().id.0, "photo-a", "the target keeps its source");
        assert_eq!(to.stack().len(), 2, "the old stack is replaced");
    }

    #[test]
    fn masks_and_tools_holding_the_photos_pixels_are_left_out() {
        let blob = |v: f32| prism_core::tool::Blob {
            width: 1,
            height: 1,
            channels: 1,
            data: vec![v].into(),
        };
        let referring_to = |v: f32| ParamValue::Blob(Some(blob(v).content_ref()));
        let (frozen_bitmap, stamp) = (referring_to(1.0), referring_to(2.0));
        let lut_ref = blob(3.0).content_ref();
        let lut_data = ParamValue::Lut3d(Some(prism_core::lut::Lut3d {
            samples: lut_ref.clone(),
            domain: Default::default(),
            input: prism_core::lut::LutSpace::Srgb,
            output: prism_core::lut::LutSpace::Srgb,
        }));
        let frozen = instance(3, "bitmap").with_saved_params(|p| p.set("bitmap", frozen_bitmap));
        let lut = instance(6, "lut").with_saved_params(|p| p.set("lut", lut_data));
        let baked = instance(7, "heal").with_saved_params(|p| p.set("stamp", stamp));
        let masked = |id: u64, source: Instance| {
            StackEntry::Masked(MaskStack::for_test(
                InstanceId::for_test(id),
                Mask {
                    layers: vec![MaskLayer {
                        source,
                        combine: Default::default(),
                        density: 1.0,
                        invert: false,
                    }],
                    modifiers: Vec::new(),
                    invert: false,
                },
                vec![StackEntry::Tool(instance(id + 10, "exposure"))],
            ))
        };
        let stack = vec![
            StackEntry::Tool(instance(1, "exposure")),
            masked(2, frozen),
            masked(4, instance(5, "gradient")),
            StackEntry::Tool(lut),
            StackEntry::Tool(baked),
        ];
        let mut from = EditRecord::assembled_for_test(record().source().clone(), None, stack);
        from.edit(&registry(), |from| {
            for v in [1.0, 2.0, 3.0] {
                from.put_blob(blob(v));
            }
        });
        let c = Copied::of(&registry(), &from).unwrap();
        assert_eq!(c.left_out, LeftOut { masks: 1, tools: 1 });
        assert_eq!(c.stack.len(), 3, "exposure, the gradient mask and the LUT");
        assert_eq!(
            c.blobs.iter().map(|(r, _)| r).collect::<Vec<_>>(),
            [&lut_ref],
            "only the data still used"
        );
        assert_eq!(
            c.left_out.message().unwrap(),
            "1 mask and 1 tool need their own photo and weren't pasted"
        );
        let two = LeftOut { masks: 2, tools: 0 };
        assert_eq!(
            two.message().unwrap(),
            "2 masks need their own photo and weren't pasted"
        );
        assert_eq!(LeftOut::default().message(), None);

        let only = EditRecord::assembled_for_test(
            record().source().clone(),
            None,
            vec![masked(2, {
                instance(3, "bitmap").with_saved_params(|p| {
                    p.set(
                        "bitmap",
                        ParamValue::Blob(Some(prism_core::params::BlobRef("unsaved".into()))),
                    )
                })
            })],
        );
        assert!(
            Copied::of(&registry(), &only).is_none(),
            "nothing left once pixel data is out: nothing to copy"
        );
    }
}
