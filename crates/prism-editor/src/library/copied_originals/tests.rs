use super::super::tests::pair;
use super::super::{
    COPIED_ORIGINALS_DIR, EDITS_DIR, LIBRARY_DIR, LIBRARY_FILE, OncePlaced, StartedOver, THUMBS_DIR,
};
use super::*;
use crate::document::ContentVersion;
use crate::jobs::AppWake;
use crate::open::content_key;
use prism_core::ToolId;
use prism_core::edit::{EditRecord, Instance, SourceRef, StackEntry};
use prism_core::params::ParamValue;
use prism_core::testing::temp_dir;
use prism_core::tool::{Blob, BlobData};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const EDITED: &[u8] = b"the bytes of an edited photo";
const UNEDITED: &[u8] = b"the bytes of a photo without edits";
const FROM_THE_GALLERY: &str = "content://media/7";

struct LostLibrary {
    app_dir: PathBuf,
    edited: EditRecord,
}

fn load(app_dir: &Path) -> Library {
    Library::load(Some(app_dir), &AppWake::default())
}

fn edited_record(bytes: &[u8]) -> EditRecord {
    let mut rec = EditRecord::new(SourceRef {
        id: content_key(bytes),
        content_hash: 7,
    });
    crate::app_tests::edit_behind_the_apps_back(&mut rec, |rec| {
        let tool = Instance::for_test(rec.alloc_id(), ToolId("not.installed".into()));
        let mask = rec.put_blob(Blob {
            width: 2,
            height: 1,
            channels: 1,
            data: BlobData::U8(vec![3, 9]),
        });
        let masked = Instance::for_test(rec.alloc_id(), ToolId("not.installed".into()))
            .with_saved_params(|p| p.set("mask", ParamValue::Blob(Some(mask))));
        rec.set_stack(vec![StackEntry::Tool(tool), StackEntry::Tool(masked)]);
    });
    rec
}

fn files_under(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => files.extend(files_under(&path)),
            false => drop(files.insert(path.clone(), std::fs::read(&path).unwrap())),
        }
    }
    files
}

fn shown(lib: &Library) -> Vec<(&str, bool)> {
    let photos = lib.photos_placed_or_held().iter();
    photos.map(|p| (p.name.as_str(), p.edited)).collect()
}

fn find_the_edits(lib: &mut Library) -> Vec<PhotoId> {
    let deadline = Instant::now() + Duration::from_secs(60);
    assert!(lib.edits_of_copies.wait_until_idle(deadline));
    lib.take_the_edits_of_copies_found()
}

impl LostLibrary {
    fn with_two_copies_and_a_photo_of_the_gallery(name: &str) -> Self {
        let app_dir = temp_dir(name);
        let edited = edited_record(EDITED);
        let mut lib = load(&app_dir);
        let picked = [("IMG-1.jpg", EDITED), ("shot.dng", UNEDITED)]
            .map(|(name, bytes)| rune::FileHandle::from_bytes(name, bytes.to_vec()));
        let copies = copy_originals(&lib.originals_dir().unwrap(), &picked).unwrap();
        let ids = lib.import(&copies, 5, OncePlaced::Nothing);
        lib.import(&[pair(FROM_THE_GALLERY)], 6, OncePlaced::Nothing);
        lib.note_opened(ids[0], &edited.source().id, true);
        lib.save_record(ids[0], &Arc::new(edited.clone()), ContentVersion::next());
        lib.flush();
        Self { app_dir, edited }
    }

    fn list(&self) -> PathBuf {
        self.app_dir.join(LIBRARY_DIR).join(LIBRARY_FILE)
    }

    fn everything_but_the_list(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = files_under(&self.app_dir);
        files.remove(&self.list());
        files
    }

