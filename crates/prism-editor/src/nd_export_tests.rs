//! Re-editable exports ([`crate::nd_export`]) end to end: exported from the editor, imported
//! into the library and opened again. A child of `library_tests`, for its fake media source.

use super::*;
use crate::nd_export::{self, Found};
use prism_core::edit::{EditRecord, SourceRef, StackEntry};
use prism_core::params::{BlobRef, ParamValue};
use prism_core::tool::{Blob, ToolId};

/// Exports the open photo (non-destructively when `reeditable`) and returns the file.
fn export(rt: &mut Rt, reeditable: bool) -> Vec<u8> {
    rt.state.settings.reeditable_export = reeditable;
    rt.state.toast = None;
    let before = crate::tests::exports_of(&rt.state).len();
    crate::tests::export_now(rt);
    settle(rt, "written", |s| toast_text(s).starts_with("Exported"));
    let files = crate::tests::exports_of(&rt.state);
    assert_eq!(files.len(), before + 1);
    files.last().unwrap().bytes.clone()
}

/// A phone JPEG with EXIF (orientation 6, a maker note, GPS, a thumbnail).
fn camera_jpeg() -> Vec<u8> {
    nd_export::tests::jpeg(40, 30, Some(&crate::exif::tests::sample_tiff()))
}

