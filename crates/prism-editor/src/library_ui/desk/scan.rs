use super::*;

pub(super) const SCAN_DEPTH: usize = 6;
pub(super) fn scan(dir: &Path, depth: usize, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(ty) = e.file_type() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = e.path();
        if ty.is_dir() {
            if depth < SCAN_DEPTH {
                scan(&path, depth + 1, out);
            }
        } else if ty.is_file() && is_image(&name) {
            out.push((path.to_string_lossy().into_owned(), name));
        }
    }
}

pub(super) fn is_image(name: &str) -> bool {
    media::MediaKind::of("", name) != media::MediaKind::Other
        || is_raw(name)
        || ["tif", "tiff", "webp", "bmp"]
            .iter()
            .any(|x| name.to_ascii_lowercase().ends_with(&format!(".{x}")))
}

pub(super) fn scan_folder(s: &mut State, folder: String) {
    s.lib.desk.scans.push_back(
        folder.clone(),
        Box::new(move || {
            let mut out = Vec::new();
            scan(Path::new(&folder), 0, &mut out);
            out.sort();
            Ok(out)
        }),
    );
}

pub(crate) fn link_folder(s: &mut State, folder: PathBuf) {
    let folder = folder.to_string_lossy().into_owned();
    let mut folders = s.app_data.linked_folders().to_vec();
    if !folders.contains(&folder) {
        folders.push(folder.clone());
        folders.sort();
        s.app_data.set_linked_folders(&folders);
    }
    s.lib.desk.collection = Collection::Folder(folder.clone());
    s.lib.desk.tag_filter = TagFilter::Off;
    scan_folder(s, folder);
}

pub(super) fn unlink_folder(s: &mut State, folder: &str) {
    let mut folders = s.app_data.linked_folders().to_vec();
    folders.retain(|f| f != folder);
    s.app_data.set_linked_folders(&folders);
    if matches!(&s.lib.desk.collection, Collection::Folder(f) if under(&folder_prefix(f), folder) || f == folder)
    {
        s.lib.desk.collection = Collection::All;
    }
    s.toast_what_happened(
        format!(
            "{} is no longer watched; its photos stay in the library",
            folder_name(folder)
        ),
        ToastKind::Info,
    );
}

pub(crate) fn open_folder(_: &mut State, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Open folder".into(),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, res, _: &mut Tx| match res {
        Ok(Some(folder)) => link_folder(s, folder),
        Ok(None) => {}
        Err(e) => s.toast_what_happened(format!("Can't open the folder: {e}"), ToastKind::Error),
    });
}

pub(crate) fn open_files(_: &mut State, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Open files".into(),
        ..Default::default()
    }
    .filter(
        "Photos",
        &[
            "jpg", "jpeg", "png", "heic", "heif", "tif", "tiff", "webp", "nef", "cr2", "cr3",
            "arw", "dng", "raf", "orf", "rw2", "pef", "srw",
        ],
    );
    tx.open_files(options, |s: &mut State, res, _: &mut Tx| match res {
        Ok(Some(paths)) => opened_files(s, &paths),
        Ok(None) => {}
        Err(e) => s.toast_what_happened(format!("Can't open the files: {e}"), ToastKind::Error),
    });
}

pub(crate) fn opened_files(s: &mut State, paths: &[PathBuf]) {
    let found: Vec<(String, String)> = paths
        .iter()
        .filter_map(|p| {
            let name = p.file_name()?.to_string_lossy().into_owned();
            Some((p.to_string_lossy().into_owned(), name))
        })
        .collect();
    s.lib
        .restore(|lib| lib.restore_uris(found.iter().map(|(uri, _)| uri.as_str())));
    if let [(uri, _)] = &found[..] {
        s.lib.add_photos(&found, OncePlaced::Nothing);
        if let Some(id) = s.lib.library.id_of(uri) {
            open_photo(s, id);
        }
        return;
    }
    let uris = found.iter().map(|(uri, _)| uri.clone()).collect();
    s.lib.desk.collection = Collection::Opened;
    s.lib.desk.tag_filter = TagFilter::Off;
    let unless_changed_since = crate::library_ui::SelectionMade::now(&s.lib);
    s.lib.add_photos(
        &found,
        OncePlaced::SelectAndFocus {
            uris,
            unless_changed_since,
        },
    );
}

pub(crate) fn scene(s: &mut State, folder: &str) {
    s.app_data = crate::app_data::AppData::load(None, &s.wake);
    s.lib = LibraryUi::new(None, s.lib.media.clone(), &s.wake);
    let mut found = Vec::new();
    scan(Path::new(folder), 0, &mut found);
    let ids = s.lib.add_photos(&found, OncePlaced::Nothing);
    let library = &s.lib.library;
    let read: Vec<(PhotoId, Option<f32>)> = ids
        .into_iter()
        .filter_map(|id| {
            Some((
                id,
                media::header_aspect(&FileHandle::from_path(&library.get(id)?.uri)).ok(),
            ))
        })
        .collect();
    if s.lib.library.place_with_aspects_read(&read) {
        s.lib.library.save();
    }
    s.lib.library.place_pieces_read();
    s.app_data.set_linked_folders(&[folder.to_string()]);
    s.lib.desk.scanned = true;
    let ids: Vec<PhotoId> = shown(s).ids().into_iter().take(3).collect();
    s.lib.selection.set_all(ids.iter().copied());
    s.lib.desk.focus = ids.first().copied();
}
