use crate::jobs::Job;
use crate::library::PRERENDERED_THUMB_LONG_EDGE_PX;
use crate::media::Thumb;
use crate::{
    FindOriginal, PREVIEW_LONG_EDGE, content_key, export, guard, nd_export, open_plan,
    reeditable_original,
};
use crate::export::{ExportChoice, ExportLocation};
use crate::media::Media;
use prism_core::Engine;
use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::engine::RenderRequest;
use prism_core::io::EditStore;
use prism_core::params::{BlobRef, ParamValue};
use rune::FileHandle;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(crate) struct Ctx {
    pub(crate) eng: Arc<Engine>,
    pub(crate) lock: Arc<Mutex<()>>,
    pub(crate) raw_tools: Vec<&'static str>,
    pub(crate) find: Option<FindOriginal>,
    pub(crate) platform: Option<Arc<dyn crate::media::Media>>,
}

#[derive(Clone)]
pub(crate) struct Copied {
    stack: Vec<StackEntry>,
    blobs: BTreeMap<BlobRef, prism_core::tool::Blob>,
    next_id: u64,
    pub(crate) left_out: LeftOut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LeftOut {
    pub(crate) masks: usize,
    pub(crate) tools: usize,
}

impl LeftOut {
    pub(crate) fn message(self) -> Option<String> {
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
        Some(format!("{what} {verb} own photo and weren't pasted"))
    }
}

impl Copied {
    pub(crate) fn of(rec: &EditRecord) -> Option<Self> {
        let mut left_out = LeftOut::default();
        let stack = without_pixel_derived_entries(&rec.stack, &mut left_out);
        if stack.is_empty() {
            return None;
        }
        let mut used = BTreeMap::new();
        for e in &stack {
            blob_refs(e, &mut |r| {
                if let Some(b) = rec.blobs.get(r) {
                    used.insert(r.clone(), b.clone());
                }
            });
        }
        Some(Self {
            stack,
            blobs: used,
            next_id: rec.next_id,
            left_out,
        })
    }

