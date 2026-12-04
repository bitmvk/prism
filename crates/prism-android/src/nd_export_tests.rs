//! Re-editable exports ([`crate::nd_export`]) end to end: exported from the editor, imported
//! into the library and opened again. A child of `library_tests`, for its fake media source.

use super::*;
use crate::nd_export::{self, Found};

/// Exports the open photo (non-destructively when `reeditable`) and returns the file.
fn export(rt: &mut Rt, reeditable: bool) -> Vec<u8> {
    rt.state.settings.reeditable_export = reeditable;
    rt.state.toast = None;
    tap(rt, "export");
    wait_for(rt, "the save dialog", |rt| rt.file_dialog().is_some());
    let target = FileHandle::from_bytes("out.jpg", Vec::new());
    rt.resolve_file_dialog_handle(Some(target.clone())).unwrap();
    settle(rt, "written", |s| toast_text(s).starts_with("Exported"));
    target.read_bytes().unwrap()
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
            record,
        } => {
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
    add(&media, "fake:r2", "r.tif", raw.clone());
    add(&media, "fake:x", "x.png", png(20, 20, 9));
    import_fresh(&mut rt, &["fake:r2", "fake:x"]);
    settle(&mut rt, "keyed", |s| {
        quiet(s) && s.lib.library.photos().iter().all(|p| p.key.is_some())
    });
    let r2 = photo_id(&rt.state, "fake:r2");
    assert_eq!(
        rt.state.lib.library.get(r2).unwrap().key,
        Some(content_key(&raw).0)
    );
    open_from_library(&mut rt, "fake:e");
    assert_eq!(rt.state.rec.as_ref().unwrap().source.id, content_key(&raw));
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, rec.stack);
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);

    // Once the raw is gone from the library, the export opens as the JPEG it is, saying so.
    delete_photo(&mut rt, "fake:r2");
    rt.state.toast = None;
    open_from_library(&mut rt, "fake:e");
    assert_eq!(rt.state.rec.as_ref().unwrap().source.id, content_key(&file));
    assert!(toast_text(&rt.state).contains("isn't in the library"));
    let _ = std::fs::remove_dir_all(&dir);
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
    assert_eq!(toast_text(&rt.state), "Exported out.jpg");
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
