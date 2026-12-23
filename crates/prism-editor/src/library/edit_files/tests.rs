use super::*;
use crate::document::ContentVersion;
use crate::library::tests::temp_dir;
use crate::library::{Library, OncePlaced, PhotoId, WriterJob, Written};
use crate::test_seam::on;
use prism_core::ToolId;
use prism_core::edit::Instance;
use prism_core::params::ParamValue;
use prism_core::tool::BlobData;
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
    MASK_FILE.file(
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
        .filter(|path| !path.ends_with(LOCK_FILE))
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
    let mut rec = record_with(PHOTO, 0.5, &[ai_mask(3), lut()]);
    let no_tools = prism_core::Registry::new(prism_core::DeviceLimits::DESKTOP);
    rec.edit(&no_tools, |rec| {
        rec.take_snapshot("Before".into(), prism_core::edit::UnixSeconds(1))
    });
    let names: Vec<BlobRef> = rec.blobs().iter().map(|(name, _)| name.clone()).collect();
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

#[test]
fn a_crash_between_any_two_steps_leaves_the_edit_as_it_was_before_or_after() {
    let eng = engine();
    let (one, other) = (ai_mask(3), ai_mask(5));
    let masked = |amount, masks: &[&Blob]| {
        let masks: Vec<Blob> = masks.iter().copied().cloned().collect();
        record_with(PHOTO, amount, &masks)
    };
    let cases = [
        ("first save", None, Some(masked(0.2, &[&one, &other])), 3),
        (
            "slider",
            Some(masked(0.1, &[&one])),
            Some(masked(0.2, &[&one])),
            1,
        ),
        (
            "rebake",
            Some(masked(0.1, &[&one])),
            Some(masked(0.1, &[&other])),
            3,
        ),
        (
            "drop",
            Some(masked(0.1, &[&one, &other])),
            Some(masked(0.1, &[])),
            3,
        ),
        ("remove", Some(masked(0.1, &[&one, &other])), None, 3),
    ];
    for (what, before, after, steps) in cases {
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
            match &after {
                Some(rec) => drop(save(&lib, ids[0], rec)),
                None => {
                    lib.remove(ids[0]);
                    lib.flush();
                }
            }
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
            assert_eq!(reopened(&eng, &dir, PHOTO), Ok(after.clone()), "{what}");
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
    let damages: [(&str, Damage); 6] = [
        ("damaged", |f| {
            let mut bytes = std::fs::read(f).unwrap();
            bytes.push(0);
            std::fs::write(f, bytes).unwrap()
        }),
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
            bytes[crate::blob_files::HEADER_BYTES - 1] = u8::MAX;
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

fn rewrite_record(app_dir: &Path, change: impl FnOnce(&mut Value)) {
    let file = record_file(app_dir, PHOTO);
    let mut json: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    change(&mut json);
    std::fs::write(&file, json.to_string()).unwrap();
}

#[test]
fn a_record_that_names_no_mask_or_something_else_than_a_mask_is_refused_and_keeps_its_masks() {
    let (eng, dir) = (engine(), temp_dir("bad-names"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    let hash = ai_mask(3).content_ref().0;
    for bad in [
        Value::Null,
        serde_json::json!([]),
        serde_json::json!([hash, ""]),
        serde_json::json!([format!("../{hash}")]),
        serde_json::json!([format!("{hash}0")]),
        serde_json::json!([hash
            .to_uppercase()
            .replace(|c: char| c.is_ascii_digit(), "A")]),
    ] {
        save(&lib, ids[0], &record_with(PHOTO, 0.5, &[ai_mask(3)]));
        rewrite_record(&dir, |json| json["masks_in_files"] = bad.clone());
        let files = EditFiles::in_dir(edits_dir(&dir));
        assert!(reopened(&eng, &dir, PHOTO).is_err(), "{bad}");
        assert!(files.read_without_masks(&key(PHOTO)).is_err(), "{bad}");
        let record = record_file(&dir, PHOTO);
        files.delete_masks_no_longer_needed(&record, &[]).unwrap();
        assert!(mask_file_of(&dir, PHOTO, &ai_mask(3)).exists(), "{bad}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_of_an_older_format_is_migrated_with_the_masks_in_its_files_put_back_inside() {
    let (eng, dir) = (engine(), temp_dir("older-format"));
    let (lib, ids) = library_of(&dir, &[PHOTO]);
    let rec = record_with(PHOTO, 0.5, &[ai_mask(3), lut()]);
    save(&lib, ids[0], &rec);
    let files = EditFiles::in_dir(edits_dir(&dir));
    let current = files.read(&key(PHOTO)).unwrap().unwrap();
    assert_eq!(current.masks.len(), 2, "the current format hands them over");
    let format_whose_migration_reads_the_masks = 5;
    for older in [format_whose_migration_reads_the_masks, FORMAT_VERSION - 1] {
        rewrite_record(&dir, |json| {
            json["format_version"] =
                (older + ADDED_TO_THE_FORMAT_VERSION_OF_A_RECORD_WITH_MASKS_IN_FILES).into()
        });
        let mut with_masks_inside = serde_json::to_value(&rec).unwrap();
        with_masks_inside["format_version"] = older.into();
        let migrated = eng
            .admit(SavedRecord::from_value(with_masks_inside))
            .unwrap();
        assert_eq!(migrated.blobs().len(), 2);
        let whole = files.read(&key(PHOTO)).unwrap().unwrap();
        assert!(whole.masks.is_empty(), "format {older}: they are inside");
        assert_eq!(whole.admit(&eng).unwrap(), migrated, "format {older}");
        let for_a_check = files.read_without_masks(&key(PHOTO)).unwrap().unwrap();
        assert_eq!(eng.admit(for_a_check).unwrap(), migrated, "format {older}");
    }
    std::fs::remove_file(mask_file_of(&dir, PHOTO, &lut())).unwrap();
    assert!(files.read_without_masks(&key(PHOTO)).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn masks_put_back_inside_have_the_layout_records_have_held_them_in() {
    let mask = |data| Blob {
        width: 2,
        height: 1,
        channels: 1,
        data,
    };
    let (ints, floats) = (
        mask(BlobData::U8(vec![0, 255])),
        mask(BlobData::F32(vec![0.5, 2.0])),
    );
    let expected = serde_json::json!({
        ints.content_ref().0: { "width": 2, "height": 1, "channels": 1, "data": "AP8=" },
        floats.content_ref().0: { "width": 2, "height": 1, "channels": 1, "data": [0.5, 2.0] },
    });
    assert_eq!(inside_a_record(vec![ints, floats]).unwrap(), expected);
}

const LONG_ENOUGH_FOR_A_RACE_TO_SHOW: Duration = Duration::from_millis(150);

fn once_a_mask_is_written(meanwhile: impl Fn() + Send + Sync + 'static) {
    let first = std::sync::Once::new();
    on(At::AnEditFileChanged, move || first.call_once(&meanwhile));
}

fn run_beside(started: impl Fn() -> bool, work: impl FnOnce() + Send + 'static) {
    let other_window = std::thread::spawn(work);
    while !started() && !other_window.is_finished() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let enough = std::time::Instant::now() + LONG_ENOUGH_FOR_A_RACE_TO_SHOW;
    while !other_window.is_finished() && std::time::Instant::now() < enough {
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn until_only_this_mask_is_left(app_dir: &Path, mask: &Blob) {
    let masks_dir = masks_dir_of(&record_file(app_dir, PHOTO));
    let only = BTreeSet::from([mask_file_of(app_dir, PHOTO, mask)]);
    let deadline = std::time::Instant::now() + 2 * THE_WRITER_WAITS_FOR_ANOTHER_WINDOW_AT_MOST;
    while files_in(&masks_dir) != only {
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}",
            files_in(&masks_dir)
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_window_saving_the_same_photo_never_deletes_a_mask_another_window_is_about_to_name() {
    let (eng, dir) = (engine(), temp_dir("two-windows-save"));
    let [one, two] = [(); 2].map(|()| EditFiles::in_dir(edits_dir(&dir)));
    one.write(&key(PHOTO), &record_with(PHOTO, 0.0, &[]))
        .unwrap();
    let two = Arc::new(two);
    let of_one = record_with(PHOTO, 0.1, &[ai_mask(3)]);
    once_a_mask_is_written({
        let (dir, two) = (dir.clone(), two.clone());
        move || {
            let two = two.clone();
            let its_mask = mask_file_of(&dir, PHOTO, &ai_mask(5));
            run_beside(
                || its_mask.exists(),
                move || {
                    let of_two = record_with(PHOTO, 0.2, &[ai_mask(5)]);
                    two.write(&key(PHOTO), &of_two).unwrap()
                },
            )
        }
    });
    one.write(&key(PHOTO), &of_one).unwrap();
    until_only_this_mask_is_left(&dir, &ai_mask(3));
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(of_one)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_window_starting_or_removing_the_photo_deletes_no_mask_of_a_save_under_way_in_another() {
    type InTheOtherWindow = fn(&EditFiles, &Path);
    let happenings: [InTheOtherWindow; 2] = [
        |files, masks_dir| files.delete_masks_left_without_a_record(masks_dir).unwrap(),
        |files, _| files.remove(&key(PHOTO)).unwrap(),
    ];
    let eng = engine();
    for happens in happenings {
        let dir = temp_dir("two-windows-start");
        let [one, two] = [(); 2].map(|()| Arc::new(EditFiles::in_dir(edits_dir(&dir))));
        once_a_mask_is_written({
            let masks_dir = masks_dir_of(&record_file(&dir, PHOTO));
            move || {
                let (two, masks_dir) = (two.clone(), masks_dir.clone());
                run_beside(|| false, move || happens(&two, &masks_dir))
            }
        });
        let rec = record_with(PHOTO, 0.1, &[ai_mask(3)]);
        one.write(&key(PHOTO), &rec).unwrap();
        std::thread::sleep(LONG_ENOUGH_FOR_A_RACE_TO_SHOW);
        assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(rec)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_photo_opens_at_once_while_another_window_is_slow_to_save_it() {
    let (eng, dir) = (engine(), temp_dir("slow-other-window"));
    let [one, two] = [(); 2].map(|()| EditFiles::in_dir(edits_dir(&dir)));
    let before = record_with(PHOTO, 0.1, &[ai_mask(3)]);
    one.write(&key(PHOTO), &before).unwrap();
    let opened: Arc<Mutex<Option<(SavedEdit, Duration)>>> = Arc::default();
    once_a_mask_is_written({
        let opened = opened.clone();
        move || {
            let asked = std::time::Instant::now();
            let saved = two.read(&key(PHOTO)).unwrap().unwrap();
            *opened.lock().unwrap() = Some((saved, asked.elapsed()));
        }
    });
    one.write(&key(PHOTO), &record_with(PHOTO, 0.2, &[ai_mask(5)]))
        .unwrap();
    let (saved, waited) = opened.lock().unwrap().take().unwrap();
    assert_eq!(saved.admit(&eng).unwrap(), before);
    assert!(
        waited < A_LOAD_WAITS_FOR_ANOTHER_WINDOW_AT_MOST,
        "{waited:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_window_that_never_lets_go_of_the_masks_stops_no_open_and_only_delays_a_save() {
    let (eng, dir) = (engine(), temp_dir("stuck-window"));
    let (mut lib, ids) = library_of(&dir, &[PHOTO]);
    let before = record_with(PHOTO, 0.1, &[ai_mask(3)]);
    save(&lib, ids[0], &before);
    let stuck = std::fs::File::open(edits_dir(&dir).join(LOCK_FILE)).unwrap();
    stuck.lock().unwrap();
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(before.clone())));
    let after = record_with(PHOTO, 0.2, &[ai_mask(5)]);
    lib.save_record(ids[0], &Arc::new(after.clone()), ContentVersion::next());
    let deadline = std::time::Instant::now() + 3 * THE_WRITER_WAITS_FOR_ANOTHER_WINDOW_AT_MOST;
    assert!(lib.wait_until_written(deadline));
    assert!(failed(&lib.take_written()));
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(before)));
    drop(stuck);
    retry(&mut lib);
    assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(after)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn edits_are_saved_opened_and_removed_where_no_lock_can_be_had() {
    let (eng, dir) = (engine(), temp_dir("no-lock"));
    std::fs::create_dir_all(edits_dir(&dir).join(LOCK_FILE)).unwrap();
    let files = EditFiles::in_dir(edits_dir(&dir));
    for mask in [ai_mask(3), ai_mask(5)] {
        let rec = record_with(PHOTO, 0.1, std::slice::from_ref(&mask));
        files.write(&key(PHOTO), &rec).unwrap();
        assert_eq!(reopened(&eng, &dir, PHOTO), Ok(Some(rec)));
        until_only_this_mask_is_left(&dir, &mask);
    }
    files.remove(&key(PHOTO)).unwrap();
    assert_eq!(files_in(&edits_dir(&dir)), BTreeSet::new());
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn a_storage_that_syncs_no_folders_fails_no_save() {
    let refuses_to_sync_a_folder = Path::new("/proc");
    assert!(
        std::fs::File::open(refuses_to_sync_a_folder)
            .unwrap()
            .sync_all()
            .is_err()
    );
    sync_dir(refuses_to_sync_a_folder).unwrap();
}

#[test]
fn opening_a_photo_while_its_masks_are_replaced_always_finds_a_whole_edit() {
    let (eng, dir) = (engine(), temp_dir("open-while-saving"));
    let files = EditFiles::in_dir(edits_dir(&dir));
    let another_window = EditFiles::in_dir(edits_dir(&dir));
    let versions = [3, 5].map(|seed| record_with(PHOTO, 0.1, &[ai_mask(seed)]));
    files.write(&key(PHOTO), &versions[0]).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for save in 0..100 {
                files.write(&key(PHOTO), &versions[save % 2]).unwrap();
            }
        });
        for turn in 0..200 {
            let window = [&files, &another_window][turn % 2];
            let saved = window.read(&key(PHOTO)).unwrap().unwrap();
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
