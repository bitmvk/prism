use super::*;

const LINKED_FOLDERS_DEEP: usize = 6;

fn photos_in(folder: &Path) -> std::io::Result<Vec<(String, String)>> {
    let mut photos: Vec<(String, String)> = media::pictures_under(folder, LINKED_FOLDERS_DEEP)?
        .iter()
        .filter_map(|path| uri_and_name(path))
        .filter(|(_, name)| !name.starts_with('.'))
        .collect();
    photos.sort();
    Ok(photos)
}

fn uri_and_name(path: &Path) -> Option<(String, String)> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    Some((path.to_string_lossy().into_owned(), name))
}

pub(super) fn scan_folder(s: &mut State, folder: String) {
    s.lib.desk.scans.push_back(
        folder.clone(),
        Box::new(move || photos_in(Path::new(&folder)).map_err(|e| e.to_string())),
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
    .filter("Photos", &media::picture_extensions());
    tx.open_files(options, |s: &mut State, res, _: &mut Tx| match res {
        Ok(Some(paths)) => opened_files(s, &paths),
        Ok(None) => {}
        Err(e) => s.toast_what_happened(format!("Can't open the files: {e}"), ToastKind::Error),
    });
}

pub(crate) fn opened_files(s: &mut State, paths: &[PathBuf]) {
    let found: Vec<(String, String)> = paths.iter().filter_map(|path| uri_and_name(path)).collect();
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
    let found = photos_in(Path::new(folder)).unwrap_or_else(|e| {
        eprintln!("prism: can't read {folder}: {e}");
        Vec::new()
    });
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