    fn starts_over_with_the_copies_and_their_edits(&self) -> StartedOver {
        let kept = self.everything_but_the_list();
        let mut lib = load(&self.app_dir);
        let started_over = lib.started_over().cloned().expect("the user is told");
        assert_eq!(lib.take_warning(), None, "told once, not twice");
        assert_eq!(shown(&lib), [("IMG-1.jpg", false), ("shot.dng", false)]);
        let edited = lib.photos_placed_or_held()[0].id;
        assert_eq!(find_the_edits(&mut lib), [edited]);
        lib.flush();
        for start in ["first", "second", "third"] {
            assert_eq!(
                shown(&lib),
                [("IMG-1.jpg", true), ("shot.dng", false)],
                "{start} start"
            );
            let store = lib.store_for(edited);
            let saved = store.load_without_masks(&self.edited.source().id).unwrap();
            assert!(saved.is_some(), "the edit stays with its photo");
            let now = files_under(&self.app_dir);
            for (path, bytes) in &kept {
                assert_eq!(
                    now.get(path),
                    Some(bytes),
                    "{} is as it was",
                    path.display()
                );
            }
            lib = load(&self.app_dir);
            assert_eq!(lib.started_over(), None, "told only when it happens");
            assert_eq!(find_the_edits(&mut lib), [], "nothing is looked up twice");
            lib.flush();
        }
        started_over
    }
}

impl Drop for LostLibrary {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.app_dir);
    }
}

#[test]
fn a_lost_list_is_started_over_with_the_copied_originals_and_their_edits() {
    let library = LostLibrary::with_two_copies_and_a_photo_of_the_gallery("list-lost");
    std::fs::remove_file(library.list()).unwrap();
    assert_eq!(
        library.starts_over_with_the_copies_and_their_edits(),
        StartedOver {
            old_list_kept_as: None,
            copies_shown: 2
        }
    );
}

#[test]
fn a_damaged_list_is_kept_beside_the_new_one_that_shows_the_copied_originals() {
    for damage in [&b""[..], b"\0\0\0\0", b"[]", br#"{"version":2}"#] {
        let library = LostLibrary::with_two_copies_and_a_photo_of_the_gallery("list-damaged");
        std::fs::write(library.list(), damage).unwrap();
        let started_over = library.starts_over_with_the_copies_and_their_edits();
        assert_eq!(started_over.copies_shown, 2);
        let kept_as = library
            .list()
            .with_file_name(started_over.old_list_kept_as.unwrap());
        assert_eq!(std::fs::read(kept_as).unwrap(), damage);
    }
}

#[test]
fn a_partly_readable_list_shows_each_copied_original_once_and_is_kept_whole() {
    let library = LostLibrary::with_two_copies_and_a_photo_of_the_gallery("list-cut-short");
    let whole = std::fs::read(library.list()).unwrap();
    let readable_up_to_the_last_photo = &whole[..whole.len() * 3 / 4];
    std::fs::write(library.list(), readable_up_to_the_last_photo).unwrap();
    let started_over = library.starts_over_with_the_copies_and_their_edits();
    assert_eq!(started_over.copies_shown, 2);
    let kept_as = library
        .list()
        .with_file_name(started_over.old_list_kept_as.unwrap());
    assert_eq!(
        std::fs::read(kept_as).unwrap(),
        readable_up_to_the_last_photo
    );
}

#[test]
fn a_list_of_a_newer_version_starts_nothing_over_even_when_it_is_laid_out_differently() {
    for newer in [
        r#"{"version": 99, "next_id": 5, "photos": []}"#,
        r#"{"version": 99, "albums": {"photos": {"1": "copy:a.jpg"}}}"#,
    ] {
        let library = LostLibrary::with_two_copies_and_a_photo_of_the_gallery("list-newer");
        std::fs::write(library.list(), newer).unwrap();
        let before = files_under(&library.app_dir);
        let mut lib = load(&library.app_dir);
        assert_eq!(
            lib.take_warning().unwrap(),
            "Your library was saved by a newer Prism. Update the app to see it; until then nothing is kept."
        );
        assert_eq!(lib.started_over(), None);
        assert!(shown(&lib).is_empty());
        assert_eq!(find_the_edits(&mut lib), []);
        lib.save();
        lib.flush();
        assert_eq!(files_under(&library.app_dir), before);
    }
}

