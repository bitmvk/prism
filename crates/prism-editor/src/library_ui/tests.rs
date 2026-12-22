use super::*;
use crate::app_tests::toast_text;
use crate::jobs::AppWake;

fn app_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("prism-library-ui-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn exit_waits_for_the_cleanup_that_deletes_the_record_of_a_removed_photo() {
    let dir = app_dir("exit-cleanup");
    let mut s = State::with_data_in(&dir);
    let id = s.lib.library.import(
        &[("fake:a".to_string(), "a.png".to_string())],
        now_secs(),
        OncePlaced::Nothing,
    )[0];
    let rec = EditRecord::new(prism_core::edit::SourceRef {
        id: SourceId("photo-a".into()),
        content_hash: 0,
    });
    s.lib.library.note_opened(id, &rec.source().id, true);
    s.lib
        .library
        .save_record(id, &Arc::new(rec.clone()), ContentVersion::next());
    s.lib.library.flush();
    let record_file = prism_core::io::CatalogStore {
        dir: dir.join("library/edits"),
    }
    .path_for(&rec.source().id);
    assert!(
        record_file.exists(),
        "the record is on disk before the photo is removed"
    );
    let hold = s.lib.library.hold_the_writer_until_dropped();
    let end_the_cleanup = s.lib.library.hold_the_cleanup_until_dropped();
    s.lib.library.remove(id);
    drop(hold);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(end_the_cleanup);
    });
    s.put_on_disk_and_clean_up_before_exit();
    assert!(
        !record_file.exists(),
        "exit waited for the removal queued behind the cleanup"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn putting_on_disk_writes_the_aspects_read_but_not_yet_placed_or_saved() {
    let dir = app_dir("aspects");
    let mut s = State::with_data_in(&dir);
    let found = [
        ("fake:a".to_string(), "a.png".to_string()),
        ("fake:b".to_string(), "b.png".to_string()),
    ];
    let ids = s
        .lib
        .library
        .import(&found, now_secs(), OncePlaced::Nothing);
    let (placed_unsaved, read_unplaced) = (ids[0], ids[1]);
    s.lib.land_aspects(vec![(placed_unsaved, Some(0.5))]);
    s.lib.aspects_unsaved |= s
        .lib
        .library
        .place_with_aspects_read(&std::mem::take(&mut s.lib.aspect_found));
    s.lib.land_aspects(vec![(read_unplaced, Some(2.0))]);

    s.put_on_disk_what_is_not_there_yet(Duration::from_secs(5));

    let on_disk = Library::load(Some(&dir), &AppWake::default());
    let aspect = |id| on_disk.get(id).and_then(|p| p.aspect);
    assert_eq!(
        aspect(placed_unsaved),
        Some(0.5),
        "an aspect placed but not saved"
    );
    assert_eq!(
        aspect(read_unplaced),
        Some(2.0),
        "an aspect read but not placed"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_removal_that_failed_on_disk_is_held_reported_and_lands_on_a_retry() {
    use std::os::unix::fs::PermissionsExt;
    let dir = app_dir("unremovable-record");
    let mut s = State::with_data_in(&dir);
    let id = s.lib.library.import(
        &[("fake:a".to_string(), "a.png".to_string())],
        now_secs(),
        OncePlaced::Nothing,
    )[0];
    let rec = EditRecord::new(prism_core::edit::SourceRef {
        id: SourceId("photo-a".into()),
        content_hash: 0,
    });
    let key = rec.source().id.clone();
    s.lib.library.note_opened(id, &key, true);
    s.lib
        .library
        .save_record(id, &Arc::new(rec), ContentVersion::next());
    s.lib.library.flush();
    let edits = dir.join("library/edits");
    let record_file = prism_core::io::CatalogStore { dir: edits.clone() }.path_for(&key);
    let set_mode =
        |mode| std::fs::set_permissions(&edits, std::fs::Permissions::from_mode(mode)).unwrap();
    let reset_shows_no_edits = |s: &State, when: &str| {
        assert!(
            s.lib.library.store_for(id).load(&key).unwrap().is_none(),
            "the reset photo shows none of its old edits {when}"
        );
    };
    let land = |s: &mut State, clock: f64| {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        assert!(s.lib.library.wait_until_written(deadline));
        let _ = land_writes(s, clock);
    };

    set_mode(0o555);
    assert_eq!(s.lib.library.reset_edits(id), [id]);
    land(&mut s, 0.0);
    assert!(
        toast_text(&s).contains("Edits not saved"),
        "the failed removal is reported: {}",
        toast_text(&s)
    );
    assert!(record_file.exists());
    reset_shows_no_edits(&s, "while its removal is held");

    set_mode(0o755);
    let retry_at = crate::library::RETRY_A_FAILED_SAVE_AFTER_SECS;
    assert_eq!(s.lib.library.retry_records_not_on_disk(retry_at), None);
    land(&mut s, retry_at);
    assert!(!record_file.exists(), "the retry deleted the record");
    assert_eq!(s.lib.library.records_not_on_disk_yet(), 0);
    reset_shows_no_edits(&s, "after the retry");
    let reloaded = Library::load(Some(&dir), &AppWake::default());
    assert!(
        reloaded.store_for(id).load(&key).unwrap().is_none(),
        "a reload shows none of the old edits"
    );

    s.toasts.dismiss_all();
    std::fs::write(&record_file, b"{}").unwrap();
    s.lib.library.note_opened(id, &key, true);
    set_mode(0o555);
    assert_eq!(s.lib.library.reset_edits(id), [id]);
    land(&mut s, retry_at + 1.0);
    assert!(
        toast_text(&s).contains("Edits not saved"),
        "a landed removal forgot the failure, so the same failure is told again"
    );
    set_mode(0o755);
    let _ = std::fs::remove_dir_all(&dir);
}

struct ResetWithALibraryThatCannotBeSaved {
    dir: std::path::PathBuf,
    s: State,
    other: PhotoId,
    other_edit: Arc<EditRecord>,
    reset_record: std::path::PathBuf,
}

impl ResetWithALibraryThatCannotBeSaved {
    fn new(name: &str) -> Self {
        let dir = app_dir(name);
        let mut s = State::with_data_in(&dir);
        let ids = s.lib.library.import(
            &[
                ("fake:a".to_string(), "a.png".to_string()),
                ("fake:b".to_string(), "b.png".to_string()),
            ],
            now_secs(),
            OncePlaced::Nothing,
        );
        let edits: Vec<Arc<EditRecord>> = ["photo-a", "photo-b"]
            .map(|source| {
                Arc::new(EditRecord::new(prism_core::edit::SourceRef {
                    id: SourceId(source.into()),
                    content_hash: 0,
                }))
            })
            .into();
        for (&id, rec) in ids.iter().zip(&edits) {
            s.lib.library.note_opened(id, &rec.source().id, true);
            s.lib.library.save_record(id, rec, ContentVersion::next());
        }
        s.lib.library.flush();
        let records = prism_core::io::CatalogStore {
            dir: dir.join("library/edits"),
        };
        let reset_record = records.path_for(&edits[0].source().id);
        let catalog = dir.join("library/library.json");
        std::fs::remove_file(&catalog).unwrap();
        std::fs::create_dir_all(catalog.join("in the way")).unwrap();
        assert_eq!(s.lib.library.reset_edits(ids[0]), [ids[0]]);
        let mut reset = Self {
            dir,
            s,
            other: ids[1],
            other_edit: edits[1].clone(),
            reset_record,
        };
        reset.land(0.0);
        assert!(
            toast_text(&reset.s).contains("can't save the library"),
            "{}",
            toast_text(&reset.s)
        );
        assert!(reset.reset_record.exists());
        reset
    }

    fn land(&mut self, clock: f64) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        assert!(self.s.lib.library.wait_until_written(deadline));
        let _ = land_writes(&mut self.s, clock);
    }

    fn let_the_library_be_saved(&self) {
        std::fs::remove_dir_all(self.dir.join("library/library.json")).unwrap();
    }
}

#[test]
fn a_library_a_removal_waits_for_is_saved_again_by_the_timed_retry_and_on_pause() {
    for on_pause in [false, true] {
        let mut reset = ResetWithALibraryThatCannotBeSaved::new("retried-library");
        reset.let_the_library_be_saved();
        let retry_at = crate::library::RETRY_A_FAILED_SAVE_AFTER_SECS;
        if on_pause {
            reset.s.lib.library.write_the_held_records_now();
        } else {
            assert_eq!(
                reset.s.lib.library.retry_records_not_on_disk(retry_at),
                None
            );
        }
        reset.land(retry_at);
        assert!(!reset.reset_record.exists(), "on pause: {on_pause}");
        assert_eq!(reset.s.lib.library.records_not_on_disk_yet(), 0);
        let _ = std::fs::remove_dir_all(&reset.dir);
    }
}

#[test]
fn a_saved_edit_does_not_repeat_the_report_of_what_still_fails() {
    let mut reset = ResetWithALibraryThatCannotBeSaved::new("not-repeated");
    reset.s.toasts.dismiss_all();
    reset
        .s
        .lib
        .library
        .save_record(reset.other, &reset.other_edit, ContentVersion::next());
    reset.land(0.0);
    reset.s.lib.library.write_the_held_records_now();
    reset.land(0.0);
    assert_eq!(toast_text(&reset.s), "");
    let _ = std::fs::remove_dir_all(&reset.dir);
}

#[test]
fn a_record_written_while_a_removal_waits_forgets_the_failures_already_reported() {
    use std::os::unix::fs::PermissionsExt;
    let mut reset = ResetWithALibraryThatCannotBeSaved::new("forgotten-failures");
    let edits = reset.dir.join("library/edits");
    let set_mode =
        |mode| std::fs::set_permissions(&edits, std::fs::Permissions::from_mode(mode)).unwrap();
    let save_the_other_edit = |reset: &mut ResetWithALibraryThatCannotBeSaved, mode: u32| {
        set_mode(mode);
        reset.s.toasts.dismiss_all();
        reset
            .s
            .lib
            .library
            .save_record(reset.other, &reset.other_edit, ContentVersion::next());
        reset.land(0.0);
        toast_text(&reset.s).to_owned()
    };
    assert!(save_the_other_edit(&mut reset, 0o555).contains("Edits not saved"));
    assert_eq!(save_the_other_edit(&mut reset, 0o755), "");
    assert!(
        save_the_other_edit(&mut reset, 0o555).contains("Edits not saved"),
        "the same failure after a landed write is told again"
    );
    set_mode(0o755);
    let _ = std::fs::remove_dir_all(&reset.dir);
}

#[test]
fn a_stand_in_whose_orientation_contradicts_the_known_aspect_is_rejected() {
    let landscape = Thumb {
        width: 400,
        height: 300,
        rgba: Vec::new(),
    };
    let portrait = Thumb {
        width: 300,
        height: 400,
        rgba: Vec::new(),
    };
    assert!(!stand_in_matches_aspect(&landscape, Some(0.75)));
    assert!(!stand_in_matches_aspect(&portrait, Some(1.333)));
    assert!(stand_in_matches_aspect(&portrait, Some(0.75)));
    assert!(stand_in_matches_aspect(&landscape, Some(1.333)));
    assert!(stand_in_matches_aspect(&landscape, Some(1.0)));
    assert!(stand_in_matches_aspect(&landscape, None));
}

const PHOTOS_IN_A_LARGE_LIBRARY: u64 = 10_000;
const PHOTOS_REMOVED_AT_ONCE: usize = 500;
const TIMED_RUNS: usize = 5;

fn write_a_large_library(dir: &std::path::Path) {
    let photos: Vec<String> = (1..=PHOTOS_IN_A_LARGE_LIBRARY)
        .map(|i| {
            format!(
                r#"{{"id":{i},"uri":"content://media/external/images/media/{i}","name":"IMG_{i:05}.jpg","added":1700000000,"source":"source-{i:016x}","edited":false,"key":"source-{i:016x}","aspect":1.5,"meta":{{"taken":1700000000,"modified":1700000000,"bytes":4000000,"shot":{{"make":"Camera","model":"Model 7","lens":"24-70mm"}}}}}}"#
            )
        })
        .collect();
    std::fs::create_dir_all(dir.join("library")).unwrap();
    std::fs::write(
        dir.join("library/library.json"),
        format!(
            r#"{{"version":1,"next_id":{},"photos":[{}]}}"#,
            PHOTOS_IN_A_LARGE_LIBRARY + 1,
            photos.join(",")
        ),
    )
    .unwrap();
}

#[test]
#[ignore = "a timing, run with --release --ignored --nocapture"]
fn timing_removing_500_of_10_000_photos() {
    let mut best = Duration::MAX;
    let mut saves = 0;
    for _ in 0..TIMED_RUNS {
        let dir = app_dir("timing-remove");
        write_a_large_library(&dir);
        let mut s = State::with_data_in(&dir);
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        assert!(s.lib.library.wait_until_cleaned_up(deadline));
        let every = PHOTOS_IN_A_LARGE_LIBRARY as usize / PHOTOS_REMOVED_AT_ONCE;
        let ids: Vec<PhotoId> = s
            .lib
            .library
            .placed()
            .step_by(every)
            .map(|p| p.id)
            .collect();
        s.lib.selection.set_all(ids);
        let queued = crate::test_seam::count(crate::test_seam::Seen::LibrarySaveQueued);
        let started = std::time::Instant::now();
        delete_selected(&mut s);
        best = best.min(started.elapsed());
        saves = crate::test_seam::count(crate::test_seam::Seen::LibrarySaveQueued) - queued;
        assert_eq!(
            s.lib.library.placed().count(),
            PHOTOS_IN_A_LARGE_LIBRARY as usize - PHOTOS_REMOVED_AT_ONCE
        );
        assert!(s.lib.library.wait_until_cleaned_up(deadline));
        let _ = std::fs::remove_dir_all(&dir);
    }
    println!(
        "removing {PHOTOS_REMOVED_AT_ONCE} of {PHOTOS_IN_A_LARGE_LIBRARY} photos: best of {TIMED_RUNS} {best:?}, {saves} library saves queued"
    );
}

#[test]
fn a_picker_thumbnail_kept_too_small_for_what_is_asked_is_made_again() {
    let dir = app_dir("picks-too-small");
    let photo = dir.join("a.png");
    image::RgbImage::new(600, 400).save(&photo).unwrap();
    let uri = photo.to_string_lossy().into_owned();
    let library = Library::load(Some(&dir), &AppWake::default());
    let [bucket, ..] = crate::library::THUMB_BUCKETS;
    let kept = library.pick_thumb_path(&uri, 0, bucket).unwrap();
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    image::RgbImage::new(8, 8).save(kept).unwrap();
    let need = 300;
    let job = picker::pick_thumb_job(
        Arc::new(crate::media::FolderMedia { root: dir.clone() }),
        uri.clone(),
        MediaKind::Png,
        true,
        library.pick_thumb(&uri, 0, bucket),
        bucket,
        need,
    );
    let Ok(Loaded::Done(made)) = job() else {
        panic!("the thumbnail is made again");
    };
    assert!(made.width.max(made.height) >= need, "{}", made.width);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(target_os = "android"))]
#[test]
fn a_raw_thumbnail_is_made_once_at_the_size_its_tile_wants() {
    let dir = app_dir("raw-thumb");
    let raw = dir.join("a.dng");
    std::fs::write(&raw, crate::media::test_files::dng(1)).unwrap();
    let mut library = Library::load(Some(&dir), &AppWake::default());
    let id = library.import(
        &[(raw.to_string_lossy().into_owned(), "a.dng".to_string())],
        now_secs(),
        OncePlaced::Nothing,
    )[0];
    let [first, wanted, _] = crate::library::THUMB_BUCKETS;
    let size = |bucket| ThumbSize { bucket, need: 1 };
    let job = library_thumb_job(
        Arc::new(crate::media::FolderMedia { root: dir.clone() }),
        library.originals_dir(),
        library.get(id).unwrap(),
        &library,
        size(first),
        size(wanted),
    );
    assert!(matches!(job(), Ok(Loaded::DoneAtBucket(_, bucket)) if bucket == wanted));
    let file = |bucket| library.thumb_path(id, bucket).unwrap();
    assert!(file(wanted).exists());
    assert!(
        !file(first).exists(),
        "the raw was not decoded for a smaller thumbnail on the way"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
