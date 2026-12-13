use super::*;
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