#[test]
fn a_first_start_has_nothing_to_tell() {
    let app_dir = temp_dir("list-of-a-first-start");
    let mut lib = load(&app_dir);
    assert_eq!(lib.started_over(), None);
    assert_eq!(lib.take_warning(), None);
    assert!(shown(&lib).is_empty());
    let _ = std::fs::remove_dir_all(&app_dir);
}

#[test]
fn a_first_import_that_was_cut_off_is_not_taken_for_a_lost_list() {
    let app_dir = temp_dir("first-import-cut-off");
    let first_start = load(&app_dir);
    first_start.flush();
    let picked = [rune::FileHandle::from_bytes("a.jpg", UNEDITED.to_vec())];
    copy_originals(&first_start.originals_dir().unwrap(), &picked).unwrap();
    let mut lib = load(&app_dir);
    assert_eq!(lib.started_over(), None);
    assert_eq!(lib.take_warning(), None);
    lib.flush();
    let _ = std::fs::remove_dir_all(&app_dir);
}

#[cfg(unix)]
#[test]
fn copied_originals_that_can_not_be_listed_are_shown_at_the_next_start_that_can() {
    use std::os::unix::fs::PermissionsExt;
    let library = LostLibrary::with_two_copies_and_a_photo_of_the_gallery("copies-unlisted");
    std::fs::remove_file(library.list()).unwrap();
    let originals = library.app_dir.join(LIBRARY_DIR).join(COPIED_ORIGINALS_DIR);
    let allow = |mode| std::fs::set_permissions(&originals, PermissionsExt::from_mode(mode));
    allow(0o000).unwrap();
    let mut lib = load(&library.app_dir);
    assert!(lib.take_warning().unwrap().starts_with(
        "Your library was missing, and the photos Prism keeps copies of couldn't be listed, so nothing new is kept: "
    ));
    lib.save();
    lib.flush();
    assert!(!library.list().exists());
    allow(0o700).unwrap();
    library.starts_over_with_the_copies_and_their_edits();
}

#[test]
fn a_copy_opened_before_its_edits_were_looked_up_keeps_what_opening_it_found() {
    let library = LostLibrary::with_two_copies_and_a_photo_of_the_gallery("opened-meanwhile");
    std::fs::remove_file(library.list()).unwrap();
    let mut lib = load(&library.app_dir);
    let id = lib.photos_placed_or_held()[0].id;
    let undone_since = false;
    lib.note_opened(id, &library.edited.source().id, undone_since);
    assert_eq!(find_the_edits(&mut lib), []);
    assert!(!lib.get(id).unwrap().edited);
    lib.flush();
}