/// A 16-bit TIFF: an original re-editable exports link rather than embed (as a raw).
fn tiff(w: u32, h: u32) -> Vec<u8> {
    let img = image::ImageBuffer::<image::Rgb<u16>, _>::from_fn(w, h, |x, y| {
        image::Rgb([(x * 900) as u16, (y * 1200) as u16, 30000])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb16(img)
        .write_to(&mut out, image::ImageFormat::Tiff)
        .unwrap();
    out.into_inner()
}

fn add(media: &FakeMedia, uri: &str, name: &str, bytes: Vec<u8>) {
    let date = media.items.lock().unwrap().len() as i64;
    media
        .items
        .lock()
        .unwrap()
        .push((item(uri, name, "Camera", date), bytes));
}

/// Imports `uris` through the picker, listing the phone's photos afresh: files added since
/// the picker last listed them must not race a stale list.
fn import_fresh(rt: &mut Rt, uris: &[&str]) {
    rt.state.lib.picker.items = None;
    import(rt, uris);
}

/// Imports `uri` (one photo, so it opens) and waits for it in the editor.
fn import_and_open(rt: &mut Rt, uri: &str) {
    import_fresh(rt, &[uri]);
    settle(rt, "open", |s| s.has_preview && quiet(s));
}

#[test]
fn a_jpeg_export_carries_its_original_and_reopens_with_the_edits() {
    let dir = temp_dir("nd-jpeg");
    let media = FakeMedia::with(vec![]);
    let original = camera_jpeg();
    add(&media, "fake:o", "o.jpg", original.clone());
    let mut rt = app_on(media.clone(), Some(&dir));
    import_and_open(&mut rt, "fake:o");
    edit_exposure(&mut rt, 1.0);
    let rec = rt.state.rec.clone().unwrap();
    let file = export(&mut rt, true);
    assert_eq!(
        toast_text(&rt.state),
        "Exported o.jpg to Prism album. The embedded original keeps its location."
    );

    // A plain JPEG to any viewer, upright at the edited size, with the original's EXIF
    // minus its location.
    let img = image::load_from_memory(&file).unwrap();
    assert_eq!(
        (img.width(), img.height()),
        (30, 40),
        "orientation 6 applied"
    );
    let t = crate::exif::jpeg_exif(&file).unwrap();
    let field = crate::exif::tests::field;
    assert_eq!(field(t, None, 0x0112).unwrap(), [1, 0]);
    assert_eq!(field(t, None, 0x010F).unwrap(), b"Canon\0");
    assert!(field(t, Some(0x8825), 0x0002).is_none(), "GPS gone");
    match nd_export::read(&file).unwrap().unwrap() {
        Found::Embedded {
            original: r,
            source,
            record,
        } => {
            assert_eq!(source, content_key(&original));
            assert_eq!(&file[r], original.as_slice());
            assert_eq!(record.stack, rec.stack);
        }
        other => panic!("{other:?}"),
    }
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);

    // Imported and opened, it continues from the original with the edits.
    add(&media, "fake:e", "o-prism.jpg", file.clone());
    import_and_open(&mut rt, "fake:e");
    let s = &rt.state;
    assert_eq!(s.rec.as_ref().unwrap().source.id, content_key(&original));
    assert_eq!(s.rec.as_ref().unwrap().stack, rec.stack);
    assert_eq!(s.open_key, Some(content_key(&file)));
    let id = photo_id(s, "fake:e");
    assert_eq!(
        crate::library_ui::source_of(s, id),
        Some(content_key(&file)),
        "its edits are kept under the export's own entry"
    );

    // Edited further, the entry's edits win over the ones in the file.
    edit_exposure(&mut rt, -0.5);
    let stack = rt.state.rec.as_ref().unwrap().stack.clone();
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);
    open_from_library(&mut rt, "fake:e");
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, stack);

    // The original's own entry kept its own edits.
    leave_editor(&mut rt);
    open_from_library(&mut rt, "fake:o");
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, rec.stack);

    // With Keep location on, the GPS stays.
    rt.state.settings.keep_location = true;
    let kept = export(&mut rt, false);
    let t = crate::exif::jpeg_exif(&kept).unwrap();
    assert!(field(t, Some(0x8825), 0x0002).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_raw_export_links_its_library_original() {
    let dir = temp_dir("nd-raw");
    let media = FakeMedia::with(vec![]);
    let raw = tiff(48, 32);
    add(&media, "fake:r", "r.tif", raw.clone());
    let mut rt = app_on(media.clone(), Some(&dir));
    import_and_open(&mut rt, "fake:r");
    edit_exposure(&mut rt, 0.7);
    let rec = rt.state.rec.clone().unwrap();
    let file = export(&mut rt, true);
    assert!(image::load_from_memory(&file).is_ok());
    match nd_export::read(&file).unwrap().unwrap() {
        Found::Linked { source, record } => {
            assert_eq!(source, content_key(&raw));
            assert_eq!(record.stack, rec.stack);
        }
        other => panic!("{other:?}"),
    }
    assert!(file.len() < raw.len() + 8192, "the raw isn't copied");
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);

    // Opened from the library, it edits the raw with the export's edits.
    add(&media, "fake:e", "r-prism.jpg", file.clone());
    import_and_open(&mut rt, "fake:e");
    let s = &rt.state;
    assert_eq!(s.rec.as_ref().unwrap().source.id, content_key(&raw));
    assert_eq!(s.rec.as_ref().unwrap().stack, rec.stack);
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);

    // The raw removed from the library and imported again under another URI, never opened:
    // its key, computed at import, still finds it.
    delete_photo(&mut rt, "fake:r");
    reimport_raw(&mut rt, &media, "fake:r2", &raw);
    open_from_library(&mut rt, "fake:e");
    assert_eq!(rt.state.rec.as_ref().unwrap().source.id, content_key(&raw));
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, rec.stack);
    // Edited further, the export's entry keeps a record for the raw.
    edit_exposure(&mut rt, -0.3);
    let stack = rt.state.rec.as_ref().unwrap().stack.clone();
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);
    let e = photo_id(&rt.state, "fake:e");
    let kept = |rt: &Rt| {
        let any = prism_core::edit::SourceId(String::new());
        let store = rt.state.lib.library.store_for(e);
        store.load(&any).unwrap().unwrap()
    };
    assert_eq!(kept(&rt).source.id, content_key(&raw));

    // Once the raw is gone from the library, the export opens as the JPEG it is, saying so,
    // with none of the raw's edits.
    delete_photo(&mut rt, "fake:r2");
    rt.state.toast = None;
    // Opened with the clock standing still: the toast lasts a few seconds, which a slow open
    // could outlast.
    let id = photo_id(&rt.state, "fake:e");
    let key = format!("lib-photo-{id}");
    wait_for(&mut rt, &key, |rt| rt.find(&key).is_some());
    tap(&mut rt, &key);
    settle_still(&mut rt, "open", |s| s.has_preview && !s.lib.busy() && idle(s));
    let r = rt.state.rec.as_ref().unwrap();
    assert_eq!(r.source.id, content_key(&file));
    assert!(r.stack.is_empty());
    assert!(r.raw.is_none());
    assert!(toast_text(&rt.state).contains("isn't in the library"));
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);
    // The raw's record stays kept, so the edits come back with the raw.
    let k = kept(&rt);
    assert_eq!((k.source.id, k.stack), (content_key(&raw), stack.clone()));
    reimport_raw(&mut rt, &media, "fake:r3", &raw);
    open_from_library(&mut rt, "fake:e");
    assert_eq!(rt.state.rec.as_ref().unwrap().source.id, content_key(&raw));
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, stack);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Imports `raw` under `uri` without opening it (alongside a PNG, so the import stays in the
/// Library) and waits until its key is computed. The PNG (embeddable, so never a linked
/// original) isn't hashed at import.
fn reimport_raw(rt: &mut Rt, media: &FakeMedia, uri: &str, raw: &[u8]) {
    add(media, uri, "r.tif", raw.to_vec());
    let other = format!("{uri}-other");
    add(media, &other, "other.png", png(8, 8, 3));
    import_fresh(rt, &[uri, &other]);
    let keyed = |s: &State| {
        quiet(s)
            && s.lib
                .library
                .photos()
                .iter()
                .any(|p| p.uri == uri && p.key.is_some())
    };
    settle(rt, "keyed", keyed);
    let key = |u: &str| {
        rt.state
            .lib
            .library
            .get(photo_id(&rt.state, u))
            .unwrap()
            .key
            .clone()
    };
    assert_eq!(key(uri), Some(content_key(raw).0));
    assert_eq!(key(&other), None);
}

/// Removes library photo `uri` through the Library's select and delete.
fn delete_photo(rt: &mut Rt, uri: &str) {
    let id = photo_id(&rt.state, uri);
    tap(rt, "library-select");
    tap(rt, &format!("lib-photo-{id}"));
    tap(rt, "library-delete");
    tap(rt, "delete-ok");
    settle(rt, "removed", quiet);
}

#[test]
fn content_keys_are_xxh64_and_stable() {
    // Pinned: the key is written into files, so it must never change.
    assert_eq!(content_key(b"").0, "photo-ef46db3751d8e999-0");
    assert_eq!(
        content_key(b"prism").0,
        content_key_of(&b"prism"[..]).unwrap().0
    );
    let big: Vec<u8> = (0..200_000u32).map(|i| (i * 31) as u8).collect();
    assert_eq!(content_key(&big), content_key_of(big.as_slice()).unwrap());
}

#[test]
fn without_the_setting_exports_only_gain_exif() {
    let media = FakeMedia::with(vec![]);
    add(&media, "fake:o", "o.jpg", camera_jpeg());
    let mut rt = app_on(media, None);
    import_and_open(&mut rt, "fake:o");
    let file = export(&mut rt, false);
    assert!(nd_export::read(&file).unwrap().is_none());
    assert!(crate::exif::jpeg_exif(&file).is_some());
    assert_eq!(toast_text(&rt.state), "Exported o.jpg to Prism album");
}

#[test]
fn a_damaged_export_opens_as_a_plain_jpeg() {
    let media = FakeMedia::with(vec![]);
    add(&media, "fake:o", "o.jpg", camera_jpeg());
    let mut rt = app_on(media.clone(), None);
    import_and_open(&mut rt, "fake:o");
    edit_exposure(&mut rt, 1.0);
    let file = export(&mut rt, true);
    leave_editor(&mut rt);
    // Cut short (as by an interrupted copy): the JPEG itself still opens.
    let cut = file[..file.len() - 100].to_vec();
    add(&media, "fake:cut", "cut.jpg", cut.clone());
    rt.state.toast = None;
    import_and_open(&mut rt, "fake:cut");
    let s = &rt.state;
    assert_eq!(s.rec.as_ref().unwrap().source.id, content_key(&cut));
    assert!(s.rec.as_ref().unwrap().stack.is_empty());
    assert!(toast_text(s).contains("can't be used"), "{}", toast_text(s));
}

/// Opens `file` (a new library photo under `uri`) and checks it opened as its own JPEG, with
/// no edits and the fallback toast.
fn opens_as_plain_jpeg(rt: &mut Rt, media: &FakeMedia, uri: &str, file: Vec<u8>) {
    if rt.state.lib.screen != crate::library_ui::Screen::Library {
        leave_editor(rt);
    }
    add(media, uri, &format!("{uri}.jpg"), file.clone());
    rt.state.toast = None;
    import_and_open(rt, uri);
    let s = &rt.state;
    let r = s.rec.as_ref().unwrap();
    assert_eq!(r.source.id, content_key(&file), "{uri}");
    assert!(r.stack.is_empty(), "{uri}");
    assert!(r.raw.is_none(), "{uri}");
    assert!(
        toast_text(s).contains("can't be used"),
        "{uri}: {}",
        toast_text(s)
    );
}

/// Makes a valid record invalid in one way.
type Spoil = fn(&mut EditRecord);

fn first_tool(r: &mut EditRecord) -> &mut prism_core::edit::Instance {
    match r.stack.first_mut() {
        Some(StackEntry::Tool(i)) => i,
        other => panic!("{other:?}"),
    }
}

#[test]
fn hostile_records_open_the_plain_jpeg() {
    let media = FakeMedia::with(vec![]);
    let orig = camera_jpeg();
    add(&media, "fake:o", "o.jpg", orig.clone());
    let mut rt = app_on(media.clone(), None);
    import_and_open(&mut rt, "fake:o");
    edit_exposure(&mut rt, 1.0);
    let rec = rt.state.rec.clone().unwrap();
    let crafted: [(&str, Spoil); 2] = [
        ("fake:blob", |r| {
            r.blobs.insert(
                BlobRef("m".into()),
                Blob {
                    width: 4,
                    height: 4,
                    channels: 3,
                    data: vec![0.0; 5].into(),
                },
            );
        }),
        ("fake:param", |r| {
            for v in first_tool(r).params.0.values_mut() {
                *v = ParamValue::Bool(true);
            }
        }),
    ];
    for (uri, spoil) in crafted {
        let mut bad = rec.clone();
        spoil(&mut bad);
        let file = nd_export::tests::container_around(
            &content_key(&orig),
            &orig,
            &nd_export::tests::record_item(&bad),
        );
        opens_as_plain_jpeg(&mut rt, &media, uri, file);
    }
}

/// A record naming a tool this app doesn't have isn't hostile: it opens with the edit, and
/// the instance is kept (render leaves it out, the stack shows it as missing).
#[test]
fn a_record_with_a_missing_tool_opens_with_the_tool_kept() {
    let media = FakeMedia::with(vec![]);
    let orig = camera_jpeg();
    add(&media, "fake:o", "o.jpg", orig.clone());
    let mut rt = app_on(media.clone(), None);
    import_and_open(&mut rt, "fake:o");
    edit_exposure(&mut rt, 1.0);
    let mut rec = rt.state.rec.clone().unwrap();
    first_tool(&mut rec).tool = ToolId::new("acme.no_such_tool");
    let file = nd_export::tests::container_around(
        &content_key(&orig),
        &orig,
        &nd_export::tests::record_item(&rec),
    );
    leave_editor(&mut rt);
    add(&media, "fake:m", "m.jpg", file);
    import_and_open(&mut rt, "fake:m");
    let s = &rt.state;
    let opened = s.rec.as_ref().unwrap();
    assert_eq!(opened.source.id, content_key(&orig));
    assert_eq!(opened.stack, rec.stack);
    assert_eq!(s.engine.as_ref().unwrap().skipped(opened).len(), 1);
}

#[test]
fn undecodable_originals_open_the_plain_jpeg() {
    let media = FakeMedia::with(vec![]);
    let mut rt = app_on(media.clone(), None);
    let big = nd_export::tests::jpeg(1100, 1000, None);
    let originals = [
        ("fake:junk", b"not an image at all".to_vec()),
        ("fake:empty", Vec::new()),
        ("fake:big", big),
    ];
    for (uri, orig) in originals {
        if uri == "fake:big" {
            // 1.1 MP: over a 1 MP limit, while the 16×16 export itself is not.
            rt.state.engine.as_ref().unwrap().set_max_megapixels(1);
        }
        let rec = EditRecord::new(SourceRef {
            id: content_key(&orig),
            content_hash: 0,
        });
        let file = nd_export::tests::container_around(
            &content_key(&orig),
            &orig,
            &nd_export::tests::record_item(&rec),
        );
        opens_as_plain_jpeg(&mut rt, &media, uri, file);
    }
}
