use super::*;
use crate::document::ContentVersion;
use crate::library::tests::temp_dir;
use crate::library::{Library, OncePlaced, PhotoId, WriterJob, Written};
use crate::test_seam::on;
use prism_core::ToolId;
use prism_core::edit::Instance;
use prism_core::params::ParamValue;
use std::collections::BTreeSet;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::sync::{Arc, Mutex};

const PHOTO: &str = "photo-a";
const OTHER_PHOTO: &str = "photo-b";

fn engine() -> Engine {
    crate::app_tests::engine_with(Vec::new())
}

fn ai_mask(seed: u8) -> Blob {
    Blob {
        width: 64,
        height: 48,
        channels: 1,
        data: BlobData::U8((0..64 * 48).map(|i| (i as u8).wrapping_mul(seed)).collect()),
    }
}

fn lut() -> Blob {
    Blob {
        width: 3,
        height: 1,
        channels: 1,
        data: BlobData::F32(vec![-0.1, 1.0 / 3.0, f32::MAX]),
    }
}

fn key(photo: &str) -> SourceId {
    SourceId(photo.into())
}

fn record_with(photo: &str, amount: f32, masks: &[Blob]) -> EditRecord {
    let mut rec = EditRecord::new(SourceRef {
        id: key(photo),
        content_hash: 7,
    });
    crate::app_tests::edit_behind_the_apps_back(&mut rec, |rec| {
        let mut stack = vec![StackEntry::Tool(
            Instance::for_test(rec.alloc_id(), ToolId("not.installed".into()))
                .with_saved_params(|p| p.set("amount", ParamValue::Float(amount))),
        )];
        for mask in masks {
            let name = rec.put_blob(mask.clone());
            stack.push(StackEntry::Tool(
                Instance::for_test(rec.alloc_id(), ToolId("not.installed".into()))
                    .with_saved_params(|p| p.set("mask", ParamValue::Blob(Some(name)))),
            ));
        }
        rec.set_stack(stack);
    });
    assert_eq!(rec.blobs().len(), masks.len());
    rec
}

fn edits_dir(app_dir: &Path) -> PathBuf {
    app_dir.join("library").join("edits")
}

fn record_file(app_dir: &Path, photo: &str) -> PathBuf {
    let dir = edits_dir(app_dir);
    CatalogStore { dir }.path_for(&key(photo))
}

fn mask_file_of(app_dir: &Path, photo: &str, mask: &Blob) -> PathBuf {
    mask_file(
        &masks_dir_of(&record_file(app_dir, photo)),
        &mask.content_ref(),
    )
}

fn load(app_dir: &Path) -> Library {
    Library::load(Some(app_dir), &crate::jobs::AppWake::default())
}

fn library_of(app_dir: &Path, photos: &[&str]) -> (Library, Vec<PhotoId>) {
    let mut lib = load(app_dir);
    let uris: Vec<(String, String)> = photos
        .iter()
        .enumerate()
        .map(|(i, photo)| (format!("uri:{i}"), format!("{photo}.jpg")))
        .collect();
    let ids = lib.import(&uris, 0, OncePlaced::Nothing);
    for (id, photo) in ids.iter().zip(photos) {
        lib.note_opened(*id, &key(photo), true);
    }
    lib.flush();
    (lib, ids)
}

fn save(lib: &Library, id: PhotoId, rec: &EditRecord) -> Vec<(WriterJob, Result<Written, String>)> {
    lib.save_record(id, &Arc::new(rec.clone()), ContentVersion::next());
    lib.flush()
}

fn reopened(eng: &Engine, app_dir: &Path, photo: &str) -> Result<Option<EditRecord>, String> {
    let files = EditFiles::in_dir(edits_dir(app_dir));
    let saved = files.read(&key(photo)).map_err(|e| e.to_string())?;
    saved
        .map(|saved| saved.admit(eng).map_err(|e| e.to_string()))
        .transpose()
}

fn write_as_earlier_versions_did(app_dir: &Path, photo: &str, rec: &EditRecord) -> Vec<u8> {
    let bytes = serde_json::to_vec_pretty(rec).unwrap();
    std::fs::create_dir_all(edits_dir(app_dir)).unwrap();
    std::fs::write(record_file(app_dir, photo), &bytes).unwrap();
    bytes
}

