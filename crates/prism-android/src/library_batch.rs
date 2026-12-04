//! The Library's actions on photos that aren't open: exporting them and pasting edits onto
//! them. Each photo is one job on the Library's batch worker (one thread, so photos never
//! overlap): it decodes the photo into the engine as an open does (under the render lock,
//! after freeing whatever the engine held), does its work and frees the photo again.
//!
//! Copying edits takes a photo's whole stack (tools, masks and the data they keep) and
//! leaves its source-specific parts behind: the raw block (demosaic and sensor tools, which
//! depend on the camera), the working space and the output target. Pasting replaces each
//! target's stack with it, the copied tools renumbered after the target's own.

use crate::jobs::Job;
use crate::library::THUMB_LONG_EDGE;
use crate::media::Thumb;
use crate::{
    FindOriginal, content_key, export_jpeg, guard, nd_export, open_plan, reeditable_original,
};
use prism_core::Engine;
use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::engine::RenderRequest;
use prism_core::io::EditStore;
use prism_core::params::BlobRef;
use rune::FileHandle;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// What the batch worker needs from the app.
#[derive(Clone)]
pub(crate) struct Ctx {
    pub(crate) eng: Arc<Engine>,
    pub(crate) lock: Arc<Mutex<()>>,
    /// Raw tools a new record gets (as an open adds them).
    pub(crate) raw_tools: Vec<&'static str>,
    pub(crate) find: Option<FindOriginal>,
}

/// Edits copied from a library photo.
#[derive(Clone)]
pub(crate) struct Copied {
    stack: Vec<StackEntry>,
    blobs: BTreeMap<BlobRef, prism_core::tool::Blob>,
    /// One more than the highest id in `stack`.
    next_id: u64,
}

impl Copied {
    /// `rec`'s edits, `None` when it has none.
    pub(crate) fn of(rec: &EditRecord) -> Option<Self> {
        (!rec.stack.is_empty()).then(|| Self {
            stack: rec.stack.clone(),
            blobs: rec.blobs.clone(),
            next_id: rec.next_id,
        })
    }

    /// Replaces `rec`'s stack (and the data it keeps) with these edits, numbering the copied
    /// tools after `rec`'s own so they never clash with its raw block.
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

/// Adds `base` to every instance id in `e`.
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

/// What one batch job did.
pub(crate) enum Done {
    /// Photo `id` rendered for export, to be saved as `name`.
    Exported {
        id: u64,
        name: String,
        jpeg: Vec<u8>,
        /// Something was left out of the file (see [`nd_export::finish`]).
        warning: bool,
    },
    /// An export was written.
    Wrote,
    /// Photo `id` with the pasted edits: its file's content key, the record to save and its
    /// new thumbnail.
    Pasted {
        id: u64,
        key: SourceId,
        rec: Box<EditRecord>,
        thumb: Thumb,
    },
}

/// A photo decoded into the engine: its file's content key, its record and the original
/// (for an export's EXIF and container). The engine holds it until the caller frees it.
struct Open {
    key: SourceId,
    rec: EditRecord,
    original: nd_export::Original,
}

/// Decodes `handle` into the engine (freeing what it held) with its record from `store`.
/// Call with the render lock held.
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
    let (_, rec) = open_plan(&ctx.eng, &plan, store, &key, &ctx.raw_tools)?;
    let file = Some(plan.linked.clone().unwrap_or(handle));
    let original = nd_export::Original::new(plan.id.clone(), &plan.bytes, file);
    Ok(Open { key, rec, original })
}

/// Runs `work` with photo `handle` decoded, then frees it; a panic becomes an error.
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

/// Renders photo `id` (`handle`, edits in `store`) to the export's JPEG.
pub(crate) fn export_job(
    ctx: Ctx,
    id: u64,
    handle: FileHandle,
    store: Arc<dyn EditStore>,
    quality: u8,
    opts: nd_export::Options,
) -> Job<Done> {
    Box::new(move || {
        let name = handle.name().to_string();
        with_photo(&ctx, handle, store.as_ref(), |eng, o| {
            let jpeg = export_jpeg(eng, &o.rec, quality)?;
            let (jpeg, notice) = nd_export::finish(jpeg, Some(&o.original), &o.rec, opts);
            Ok(Done::Exported {
                id,
                name,
                jpeg,
                warning: notice.is_some_and(|n| n.warning),
            })
        })
    })
}

/// Writes an export's bytes to the file the user chose.
pub(crate) fn write_job(to: FileHandle, jpeg: Vec<u8>) -> Job<Done> {
    Box::new(move || {
        to.write_bytes(&jpeg)
            .map_err(|e| format!("write failed: {e}"))?;
        Ok(Done::Wrote)
    })
}

/// Pastes `copied` onto photo `id` (`handle`, edits in `store`) and renders its thumbnail.
/// Nothing is saved here: the UI saves the returned record.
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
            let thumb = render_thumb(eng, &o.rec)?;
            Ok(Done::Pasted {
                id,
                key: o.key,
                rec: Box::new(o.rec),
                thumb,
            })
        })
    })
}

/// A library thumbnail of `rec` (its photo decoded in `eng`).
fn render_thumb(eng: &Engine, rec: &EditRecord) -> Result<Thumb, String> {
    let size = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let scale = (THUMB_LONG_EDGE as f32 / size.w.max(size.h).max(1) as f32).min(1.0);
    let req = RenderRequest {
        binned: true,
        ..RenderRequest::full(scale)
    };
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

        // The target's raw block took ids 1 and 2 and had an old stack.
        let mut to = record(3);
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
}