    pub(crate) fn paste_into(&self, rec: &mut EditRecord) {
        let base = rec.next_id;
        let mut stack = self.stack.clone();
        for e in &mut stack {
            renumber(e, base);
        }
        rec.stack = stack;
        rec.blobs = self.blobs.clone();
        rec.next_id = base + self.next_id;
    }
}

fn without_pixel_derived_entries(stack: &[StackEntry], left_out: &mut LeftOut) -> Vec<StackEntry> {
    let mut out = Vec::with_capacity(stack.len());
    for e in stack {
        match e {
            StackEntry::Tool(i) if holds_pixel_derived_blob(i) => left_out.tools += 1,
            StackEntry::Tool(_) => out.push(e.clone()),
            StackEntry::Masked(m) => {
                let mask = m.mask.layers.iter().map(|l| &l.source);
                if mask.chain(&m.mask.modifiers).any(holds_pixel_derived_blob) {
                    left_out.masks += 1;
                    continue;
                }
                let mut m = m.clone();
                m.entries = without_pixel_derived_entries(&m.entries, left_out);
                out.push(StackEntry::Masked(m));
            }
        }
    }
    out
}

fn holds_pixel_derived_blob(i: &prism_core::edit::Instance) -> bool {
    fn holds(v: &ParamValue) -> bool {
        match v {
            ParamValue::Blob(r) => r.is_some(),
            ParamValue::Struct(m) => m.values().any(holds),
            ParamValue::List(l) => l.iter().any(holds),
            _ => false,
        }
    }
    i.params.0.values().any(holds)
}

fn blob_refs(e: &StackEntry, f: &mut impl FnMut(&BlobRef)) {
    fn walk(v: &ParamValue, f: &mut impl FnMut(&BlobRef)) {
        match v {
            ParamValue::Blob(Some(r)) | ParamValue::Lut3d(Some(r)) => f(r),
            ParamValue::Struct(m) => m.values().for_each(|v| walk(v, f)),
            ParamValue::List(l) => l.iter().for_each(|v| walk(v, f)),
            _ => {}
        }
    }
    let mut inst = |i: &prism_core::edit::Instance| i.params.0.values().for_each(|v| walk(v, f));
    match e {
        StackEntry::Tool(i) => inst(i),
        StackEntry::Masked(m) => {
            m.mask.layers.iter().for_each(|l| inst(&l.source));
            m.mask.modifiers.iter().for_each(&mut inst);
            m.entries.iter().for_each(|e| blob_refs(e, f));
        }
    }
}

fn renumber(e: &mut StackEntry, base: u64) {
    let shift = |id: &mut InstanceId| id.0 += base;
    match e {
        StackEntry::Tool(i) => shift(&mut i.id),
        StackEntry::Masked(m) => {
            shift(&mut m.id);
            for l in &mut m.mask.layers {
                shift(&mut l.source.id);
            }
            for i in &mut m.mask.modifiers {
                shift(&mut i.id);
            }
            for e in &mut m.entries {
                renumber(e, base);
            }
        }
    }
}

pub(crate) enum Done {
    Exported {
        warning: bool,
    },
    Pasted {
        id: u64,
        key: SourceId,
        rec: Box<EditRecord>,
        thumb: Thumb,
    },
    Unedited {
        id: u64,
        thumb: Result<Thumb, String>,
    },
}

struct Open {
    key: SourceId,
    rec: EditRecord,
    original: nd_export::Original,
}

fn open(ctx: &Ctx, handle: FileHandle, store: &dyn EditStore) -> Result<Open, String> {
    let bytes = Arc::new(
        handle
            .read_bytes()
            .map_err(|e| format!("read failed: {e}"))?,
    );
    if bytes.is_empty() {
        return Err("the file is empty".into());
    }
    let key = content_key(&bytes);
    let plan = reeditable_original(bytes, key.clone(), ctx.find.as_ref());
    ctx.eng.clear_sources();
    let platform = ctx.platform.as_deref();
    let (_, rec) = open_plan(&ctx.eng, &plan, store, &key, &ctx.raw_tools, platform)?;
    let file = Some(plan.linked_original.clone().unwrap_or(handle));
    let original = nd_export::Original::new(plan.id.clone(), &plan.bytes, file);
    Ok(Open { key, rec, original })
}

fn with_photo<T>(
    ctx: &Ctx,
    handle: FileHandle,
    store: &dyn EditStore,
    work: impl FnOnce(&Engine, Open) -> Result<T, String>,
) -> Result<T, String> {
    let _held = ctx.lock.lock().unwrap_or_else(|p| p.into_inner());
    let r = guard(
        || open(ctx, handle, store).and_then(|o| work(&ctx.eng, o)),
        |p| format!("it crashed ({p})"),
    );
    ctx.eng.clear_sources();
    r
}

pub(crate) fn export_job(
    ctx: Ctx,
    handle: FileHandle,
    store: Arc<dyn EditStore>,
    choice: ExportChoice,
    media: Arc<dyn Media>,
    location: ExportLocation,
) -> Job<Done> {
    Box::new(move || {
        let name = export::file_name(export::stem(handle.name()), choice.format.extension());
        let file = with_photo(&ctx, handle, store.as_ref(), |eng, o| {
            export::render_file(eng, &o.rec, Some(&o.original), &choice, media.as_ref())
        })?;
        media.write_export(&location, &name, choice.mime(), &file.bytes)?;
        Ok(Done::Exported {
            warning: file.notice.is_some_and(|n| n.warning),
        })
    })
}

pub(crate) fn paste_job(
    ctx: Ctx,
    id: u64,
    handle: FileHandle,
    store: Arc<dyn EditStore>,
    copied: Arc<Copied>,
) -> Job<Done> {
    Box::new(move || {
        with_photo(&ctx, handle, store.as_ref(), |eng, mut o| {
            copied.paste_into(&mut o.rec);
            let errors: Vec<String> = eng
                .validate(&o.rec)
                .into_iter()
                .filter_map(|i| match i {
                    prism_core::Issue::Error { msg, .. } => Some(msg),
                    prism_core::Issue::Advisory { .. } => None,
                })
                .collect();
            if !errors.is_empty() {
                return Err(errors.join("; "));
            }
            let thumb = render_thumb(eng, &o.rec, PRERENDERED_THUMB_LONG_EDGE_PX)?;
            Ok(Done::Pasted {
                id,
                key: o.key,
                rec: Box::new(o.rec),
                thumb,
            })
        })
    })
}

pub(crate) fn unedited_job(
    id: u64,
    thumb: impl FnOnce() -> Result<Thumb, String> + Send + 'static,
) -> Job<Done> {
    Box::new(move || Ok(Done::Unedited { id, thumb: thumb() }))
}

pub(crate) fn develop_thumb(
    ctx: &Ctx,
    handle: FileHandle,
    store: &dyn EditStore,
    long_edge: u32,
    free: impl FnOnce() -> bool,
) -> Result<Option<Thumb>, String> {
    let _held = ctx.lock.lock().unwrap_or_else(|p| p.into_inner());
    if !free() {
        return Ok(None);
    }
    let r = guard(
        || open(ctx, handle, store).and_then(|o| render_thumb(&ctx.eng, &o.rec, long_edge)),
        |p| format!("it crashed ({p})"),
    );
    ctx.eng.clear_sources();
    r.map(Some)
}

fn render_thumb(eng: &Engine, rec: &EditRecord, long_edge: u32) -> Result<Thumb, String> {
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let long = frame.w.max(frame.h).max(1) as f32;
    let fit_proxy_scale = (PREVIEW_LONG_EDGE / long).min(1.0);
    let scale = (long_edge as f32 / long).min(1.0);
    let req = RenderRequest::full(scale)
        .develop_at(fit_proxy_scale)
        .binned();
    let (size, rgb, _) = eng.render_rgb8(rec, req).map_err(|e| e.to_string())?;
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
    use prism_core::edit::{Instance, Mask, MaskLayer, MaskStack, SourceRef};

    fn instance(id: u64, tool: &str) -> Instance {
        Instance {
            id: InstanceId(id),
            tool: prism_core::ToolId(tool.into()),
            tool_version: 1,
            enabled: true,
            params: Default::default(),
            opacity: 1.0,
            blend: Default::default(),
            name: None,
        }
    }

    fn record(next_id: u64) -> EditRecord {
        let mut r = EditRecord::new(SourceRef {
            id: SourceId("photo-a".into()),
            content_hash: 1,
        });
        r.next_id = next_id;
        r
    }

    #[test]
    fn pasted_edits_replace_the_stack_and_are_numbered_after_the_targets_own() {
        let mut from = record(5);
        from.stack = vec![
            StackEntry::Tool(instance(1, "exposure")),
            StackEntry::Masked(MaskStack {
                id: InstanceId(2),
                name: None,
                enabled: true,
                mask: Mask {
                    layers: vec![MaskLayer {
                        source: instance(3, "gradient"),
                        combine: Default::default(),
                        density: 1.0,
                        invert: false,
                    }],
                    modifiers: vec![instance(4, "feather")],
                    invert: false,
                },
                opacity: 1.0,
                entries: vec![StackEntry::Tool(instance(5, "contrast"))],
            }),
        ];
        from.next_id = 6;
        assert!(
            Copied::of(&record(1)).is_none(),
            "no edits, nothing to copy"
        );
        let copied = Copied::of(&from).unwrap();

        let next_id_after_raw_block_ids_1_and_2 = 3;
        let mut to = record(next_id_after_raw_block_ids_1_and_2);
        to.stack = vec![StackEntry::Tool(instance(2, "saturation"))];
        copied.paste_into(&mut to);
        let mut ids = Vec::new();
        fn walk(e: &StackEntry, ids: &mut Vec<u64>) {
            match e {
                StackEntry::Tool(i) => ids.push(i.id.0),
                StackEntry::Masked(m) => {
                    ids.push(m.id.0);
                    ids.extend(m.mask.layers.iter().map(|l| l.source.id.0));
                    ids.extend(m.mask.modifiers.iter().map(|i| i.id.0));
                    for e in &m.entries {
                        walk(e, ids);
                    }
                }
            }
        }
        for e in &to.stack {
            walk(e, &mut ids);
        }
        assert_eq!(ids, [4, 5, 6, 7, 8]);
        assert_eq!(to.next_id, 9, "past every id in use");
        assert_eq!(to.source.id.0, "photo-a", "the target keeps its source");
        assert_eq!(to.stack.len(), 2, "the old stack is replaced");
    }

    #[test]
    fn masks_and_tools_holding_the_photos_pixels_are_left_out() {
        let blob = |name: &str| ParamValue::Blob(Some(BlobRef(name.into())));
        let mut frozen = instance(3, "bitmap");
        frozen.params.0.insert("bitmap".into(), blob("b1"));
        let mut lut = instance(6, "lut");
        lut.params
            .0
            .insert("lut".into(), ParamValue::Lut3d(Some(BlobRef("l1".into()))));
        let mut baked = instance(7, "heal");
        baked.params.0.insert(
            "spots".into(),
            ParamValue::List(vec![ParamValue::Struct(
                [("patch".to_string(), blob("b2"))].into(),
            )]),
        );
        let masked = |id: u64, source: Instance| {
            StackEntry::Masked(MaskStack {
                id: InstanceId(id),
                name: None,
                enabled: true,
                mask: Mask {
                    layers: vec![MaskLayer {
                        source,
                        combine: Default::default(),
                        density: 1.0,
                        invert: false,
                    }],
                    modifiers: Vec::new(),
                    invert: false,
                },
                opacity: 1.0,
                entries: vec![StackEntry::Tool(instance(id + 10, "exposure"))],
            })
        };
        let mut from = record(20);
        from.stack = vec![
            StackEntry::Tool(instance(1, "exposure")),
            masked(2, frozen),
            masked(4, instance(5, "gradient")),
            StackEntry::Tool(lut),
            StackEntry::Tool(baked),
        ];
        for b in ["b1", "b2", "l1"] {
            let data = prism_core::tool::Blob {
                width: 1,
                height: 1,
                channels: 1,
                data: vec![0.0].into(),
            };
            from.blobs.insert(BlobRef(b.into()), data);
        }
        let c = Copied::of(&from).unwrap();
        assert_eq!(c.left_out, LeftOut { masks: 1, tools: 1 });
        assert_eq!(c.stack.len(), 3, "exposure, the gradient mask and the LUT");
        assert_eq!(
            c.blobs.keys().map(|b| b.0.as_str()).collect::<Vec<_>>(),
            ["l1"],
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

        let mut only = record(9);
        only.stack = vec![masked(2, {
            let mut f = instance(3, "bitmap");
            f.params.0.insert("bitmap".into(), blob("b1"));
            f
        })];
        assert!(Copied::of(&only).is_none(), "nothing left once pixel data is out: nothing to copy");
    }
}