fn files_in(dir: &Path) -> BTreeSet<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return BTreeSet::new();
    };
    entries
        .map(|e| e.unwrap().path())
        .flat_map(|path| match path.is_dir() {
            true => files_in(&path),
            false => BTreeSet::from([path]),
        })
        .collect()
}

fn copy_of(dir: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        match from.is_dir() {
            true => copy_of(&from, &to),
            false => drop(std::fs::copy(&from, &to).unwrap()),
        }
    }
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn failed(done: &[(WriterJob, Result<Written, String>)]) -> bool {
    done.iter()
        .any(|(_, r)| matches!(r, Ok(Written::RecordWriteFailed { .. })))
}

fn retry(lib: &mut Library) {
    lib.write_the_held_records_now();
    lib.flush();
}

#[test]
fn a_mask_is_written_once_and_a_later_save_writes_only_the_small_record() {
    let (eng, dir) = (engine(), temp_dir("mask-once"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    let masks = [ai_mask(3), lut()];
    save(&lib, ids[0], &record_with(PHOTO, 0.1, &masks));
    let inodes = || {
        masks.each_ref().map(|m| {
            std::fs::metadata(mask_file_of(&dir, PHOTO, m))
                .unwrap()
                .ino()
        })
    };
    let written_at_first = inodes();
    let edited = record_with(PHOTO, 0.2, &masks);
    save(&lib, ids[0], &edited);
    assert_eq!(inodes(), written_at_first, "the mask files are left alone");
    let record_bytes = std::fs::metadata(record_file(&dir, PHOTO)).unwrap().len();
    assert!(
        (record_bytes as usize) < ai_mask(3).data.len(),
        "the record holds no mask: {record_bytes} bytes"
    );
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(edited)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_whose_masks_are_in_files_keeps_every_field_the_record_saves() {
    let rec = record_with(PHOTO, 0.5, &[ai_mask(3), lut()]);
    let names: Vec<&BlobRef> = rec.blobs().iter().map(|(name, _)| name).collect();
    let mut in_files: Value = serde_json::from_slice(&record_bytes(&rec, &names).unwrap()).unwrap();
    let mut whole: Value = serde_json::from_slice(&serde_json::to_vec(&rec).unwrap()).unwrap();
    assert_eq!(
        in_files["masks_in_files"].as_array().unwrap().len(),
        whole["blobs"].as_object().unwrap().len()
    );
    for (json, own_fields) in [
        (&mut in_files, ["format_version", "masks_in_files"]),
        (&mut whole, ["format_version", "blobs"]),
    ] {
        for field in own_fields {
            json.as_object_mut().unwrap().remove(field).unwrap();
        }
    }
    assert_eq!(in_files, whole);
}

#[test]
fn a_record_without_masks_is_saved_as_every_earlier_version_reads_it() {
    let dir = temp_dir("no-masks");
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    let rec = record_with(PHOTO, 0.5, &[]);
    save(&lib, ids[0], &rec);
    assert_eq!(
        std::fs::read(record_file(&dir, PHOTO)).unwrap(),
        serde_json::to_vec(&rec).unwrap()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_older_prism_refuses_a_record_whose_masks_are_in_files_as_saved_by_a_newer_one() {
    let (eng, dir) = (engine(), temp_dir("older-prism"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    save(&lib, ids[0], &record_with(PHOTO, 0.5, &[ai_mask(3)]));
    let as_an_older_prism_reads_it = EditStore::load(
        &CatalogStore {
            dir: edits_dir(&dir),
        },
        &key(PHOTO),
    );
    let why = eng
        .admit(as_an_older_prism_reads_it.unwrap().unwrap())
        .unwrap_err()
        .to_string();
    assert!(why.contains("by a newer app"), "{why}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_from_a_newer_prism_is_refused_with_the_version_it_was_saved_in() {
    let (eng, dir) = (engine(), temp_dir("newer-prism"));
    std::fs::create_dir_all(edits_dir(&dir)).unwrap();
    for newer in [
        FORMAT_VERSION + 1,
        ADDED_TO_THE_FORMAT_VERSION_OF_A_RECORD_WITH_MASKS_IN_FILES + FORMAT_VERSION + 1,
        2 * ADDED_TO_THE_FORMAT_VERSION_OF_A_RECORD_WITH_MASKS_IN_FILES + FORMAT_VERSION,
    ] {
        let json = serde_json::json!({ "format_version": newer });
        std::fs::write(record_file(&dir, PHOTO), json.to_string()).unwrap();
        let why = reopened(&eng, &dir, PHOTO).unwrap_err();
        assert!(
            why.contains(&format!("format {newer} by a newer app")),
            "{why}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_saved_with_its_masks_inside_opens_as_before_and_moves_only_when_it_is_saved_again() {
    let (eng, dir) = (engine(), temp_dir("masks-inside"));
    drop(library_of(&dir, &[PHOTO]));
    let old = record_with(PHOTO, 0.5, &[ai_mask(3), lut()]);
    let old_bytes = write_as_earlier_versions_did(&dir, PHOTO, &old);

    let lib = load(&dir);
    lib.flush();
    assert_eq!(
        files_in(&edits_dir(&dir)),
        BTreeSet::from([record_file(&dir, PHOTO)]),
        "starting the app moves nothing"
    );
    assert_eq!(std::fs::read(record_file(&dir, PHOTO)).unwrap(), old_bytes);
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(old)));

    let edited = record_with(PHOTO, 0.6, &[ai_mask(3), lut()]);
    save(&lib, lib.photos_placed_or_held()[0].id, &edited);
    assert!(mask_file_of(&dir, PHOTO, &ai_mask(3)).is_file());
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(edited)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_that_names_a_mask_by_hand_keeps_it_inside() {
    let (eng, dir) = (engine(), temp_dir("named-by-hand"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    let mask = ai_mask(3);
    let by_content = record_with(PHOTO, 0.5, std::slice::from_ref(&mask));
    let by_hand = serde_json::to_string(&by_content)
        .unwrap()
        .replace(&mask.content_ref().0, "named-by-hand");
    let rec = eng
        .admit(SavedRecord::from_json(by_hand.as_bytes()).unwrap())
        .unwrap();
    save(&lib, ids[0], &rec);
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(rec)));
    let _ = std::fs::remove_dir_all(&dir);
}

enum Change {
    Saves(EditRecord),
    RemovesThePhoto,
}

#[test]
fn a_crash_between_any_two_steps_leaves_the_edit_as_it_was_before_or_after() {
    let eng = engine();
    let (one, other) = (ai_mask(3), ai_mask(5));
    let masked = |amount, masks: &[&Blob]| {
        let masks: Vec<Blob> = masks.iter().map(|m| Blob::clone(m)).collect();
        record_with(PHOTO, amount, &masks)
    };
    let cases = [
        (
            "first save",
            None,
            Change::Saves(masked(0.2, &[&one, &other])),
            3,
        ),
        (
            "slider",
            Some(masked(0.1, &[&one])),
            Change::Saves(masked(0.2, &[&one])),
            1,
        ),
        (
            "rebake",
            Some(masked(0.1, &[&one])),
            Change::Saves(masked(0.1, &[&other])),
            3,
        ),
        (
            "drop",
            Some(masked(0.1, &[&one, &other])),
            Change::Saves(masked(0.1, &[])),
            3,
        ),
        (
            "remove",
            Some(masked(0.1, &[&one, &other])),
            Change::RemovesThePhoto,
            3,
        ),
    ];
    for (what, before, change, steps) in cases {
        for before_was_saved_by_an_earlier_version in [false, true] {
            let dir = temp_dir("crash");
            let (mut lib, ids) = library_of(&dir, &[PHOTO]);
            match &before {
                Some(before) if before_was_saved_by_an_earlier_version => {
                    write_as_earlier_versions_did(&dir, PHOTO, before);
                }
                Some(before) => drop(save(&lib, ids[0], before)),
                None => {}
            }
            let crashed = temp_dir("crashed");
            let left_behind: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
            on(At::AnEditFileChanged, {
                let (dir, crashed, left_behind) =
                    (dir.clone(), crashed.clone(), left_behind.clone());
                move || {
                    let mut left_behind = left_behind.lock().unwrap();
                    let to = crashed.join(left_behind.len().to_string());
                    copy_of(&dir, &to);
                    left_behind.push(to);
                }
            });
            let after = match &change {
                Change::Saves(rec) => {
                    save(&lib, ids[0], rec);
                    Some(rec.clone())
                }
                Change::RemovesThePhoto => {
                    lib.remove(ids[0]);
                    lib.flush();
                    None
                }
            };
            on(At::AnEditFileChanged, || ());
            let left_behind = std::mem::take(&mut *left_behind.lock().unwrap());
            if !before_was_saved_by_an_earlier_version {
                assert_eq!(left_behind.len(), steps, "{what}");
            }
            for (step, dir) in left_behind.iter().enumerate() {
                for the_app_started_again in [false, true] {
                    if the_app_started_again {
                        load(dir).flush();
                    }
                    let opened = reopened(&eng, dir, PHOTO)
                        .unwrap_or_else(|why| panic!("{what}, step {step}: {why}"));
                    assert!(
                        opened == before || opened == after,
                        "{what}, step {step}: neither the edit before nor the one after"
                    );
                }
            }
            assert_eq!(reopened(&eng, &dir, PHOTO), Ok(after), "{what}");
            for dir in [dir, crashed] {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }
}

#[test]
fn a_save_cut_short_inside_a_mask_file_is_cleaned_up_by_the_next_save() {
    let (eng, dir) = (engine(), temp_dir("cut-short"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    let rec = record_with(PHOTO, 0.5, &[ai_mask(3)]);
    let masks_dir = masks_dir_of(&record_file(&dir, PHOTO));
    std::fs::create_dir_all(&masks_dir).unwrap();
    std::fs::write(masks_dir.join(".half.mask.1-1.tmp"), b"half").unwrap();
    save(&lib, ids[0], &rec);
    assert_eq!(
        files_in(&masks_dir),
        BTreeSet::from([mask_file_of(&dir, PHOTO, &ai_mask(3))])
    );
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(rec)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn masks_of_a_record_that_never_landed_or_is_gone_are_deleted_at_the_next_start() {
    let (eng, dir) = (engine(), temp_dir("stray-masks"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    let rec = record_with(PHOTO, 0.5, &[ai_mask(3)]);
    save(&lib, ids[0], &rec);
    let of_no_record = masks_dir_of(&record_file(&dir, OTHER_PHOTO));
    copy_of(&masks_dir_of(&record_file(&dir, PHOTO)), &of_no_record);
    load(&dir).flush();
    assert!(!of_no_record.exists());
    assert_eq!(
        reopened(&eng, &dir, PHOTO),
        Ok(Some(rec)),
        "the others stay"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_write_that_fails_at_any_step_is_reported_and_loses_neither_the_saved_edit_nor_the_new_one() {
    type Obstruct = fn(&Path);
    type LetThrough = fn(&Path);
    let obstacles: [(&str, Obstruct, LetThrough); 3] = [
        (
            "the masks folder takes no file",
            |dir| set_mode(&masks_dir_of(&record_file(dir, PHOTO)), 0o555),
            |dir| set_mode(&masks_dir_of(&record_file(dir, PHOTO)), 0o755),
        ),
        (
            "the new mask cannot take its name",
            |dir| {
                std::fs::create_dir_all(mask_file_of(dir, PHOTO, &ai_mask(5)).join("in")).unwrap()
            },
            |dir| std::fs::remove_dir_all(mask_file_of(dir, PHOTO, &ai_mask(5))).unwrap(),
        ),
        (
            "the record cannot be written",
            |dir| set_mode(&edits_dir(dir), 0o555),
            |dir| set_mode(&edits_dir(dir), 0o755),
        ),
    ];
    let eng = engine();
    for (what, obstruct, let_through) in obstacles {
        let dir = temp_dir("failing-write");
        let (mut lib, ids) = library_of(&dir, &[PHOTO]);
        let before = record_with(PHOTO, 0.1, &[ai_mask(3)]);
        save(&lib, ids[0], &before);
        obstruct(&dir);
        let after = record_with(PHOTO, 0.2, &[ai_mask(5)]);
        assert!(
            failed(&save(&lib, ids[0], &after)),
            "{what}: it is reported"
        );
        assert_eq!(
            reopened(&eng, &dir, PHOTO),
            Ok(Some(before)),
            "{what}: the saved edit still opens"
        );
        let held = lib.store().load(&key(PHOTO)).unwrap().unwrap();
        assert_eq!(
            held.admit(&eng).unwrap(),
            after,
            "{what}: the new one is held"
        );
        let_through(&dir);
        retry(&mut lib);
        assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(after)), "{what}");
        assert_eq!(
            files_in(&edits_dir(&dir)).len(),
            2,
            "{what}: nothing is left over"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn an_old_mask_that_cannot_be_deleted_fails_no_save_and_goes_with_the_next_one() {
    let (eng, dir) = (engine(), temp_dir("undeletable"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    save(
        &lib,
        ids[0],
        &record_with(PHOTO, 0.1, &[ai_mask(3), ai_mask(5)]),
    );
    let masks_dir = masks_dir_of(&record_file(&dir, PHOTO));
    set_mode(&masks_dir, 0o555);
    let after = record_with(PHOTO, 0.2, &[ai_mask(5)]);
    assert!(!failed(&save(&lib, ids[0], &after)));
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(after.clone())));
    assert_eq!(files_in(&masks_dir).len(), 2);
    set_mode(&masks_dir, 0o755);
    save(&lib, ids[0], &after);
    assert_eq!(files_in(&masks_dir).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_removal_that_cannot_delete_its_masks_is_reported_and_finishes_on_a_retry() {
    let dir = temp_dir("removal-fails");
    let (mut lib, ids) = library_of(&dir, &[PHOTO]);
    save(&lib, ids[0], &record_with(PHOTO, 0.1, &[ai_mask(3)]));
    let masks_dir = masks_dir_of(&record_file(&dir, PHOTO));
    set_mode(&masks_dir, 0o555);
    lib.remove(ids[0]);
    let done = lib.flush();
    assert!(
        done.iter()
            .any(|(_, r)| matches!(r, Ok(Written::RecordRemovalFailed { .. }))),
        "{done:?}"
    );
    set_mode(&masks_dir, 0o755);
    retry(&mut lib);
    assert!(!masks_dir.exists());
    assert!(!lib.holds_removals());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_photos_using_one_mask_each_keep_it_when_the_other_drops_it_or_is_removed() {
    let (eng, dir) = (engine(), temp_dir("one-mask-two-photos"));
    let (mut lib, ids) = library_of(&dir, &[PHOTO, OTHER_PHOTO]);
    let shared = [ai_mask(3)];
    save(&lib, ids[0], &record_with(PHOTO, 0.1, &shared));
    let others = record_with(OTHER_PHOTO, 0.1, &shared);
    save(&lib, ids[1], &others);
    save(&lib, ids[0], &record_with(PHOTO, 0.1, &[]));
    assert!(!mask_file_of(&dir, PHOTO, &shared[0]).exists());
    assert_eq!(reopened(&eng, &dir, OTHER_PHOTO), Ok(Some(others.clone())));
    save(&lib, ids[0], &record_with(PHOTO, 0.1, &shared));
    lib.remove(ids[0]);
    lib.flush();
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(None));
    assert_eq!(reopened(&eng, &dir, OTHER_PHOTO), Ok(Some(others)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn identical_photos_keep_the_masks_of_their_one_record_until_the_last_is_removed() {
    let (eng, dir) = (engine(), temp_dir("identical-photos"));
    let (mut lib, ids) = library_of(&dir, &[PHOTO, PHOTO]);
    let rec = record_with(PHOTO, 0.1, &[ai_mask(3)]);
    save(&lib, ids[0], &rec);
    lib.remove(ids[0]);
    lib.flush();
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(rec)));
    lib.remove(ids[1]);
    lib.flush();
    assert_eq!(files_in(&edits_dir(&dir)), BTreeSet::new());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn removals_resets_and_pastes_made_while_saves_are_queued_leave_each_record_its_masks() {
    let (eng, dir) = (engine(), temp_dir("queued"));
    let (mut lib, ids) = library_of(&dir, &["removed", "reset", "pasted-onto"]);
    let photos = ["removed", "reset", "pasted-onto"];
    for (id, photo) in ids.iter().zip(photos) {
        save(&lib, *id, &record_with(photo, 0.1, &[ai_mask(3)]));
    }
    let release = lib.hold_the_writer_until_dropped();
    let queue = |lib: &Library, id: PhotoId, rec: &EditRecord| {
        lib.save_record(id, &Arc::new(rec.clone()), ContentVersion::next())
    };
    queue(&lib, ids[0], &record_with("removed", 0.2, &[ai_mask(3)]));
    lib.remove(ids[0]);
    queue(&lib, ids[1], &record_with("reset", 0.2, &[ai_mask(3)]));
    lib.reset_edits(ids[1]);
    let edited_after_the_reset = record_with("reset", 0.3, &[ai_mask(3)]);
    lib.note_opened(ids[1], &key("reset"), true);
    queue(&lib, ids[1], &edited_after_the_reset);
    queue(&lib, ids[2], &record_with("pasted-onto", 0.2, &[]));
    let pasted = record_with("pasted-onto", 0.1, &[lut()]);
    queue(&lib, ids[2], &pasted);
    drop(release);
    lib.flush();
    assert_eq!(reopened(&eng, &dir, "removed"), Ok(None));
    assert_eq!(
        reopened(&eng, &dir, "reset"),
        Ok(Some(edited_after_the_reset))
    );
    assert_eq!(reopened(&eng, &dir, "pasted-onto"), Ok(Some(pasted)));
    assert_eq!(
        files_in(&edits_dir(&dir)).len(),
        4,
        "two records with one mask each"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_or_damaged_mask_file_is_reported_and_the_edit_still_in_memory_writes_it_again() {
    type Damage = fn(&Path);
    let damages: [(&str, Damage); 5] = [
        ("missing", |f| std::fs::remove_file(f).unwrap()),
        ("damaged", |f| std::fs::write(f, b"").unwrap()),
        ("damaged", |f| {
            let bytes = std::fs::read(f).unwrap();
            std::fs::write(f, &bytes[..bytes.len() / 2]).unwrap()
        }),
        ("damaged", |f| {
            let mut bytes = std::fs::read(f).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            std::fs::write(f, bytes).unwrap()
        }),
        ("damaged", |f| {
            let mut bytes = std::fs::read(f).unwrap();
            bytes[MASK_HEADER_BYTES - 1] = u8::MAX;
            std::fs::write(f, bytes).unwrap()
        }),
    ];
    let (eng, dir) = (engine(), temp_dir("damaged"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    for mask in [ai_mask(3), lut()] {
        let file = mask_file_of(&dir, PHOTO, &mask);
        let rec = record_with(PHOTO, 0.1, &[mask]);
        for (what, damage) in damages {
            save(&lib, ids[0], &rec);
            assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(rec.clone())));
            damage(&file);
            let why = reopened(&eng, &dir, PHOTO).unwrap_err();
            assert!(
                why.starts_with("edit record: ") && why.ends_with(&format!("is {what}")),
                "{why}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_that_does_not_say_which_masks_it_needs_is_refused() {
    let (eng, dir) = (engine(), temp_dir("no-list"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    save(&lib, ids[0], &record_with(PHOTO, 0.5, &[ai_mask(3)]));
    let file = record_file(&dir, PHOTO);
    let mut json: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("masks_in_files");
    std::fs::write(&file, json.to_string()).unwrap();
    assert!(reopened(&eng, &dir, PHOTO).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_a_photo_while_its_masks_are_replaced_always_finds_a_whole_edit() {
    let (eng, dir) = (engine(), temp_dir("open-while-saving"));
    let files = EditFiles::in_dir(edits_dir(&dir));
    let versions = [3, 5].map(|seed| record_with(PHOTO, 0.1, &[ai_mask(seed)]));
    files.write(&key(PHOTO), &versions[0]).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for save in 0..100 {
                files.write(&key(PHOTO), &versions[save % 2]).unwrap();
            }
        });
        for _ in 0..200 {
            let saved = files.read(&key(PHOTO)).unwrap().unwrap();
            assert!(versions.contains(&saved.admit(&eng).unwrap()));
        }
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_check_of_the_tools_alone_reads_no_mask_file() {
    let (eng, dir) = (engine(), temp_dir("tools-alone"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    let rec = record_with(PHOTO, 0.5, &[ai_mask(3)]);
    save(&lib, ids[0], &rec);
    std::fs::remove_file(mask_file_of(&dir, PHOTO, &ai_mask(3))).unwrap();
    let store = lib.store_for(ids[0]);
    assert!(store.load(&key(PHOTO)).is_err());
    let without_masks = store.load_without_masks(&key(PHOTO)).unwrap().unwrap();
    assert_eq!(
        eng.skipped(&eng.admit(without_masks).unwrap()),
        eng.skipped(&rec)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