#[test]
fn copies_are_listed_newest_import_first_in_the_order_they_were_picked() {
    let dir = temp_dir("copies-listed");
    for (file, bytes) in [
        ("3b9aca00-0-1-second-of-the-old.jpg", "b"),
        ("3b9aca00-0-0-first-of-the-old.jpg", "a"),
        ("77359400-10-0-new.jpg", "c"),
        ("77359400-9-0-new.jpg", "d"),
        ("77359401-0-0-empty.jpg", ""),
        (".77359401-0-0-cut-off.jpg.part", "f"),
    ] {
        std::fs::write(dir.join(file), bytes).unwrap();
    }
    let renamed = dir.join("renamed by hand.jpg");
    std::fs::write(&renamed, "e").unwrap();
    let file = std::fs::File::options().write(true).open(&renamed).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(9))
        .unwrap();
    let photos = listed_again(&dir, PhotoId(4)).unwrap();
    let listed: Vec<_> = photos
        .iter()
        .map(|p| (p.id.0, &*p.uri, &*p.name, p.added))
        .collect();
    assert_eq!(
        listed,
        [
            (4, "copy:renamed by hand.jpg", "renamed by hand.jpg", 9),
            (5, "copy:77359400-10-0-new.jpg", "new.jpg", 2),
            (6, "copy:77359400-9-0-new.jpg", "new.jpg", 2),
            (
                7,
                "copy:3b9aca00-0-0-first-of-the-old.jpg",
                "first-of-the-old.jpg",
                1
            ),
            (
                8,
                "copy:3b9aca00-0-1-second-of-the-old.jpg",
                "second-of-the-old.jpg",
                1
            ),
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn starting_over_deletes_no_edit_and_no_thumbnail_of_photos_not_shown_again() {
    let library = LostLibrary::with_two_copies_and_a_photo_of_the_gallery("others-kept");
    let lib_dir = library.app_dir.join(LIBRARY_DIR);
    let edit_of_a_gallery_photo = lib_dir.join(EDITS_DIR).join("00000000000000aa.json");
    let its_thumb = lib_dir.join(THUMBS_DIR).join("3-512.jpg");
    std::fs::create_dir_all(its_thumb.parent().unwrap()).unwrap();
    for file in [&edit_of_a_gallery_photo, &its_thumb] {
        std::fs::write(file, "kept").unwrap();
    }
    std::fs::remove_file(library.list()).unwrap();
    let mut lib = load(&library.app_dir);
    assert!(
        lib.photos_placed_or_held()
            .iter()
            .all(|p| p.id > PhotoId(3))
    );
    find_the_edits(&mut lib);
    lib.flush();
    assert!(edit_of_a_gallery_photo.exists() && its_thumb.exists());
    load(&library.app_dir).flush();
    assert!(edit_of_a_gallery_photo.exists());
    assert!(
        !its_thumb.exists(),
        "a thumbnail of no photo is swept at a later start, since it can be made again"
    );
}

#[test]
fn an_edit_outlives_the_removal_of_one_of_two_copies_of_its_photo() {
    let library = LostLibrary::with_two_copies_and_a_photo_of_the_gallery("imported-again");
    std::fs::remove_file(library.list()).unwrap();
    let mut lib = load(&library.app_dir);
    let shown_again = lib.photos_placed_or_held()[0].id;
    assert_eq!(find_the_edits(&mut lib), [shown_again]);
    let picked = [rune::FileHandle::from_bytes("IMG-1.jpg", EDITED.to_vec())];
    let copies = copy_originals(&lib.originals_dir().unwrap(), &picked).unwrap();
    let imported_again = lib.import(&copies, 9, OncePlaced::Nothing);
    assert_eq!(find_the_edits(&mut lib), imported_again);
    lib.remove_many(&[shown_again]);
    lib.flush();
    let saved = lib.store_for(imported_again[0]);
    let saved = saved.load(&library.edited.source().id).unwrap();
    assert!(saved.is_some(), "the edit and its mask are still there");
}

#[cfg(unix)]
#[test]
fn one_copy_that_can_not_be_examined_hides_no_other() {
    let dir = temp_dir("copies-with-a-dangling-link");
    std::os::unix::fs::symlink(dir.join("gone"), dir.join("3b9aca00-0-0-link.jpg")).unwrap();
    std::fs::write(dir.join("3b9aca00-0-1-here.jpg"), "a").unwrap();
    let photos = listed_again(&dir, PhotoId(1)).unwrap();
    assert_eq!(
        photos.iter().map(|p| &*p.name).collect::<Vec<_>>(),
        ["here.jpg"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_import_that_fails_leaves_no_copy_and_no_part_of_one() {
    let dir = temp_dir("copy-fails");
    let picked = [
        rune::FileHandle::from_bytes("a.jpg", b"whole".to_vec()),
        rune::FileHandle::from_bytes("b.jpg", Vec::new()),
    ];
    assert_eq!(copy_originals(&dir, &picked).unwrap_err(), "b.jpg is empty");
    assert!(files_under(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
