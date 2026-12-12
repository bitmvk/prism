use super::*;
use crate::library::Meta;
use rune::{FileDialogOptions, Key, KeyEvent, TextEdit, text_input};
use std::path::MAIN_SEPARATOR;

const SIDEBAR_W: f32 = 236.0;
const INFO_W: f32 = 284.0;
const TOOLBAR_H: f32 = 44.0;
const STATUS_H: f32 = 26.0;
const SIDE_ROW_H: f32 = 26.0;
const SIDE_PAD: f32 = 12.0;
const ROW_TARGET_H: f32 = 170.0;
const GAP: f32 = 4.0;
const DAY_H: f32 = 36.0;
const GRID_PAD: f32 = 14.0;
const DESK_PREVIEW_PX: f32 = 2048.0;
const RECENT_SECS: i64 = 7 * 24 * 3600;
const SCAN_DEPTH: usize = 6;
const HEAD_BYTES: u64 = 512 << 10;
const META_BATCH: usize = 48;
const RAW_EXTENSIONS: [&str; 12] = [
    "nef", "cr2", "cr3", "arw", "dng", "raf", "orf", "rw2", "pef", "srw", "nrw", "raw",
];
const FONT: TextStyle = TextStyle::new(12.5, 400.0);
const FONT_STRONG: TextStyle = TextStyle::new(12.5, 600.0);
const SMALL: TextStyle = TextStyle::new(11.5, 400.0);
const SECTION: TextStyle = TextStyle::new(11.0, 600.0);
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Collection {
    #[default]
    All,
    Edited,
    Recent,
    Folder(String),
    Opened,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Chip {
    #[default]
    All,
    Edited,
    Unedited,
    Raw,
}

impl Chip {
    const ALL: [Chip; 4] = [Chip::All, Chip::Edited, Chip::Unedited, Chip::Raw];

    fn title(self) -> &'static str {
        match self {
            Chip::All => "All",
            Chip::Edited => "Edited",
            Chip::Unedited => "Unedited",
            Chip::Raw => "RAW",
        }
    }

    fn keeps(self, p: &Photo) -> bool {
        match self {
            Chip::All => true,
            Chip::Edited => p.edited,
            Chip::Unedited => !p.edited,
            Chip::Raw => is_raw(&p.name),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Group {
    #[default]
    Day,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Sort {
    #[default]
    Taken,
    Added,
    Name,
}

impl Sort {
    fn title(self) -> &'static str {
        match self {
            Sort::Taken => "Capture time",
            Sort::Added => "Date added",
            Sort::Name => "File name",
        }
    }

    fn next(self) -> Self {
        match self {
            Sort::Taken => Sort::Added,
            Sort::Added => Sort::Name,
            Sort::Name => Sort::Taken,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DeskQuery {
    collection: Collection,
    chip: Chip,
    text: String,
    sort: Sort,
    folders: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct FolderCount {
    folder: String,
    photos: usize,
    subfolders: Vec<(String, usize)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct DeskCounts {
    all: usize,
    edited: usize,
    recent: usize,
    folders: Vec<FolderCount>,
    opened: usize,
    chips_in_collection: [usize; Chip::ALL.len()],
}

type CountsKey = (LibraryRevision, Vec<String>, Collection);

pub(crate) struct Desk {
    pub(crate) collection: Collection,
    pub(crate) chip: Chip,
    pub(crate) query: TextEdit,
    pub(crate) group: Group,
    pub(crate) sort: Sort,
    pub(crate) focus: Option<PhotoId>,
    anchor: Option<PhotoId>,
    pub(crate) preview: bool,
    collapsed: HashSet<String>,
    scans: Jobs<String, Vec<(String, String)>>,
    scanned: bool,
    meta_asked: HashSet<PhotoId>,
    meta_jobs: Jobs<PhotoId, (PhotoId, Meta)>,
    counts: Kept<CountsKey, DeskCounts>,
}

impl Desk {
    pub(crate) fn in_flight(&self) -> bool {
        self.scans.busy() || self.meta_jobs.busy()
    }

    pub(crate) fn new(wake: &crate::jobs::AppWake) -> Self {
        Self {
            collection: Collection::All,
            chip: Chip::All,
            query: TextEdit::default(),
            group: Group::Day,
            sort: Sort::Taken,
            focus: None,
            anchor: None,
            preview: false,
            collapsed: HashSet::new(),
            scans: wake.pool("prism-scan", 1),
            scanned: false,
            meta_asked: HashSet::new(),
            meta_jobs: wake.pool("prism-meta", 2),
            counts: Kept::new(crate::test_seam::Seen::DeskCountsComputed),
        }
    }
}

fn is_raw(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    RAW_EXTENSIONS
        .iter()
        .any(|x| lower.ends_with(&format!(".{x}")))
}

fn folder_prefix(folder: &str) -> String {
    let mut f = folder.trim_end_matches(MAIN_SEPARATOR).to_string();
    f.push(MAIN_SEPARATOR);
    f
}

fn under(uri: &str, folder: &str) -> bool {
    uri.starts_with(&folder_prefix(folder))
}

fn folder_name(folder: &str) -> String {
    Path::new(folder)
        .file_name()
        .map_or_else(|| folder.to_string(), |n| n.to_string_lossy().into_owned())
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (
        if m <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        m,
        d,
    )
}

pub(crate) fn exif_secs(taken: &str) -> Option<i64> {
    let n: Vec<i64> = taken
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .take(6)
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [y, mo, d, h, mi, s] = n[..] else {
        return None;
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || y < 1900 {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s)
}

fn day_label(secs: i64) -> String {
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    format!("{d} {} {y}", MONTHS[(m - 1) as usize])
}

fn when_label(secs: i64) -> String {
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    format!(
        "{d} {} {y}, {:02}:{:02}",
        &MONTHS[(m - 1) as usize][..3],
        t / 3600,
        t % 3600 / 60
    )
}

fn read_meta(uri: &str) -> Meta {
    use std::io::Read;
    let path = Path::new(uri);
    let md = std::fs::metadata(path).ok();
    let modified = md
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    let mut head = Vec::new();
    if let Ok(f) = std::fs::File::open(path) {
        let _ = f.take(HEAD_BYTES).read_to_end(&mut head);
    }
    let shot = crate::exif::extract(&head).and_then(|t| crate::exif::shot(&t));
    Meta {
        taken: shot
            .as_ref()
            .and_then(|s| s.taken.as_deref())
            .and_then(exif_secs),
        modified,
        bytes: md.map_or(0, |m| m.len()),
        shot,
    }
}

fn scan(dir: &Path, depth: usize, out: &mut Vec<(String, String)>) {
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

fn is_image(name: &str) -> bool {
    media::MediaKind::of("", name) != media::MediaKind::Other
        || is_raw(name)
        || ["tif", "tiff", "webp", "bmp"]
            .iter()
            .any(|x| name.to_ascii_lowercase().ends_with(&format!(".{x}")))
}

fn scan_folder(s: &mut State, folder: String) {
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
        if let Err(e) = s.app_data.set_linked_folders(&folders) {
            s.toast_what_happened(format!("Can't remember the folder: {e}"), ToastKind::Error);
        }
    }
    s.lib.desk.collection = Collection::Folder(folder.clone());
    scan_folder(s, folder);
}

fn unlink_folder(s: &mut State, folder: &str) {
    let mut folders = s.app_data.linked_folders().to_vec();
    folders.retain(|f| f != folder);
    if let Err(e) = s.app_data.set_linked_folders(&folders) {
        s.toast_what_happened(format!("Can't forget the folder: {e}"), ToastKind::Error);
    }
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
    s.lib.add_photos(&found);
    let ids: Vec<PhotoId> = found
        .iter()
        .filter_map(|(uri, _)| s.lib.library.id_of(uri))
        .collect();
    if let [id] = ids[..] {
        open_photo(s, id);
        return;
    }
    s.lib.desk.collection = Collection::Opened;
    s.lib.selection.set_all(ids.iter().copied());
    s.lib.desk.focus = ids.first().copied();
}

pub(crate) fn scene(s: &mut State, folder: &str) {
    s.app_data = crate::app_data::AppData::load(None);
    s.lib = LibraryUi::new(None, s.lib.media.clone(), &s.wake);
    let mut found = Vec::new();
    scan(Path::new(folder), 0, &mut found);
    let ids = s.lib.add_photos(&found);
    let library = &s.lib.library;
    let read: Vec<(PhotoId, Option<f32>)> = ids
        .into_iter()
        .filter_map(|id| Some((id, media::header_aspect(&FileHandle::from_path(&library.get(id)?.uri)).ok())))
        .collect();
    s.lib.library.place_with_aspects_read(&read);
    if let Err(e) = s.app_data.set_linked_folders(&[folder.to_string()]) {
        s.toast_what_happened(e, ToastKind::Error);
    }
    s.lib.desk.scanned = true;
    let ids: Vec<PhotoId> = shown(s).iter().take(3).copied().collect();
    s.lib.selection.set_all(ids.iter().copied());
    s.lib.desk.focus = ids.first().copied();
}

pub(crate) fn poll(s: &mut State) -> bool {
    let mut changed = false;
    if !s.lib.desk.scanned {
        s.lib.desk.scanned = true;
        for f in s.app_data.linked_folders().to_vec() {
            scan_folder(s, f);
        }
    }
    for (folder, r) in s.lib.desk.scans.take_done() {
        match r {
            Ok(found) => {
                let ids = s.lib.add_photos(&found);
                if !ids.is_empty() {
                    let n = ids.len();
                    s.toast_what_happened(
                        format!("Added {n} photo{} from {}", plural(n), folder_name(&folder)),
                        ToastKind::Info,
                    );
                }
            }
            Err(e) => s.toast_what_happened(format!("Can't read {folder}: {e}"), ToastKind::Error),
        }
        changed = true;
    }
    for (_, r) in s.lib.desk.meta_jobs.take_done() {
        if let Ok((id, m)) = r {
            s.lib.library.set_meta(id, m);
            changed = true;
        }
    }
    let wanted: Vec<(PhotoId, String)> = s
        .lib
        .library
        .photos()
        .iter()
        .filter(|p| !s.lib.desk.meta_asked.contains(&p.id))
        .take(META_BATCH)
        .map(|p| (p.id, p.uri.clone()))
        .collect();
    for (id, uri) in wanted {
        s.lib.desk.meta_asked.insert(id);
        s.lib
            .desk
            .meta_jobs
            .push_back(id, Box::new(move || Ok((id, read_meta(&uri)))));
    }
    changed
}

fn meta_of<'a>(s: &'a State, p: &Photo) -> Option<&'a Meta> {
    s.lib.library.meta(p.id)
}

fn when_of(lib: &Library, p: &Photo) -> i64 {
    lib.meta(p.id).and_then(Meta::when).unwrap_or(p.added)
}

fn recent(p: &Photo, now: i64) -> bool {
    p.added >= now - RECENT_SECS
}

fn in_linked_folder(p: &Photo, folders: &[String]) -> bool {
    folders.iter().any(|f| under(&p.uri, f))
}

fn in_collection(collection: &Collection, p: &Photo, folders: &[String], now: i64) -> bool {
    match collection {
        Collection::All => true,
        Collection::Edited => p.edited,
        Collection::Recent => recent(p, now),
        Collection::Folder(f) => under(&p.uri, f),
        Collection::Opened => !in_linked_folder(p, folders),
    }
}

fn matches_query(lib: &Library, p: &Photo, q: &str) -> bool {
    if q.is_empty() || p.name.to_lowercase().contains(q) {
        return true;
    }
    let Some(m) = lib.meta(p.id) else {
        return false;
    };
    let lens = m.shot.as_ref().and_then(|x| x.lens.clone());
    [m.camera(), lens]
        .into_iter()
        .flatten()
        .any(|v| v.to_lowercase().contains(q))
}

fn query(s: &State) -> DeskQuery {
    let desk = &s.lib.desk;
    DeskQuery {
        collection: desk.collection.clone(),
        chip: desk.chip,
        text: desk.query.text.trim().to_lowercase(),
        sort: desk.sort,
        folders: s.app_data.linked_folders().to_vec(),
    }
}

fn placed(lib: &Library) -> impl Iterator<Item = &Photo> {
    lib.photos().iter().filter(|p| !lib.is_held(p.id))
}

pub(super) fn select(lib: &Library, q: &DeskQuery) -> Vec<PhotoId> {
    let now = now_secs();
    let mut out: Vec<&Photo> = placed(lib)
        .filter(|p| in_collection(&q.collection, p, &q.folders, now))
        .filter(|p| q.chip.keeps(p))
        .filter(|p| matches_query(lib, p, &q.text))
        .collect();
    match q.sort {
        Sort::Taken => out.sort_by_cached_key(|p| std::cmp::Reverse((when_of(lib, p), p.id))),
        Sort::Added => out.sort_by_key(|p| std::cmp::Reverse((p.added, p.id))),
        Sort::Name => out.sort_by_cached_key(|p| p.name.to_lowercase()),
    }
    out.into_iter().map(|p| p.id).collect()
}

pub(crate) fn shown(s: &State) -> Rc<Vec<PhotoId>> {
    s.lib.shown(ShownQuery::Desk(query(s))).1
}

fn count(lib: &Library, folders: &[String], collection: &Collection) -> DeskCounts {
    let now = now_secs();
    let mut counts = DeskCounts {
        folders: folders
            .iter()
            .map(|f| FolderCount { folder: f.clone(), ..FolderCount::default() })
            .collect(),
        ..DeskCounts::default()
    };
    let mut subfolders: Vec<std::collections::BTreeMap<String, usize>> = vec![Default::default(); folders.len()];
    let prefixes: Vec<String> = folders.iter().map(|f| folder_prefix(f)).collect();
    for p in placed(lib) {
        counts.all += 1;
        counts.edited += usize::from(p.edited);
        counts.recent += usize::from(recent(p, now));
        counts.opened += usize::from(!in_linked_folder(p, folders));
        for (i, prefix) in prefixes.iter().enumerate() {
            let Some(rest) = p.uri.strip_prefix(prefix.as_str()) else {
                continue;
            };
            counts.folders[i].photos += 1;
            if let Some((first, _)) = rest.split_once(MAIN_SEPARATOR) {
                *subfolders[i].entry(format!("{prefix}{first}")).or_default() += 1;
            }
        }
        if in_collection(collection, p, folders, now) {
            for (n, chip) in counts.chips_in_collection.iter_mut().zip(Chip::ALL) {
                *n += usize::from(chip.keeps(p));
            }
        }
    }
    for (f, subs) in counts.folders.iter_mut().zip(subfolders) {
        f.subfolders = subs.into_iter().collect();
    }
    counts
}

fn counts(s: &State) -> Rc<DeskCounts> {
    let lib = &s.lib.library;
    let folders = s.app_data.linked_folders();
    let collection = &s.lib.desk.collection;
    let key = (lib.revision(), folders.to_vec(), collection.clone());
    s.lib.desk.counts.get(key, || count(lib, folders, collection)).1
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Item {
    Day { label: String, count: usize },
    Row { h: f32, tiles: Vec<(PhotoId, f32, f32)> },
}

pub(crate) fn justify(aspects: &[(PhotoId, f32)], width: f32, target: f32, gap: f32) -> Vec<Item> {
    let mut rows = Vec::new();
    let mut start = 0;
    while start < aspects.len() {
        let mut end = start;
        let mut sum = 0.0;
        while end < aspects.len() {
            sum += aspects[end].1;
            end += 1;
            let gaps = gap * (end - start - 1) as f32;
            if sum * target + gaps >= width {
                break;
            }
        }
        let gaps = gap * (end - start - 1) as f32;
        let full = sum * target + gaps >= width;
        let h = if full { (width - gaps) / sum } else { target };
        let mut x = 0.0;
        let tiles = aspects[start..end]
            .iter()
            .map(|&(id, a)| {
                let w = a * h;
                let t = (id, x, w);
                x += w + gap;
                t
            })
            .collect();
        rows.push(Item::Row { h, tiles });
        start = end;
    }
    rows
}

fn items(s: &State, shown: &[PhotoId], width: f32) -> Vec<Item> {
    let lib = &s.lib.library;
    let photos: Vec<&Photo> = shown.iter().filter_map(|&id| lib.get(id)).collect();
    if s.lib.desk.group == Group::None || s.lib.desk.sort != Sort::Taken {
        let a: Vec<(PhotoId, f32)> = photos.iter().map(|p| (p.id, p.desk_aspect())).collect();
        return justify(&a, width, ROW_TARGET_H, GAP);
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < photos.len() {
        let day = when_of(lib, photos[i]).div_euclid(86_400);
        let mut j = i;
        while j < photos.len() && when_of(lib, photos[j]).div_euclid(86_400) == day {
            j += 1;
        }
        out.push(Item::Day {
            label: day_label(day * 86_400),
            count: j - i,
        });
        let a: Vec<(PhotoId, f32)> = photos[i..j].iter().map(|p| (p.id, p.desk_aspect())).collect();
        out.extend(justify(&a, width, ROW_TARGET_H, GAP));
        i = j;
    }
    out
}

pub(crate) fn press_photo(s: &mut State, id: PhotoId, mods: rune::Mods) {
    let order = shown(s);
    if mods.shift
        && let Some(anchor) = s.lib.desk.anchor
        && let (Some(a), Some(b)) = (
            order.iter().position(|x| *x == anchor),
            order.iter().position(|x| *x == id),
        )
    {
        let (lo, hi) = (a.min(b), a.max(b));
        s.lib.selection.set_all(order[lo..=hi].iter().copied());
    } else if mods.cmd || mods.ctrl {
        s.lib.selection.toggle(id);
        s.lib.desk.anchor = Some(id);
    } else {
        s.lib.selection.set_all([id]);
        s.lib.desk.anchor = Some(id);
    }
    s.lib.desk.focus = Some(id);
}

fn step_focus(s: &mut State, by: isize) {
    let order = shown(s);
    if order.is_empty() {
        return;
    }
    let at = s
        .lib
        .desk
        .focus
        .and_then(|f| order.iter().position(|x| *x == f));
    let next = match at {
        Some(i) => (i as isize + by).clamp(0, order.len() as isize - 1) as usize,
        None => 0,
    };
    let id = order[next];
    s.lib.selection.set_all([id]);
    s.lib.desk.anchor = Some(id);
    s.lib.desk.focus = Some(id);
}

pub(crate) fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let m = ev.mods;
    let plain = !m.cmd && !m.ctrl && !m.alt;
    match &ev.key {
        Key::Command(c) if c.eq_ignore_ascii_case(&'o') && m.shift => open_folder(s, tx),
        Key::Command(c) if c.eq_ignore_ascii_case(&'o') => open_files(s, tx),
        Key::Command(c) if c.eq_ignore_ascii_case(&'f') => tx.focus("desk-lib-search", true),
        Key::Command(c) if c.eq_ignore_ascii_case(&'a') => {
            let ids = shown(s).to_vec();
            s.lib.selection.set_all(ids);
        }
        Key::Escape if s.lib.desk.preview => s.lib.desk.preview = false,
        Key::Escape if !s.lib.selection.is_empty() => s.lib.selection.clear(),
        Key::Enter if plain => match s.lib.desk.focus {
            Some(id) => open_photo(s, id),
            None => return false,
        },
        Key::Text(t) if plain && t == " " => {
            if s.lib.desk.focus.is_none() {
                return false;
            }
            s.lib.desk.preview = !s.lib.desk.preview;
        }
        Key::Left | Key::Up if plain => step_focus(s, -1),
        Key::Right | Key::Down if plain => step_focus(s, 1),
        Key::Delete if plain && !s.lib.selection.is_empty() => s.lib.confirm = Some(LibraryConfirm::Delete),
        _ => return false,
    }
    true
}

fn hover_fill() -> Color {
    Color::WHITE.alpha(0.06)
}

fn selected_fill() -> Color {
    tok::accent(0, true).alpha(0.22)
}

fn section(title: &str) -> El {
    let t = tok::theme(true);
    row().w_full().h(28.0).px(SIDE_PAD).center_y().child(
        text(title.to_string())
            .font(SECTION)
            .color(t.text_secondary)
            .grow(1.0),
    )
}

fn side_row(
    s: &State,
    key: String,
    icon_id: &str,
    label: String,
    count: Option<usize>,
    on: bool,
    indent: f32,
) -> El {
    let t = tok::theme(true);
    row()
        .key(key)
        .w_full()
        .h(SIDE_ROW_H)
        .pl(SIDE_PAD + indent)
        .pr(SIDE_PAD)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .fill(if on {
            selected_fill()
        } else {
            Color::TRANSPARENT
        })
        .hover(hover_fill())
        .role("button")
        .checked(on)
        .label(label.clone())
        .child(icon(s, icon_id, 14.0).opacity(0.8).a11y_hidden())
        .child(
            text(label)
                .font(FONT)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(count.map(|n| {
            text(n.to_string())
                .font(SMALL)
                .color(t.text_secondary)
                .a11y_hidden()
        }))
}

fn open_button(s: &State, key: &str, icon_id: &str, label: &str, chord: &str) -> El {
    let t = tok::theme(true);
    row()
        .key(key.to_string())
        .w_full()
        .h(30.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(Color::WHITE.alpha(0.05))
        .border(1.0, Color::WHITE.alpha(0.08))
        .hover(Color::WHITE.alpha(0.1))
        .role("button")
        .label(label.to_string())
        .help(format!("{label} ({chord})"))
        .child(icon(s, icon_id, 15.0).a11y_hidden())
        .child(
            text(label.to_string())
                .font(FONT_STRONG)
                .color(t.text)
                .grow(1.0)
                .a11y_hidden(),
        )
        .child(
            text(chord.to_string())
                .font(SMALL)
                .color(t.text_secondary)
                .a11y_hidden(),
        )
}

fn sidebar(s: &State) -> El {
    let t = tok::theme(true);
    let counts = counts(s);
    let folders = s.app_data.linked_folders();
    let current = &s.lib.desk.collection;
    let pick = |c: Collection| move |s: &mut State| s.lib.desk.collection = c.clone();
    let mut list = col()
        .key("desk-lib-sidebar-list")
        .w_full()
        .gap(1.0)
        .px(6.0)
        .child(section("LIBRARY"))
        .child(
            side_row(
                s,
                "desk-lib-all".into(),
                "ui:grid",
                "All photos".into(),
                Some(counts.all),
                *current == Collection::All,
                0.0,
            )
            .on_press(pick(Collection::All)),
        )
        .child(
            side_row(
                s,
                "desk-lib-edited".into(),
                "ui:edit",
                "Edited".into(),
                Some(counts.edited),
                *current == Collection::Edited,
                0.0,
            )
            .on_press(pick(Collection::Edited)),
        )
        .child(
            side_row(
                s,
                "desk-lib-recent".into(),
                "ui:history",
                "Recently added".into(),
                Some(counts.recent),
                *current == Collection::Recent,
                0.0,
            )
            .on_press(pick(Collection::Recent)),
        )
        .child(
            row().w_full().child(section("FOLDERS").grow(1.0)).child(
                el().key("desk-lib-add-folder")
                    .size(22.0, 22.0)
                    .mr(6.0)
                    .radius(5.0)
                    .center()
                    .hover(hover_fill())
                    .role("button")
                    .label("Open folder")
                    .help("Open folder (Ctrl+Shift+O)")
                    .child(icon(s, "ui:add", 13.0).a11y_hidden())
                    .on_press(open_folder),
            ),
        );
    if folders.is_empty() {
        list = list.child(
            text("Open a folder to keep its photos here. Prism reads them in place.")
                .font(SMALL)
                .color(t.text_secondary)
                .px(SIDE_PAD)
                .py(4.0)
                .wrap(),
        );
    }
    for FolderCount { folder: f, photos: count, subfolders: subs } in &counts.folders {
        let count = *count;
        let open = !s.lib.desk.collapsed.contains(f);
        let folder = f.clone();
        let toggle_key = f.clone();
        let mut head = side_row(
            s,
            format!("desk-lib-folder-{}", folder_name(f)),
            "ui:folder",
            folder_name(f),
            Some(count),
            *current == Collection::Folder(f.clone()),
            0.0,
        )
        .help(f.clone())
        .on_press(pick(Collection::Folder(folder.clone())))
        .on_secondary_press(move |_: &mut State, at: rune::PointerPress, tx: &mut Tx| {
            let folder = folder.clone();
            tx.popup_menu(
                crate::desktop::context_menu([(
                    "unlink",
                    "Stop watching this folder".into(),
                    true,
                )]),
                at,
                move |s: &mut State, picked: Option<&str>, _: &mut Tx| {
                    if picked == Some("unlink") {
                        unlink_folder(s, &folder);
                    }
                },
            );
        });
        if !subs.is_empty() {
            head = head.child(
                el().key(format!("desk-lib-folder-toggle-{}", folder_name(f)))
                    .size(18.0, 18.0)
                    .center()
                    .rotate(if open {
                        0.0
                    } else {
                        -std::f32::consts::FRAC_PI_2
                    })
                    .role("button")
                    .label(if open { "Collapse" } else { "Expand" })
                    .child(icon(s, "ui:chevron", 11.0).opacity(0.7).a11y_hidden())
                    .on_press(move |s: &mut State| {
                        let c = &mut s.lib.desk.collapsed;
                        if !c.remove(&toggle_key) {
                            c.insert(toggle_key.clone());
                        }
                    }),
            );
        }
        list = list.child(head);
        if open {
            for (sub, n) in subs {
                list = list.child(
                    side_row(
                        s,
                        format!("desk-lib-folder-{}", folder_name(sub)),
                        "ui:folder",
                        folder_name(sub),
                        Some(*n),
                        *current == Collection::Folder(sub.clone()),
                        16.0,
                    )
                    .on_press(pick(Collection::Folder(sub.clone()))),
                );
            }
        }
    }
    if counts.opened > 0 {
        list = list.child(section("OPENED FILES")).child(
            side_row(
                s,
                "desk-lib-opened".into(),
                "ui:image",
                "Opened files".into(),
                Some(counts.opened),
                *current == Collection::Opened,
                0.0,
            )
            .on_press(pick(Collection::Opened)),
        );
    }
    col()
        .key("desk-lib-sidebar")
        .w(SIDEBAR_W)
        .h_full()
        .fill(t.card)
        .child(
            col()
                .w_full()
                .padding(10.0)
                .gap(6.0)
                .child(
                    open_button(
                        s,
                        "desk-lib-open-folder",
                        "ui:folder",
                        "Open folder…",
                        "Ctrl+Shift+O",
                    )
                    .on_press(open_folder),
                )
                .child(
                    open_button(
                        s,
                        "desk-lib-open-files",
                        "ui:image",
                        "Open files…",
                        "Ctrl+O",
                    )
                    .on_press(open_files),
                ),
        )
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .pb(10.0)
                .child(list)
                .scroll(ScrollSpec::default()),
        )
        .child(
            row().w_full().h(36.0).px(10.0).center_y().child(
                row()
                    .key("library-settings")
                    .h(28.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(5.0)
                    .hover(hover_fill())
                    .role("button")
                    .label("Settings")
                    .child(icon(s, "ui:settings", 14.0).a11y_hidden())
                    .child(text("Settings").font(FONT).color(t.text).a11y_hidden())
                    .on_press(crate::settings_ui::open),
            ),
        )
}

fn collection_title(s: &State) -> String {
    match &s.lib.desk.collection {
        Collection::All => "All photos".into(),
        Collection::Edited => "Edited".into(),
        Collection::Recent => "Recently added".into(),
        Collection::Opened => "Opened files".into(),
        Collection::Folder(f) => {
            let roots = s.app_data.linked_folders();
            match roots.iter().find(|r| *r != f && under(f, r)) {
                Some(root) => format!("{} › {}", folder_name(root), folder_name(f)),
                None => folder_name(f),
            }
        }
    }
}

fn chip(key: String, label: &str, on: bool) -> El {
    let t = tok::theme(true);
    el().key(key)
        .h(24.0)
        .px(10.0)
        .center()
        .radius(12.0)
        .fill(if on {
            tok::accent(0, true)
        } else {
            Color::WHITE.alpha(0.06)
        })
        .hover(if on {
            tok::accent(0, true)
        } else {
            hover_fill()
        })
        .role("button")
        .checked(on)
        .label(label.to_string())
        .child(
            text(label.to_string())
                .font(SMALL)
                .color(if on { Color::WHITE } else { t.text })
                .a11y_hidden(),
        )
}

fn toolbar(s: &State, shown: usize) -> El {
    let t = tok::theme(true);
    let search = row()
        .key("desk-lib-search-box")
        .w(240.0)
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(t.bg)
        .border(1.0, Color::WHITE.alpha(0.1))
        .child(icon(s, "ui:search", 13.0).opacity(0.6).a11y_hidden())
        .child(
            text_input(&s.lib.desk.query, FONT)
                .key("desk-lib-search")
                .single_line()
                .label("Search photos")
                .placeholder("Search name, camera, lens", t.text_secondary)
                .color(t.text)
                .grow(1.0)
                .on_edit(|s: &mut State| &mut s.lib.desk.query),
        );
    let counts = counts(s);
    let mut chips = row().gap(6.0).center_y();
    for (c, n) in Chip::ALL.into_iter().zip(counts.chips_in_collection) {
        chips = chips.child(
            chip(
                format!("desk-lib-chip-{}", c.title().to_lowercase()),
                &format!("{} {n}", c.title()),
                s.lib.desk.chip == c,
            )
            .on_press(move |s: &mut State| s.lib.desk.chip = c),
        );
    }
    let group = s.lib.desk.group;
    let sort = s.lib.desk.sort;
    let toggle = |key: &str, label: String, help: &str| {
        row()
            .key(key.to_string())
            .h(26.0)
            .px(8.0)
            .center_y()
            .radius(5.0)
            .hover(hover_fill())
            .role("button")
            .label(label.clone())
            .help(help.to_string())
            .child(
                text(label)
                    .font(SMALL)
                    .color(t.text_secondary)
                    .a11y_hidden(),
            )
    };
    col()
        .key("desk-lib-toolbar")
        .w_full()
        .child(
            row()
                .w_full()
                .h(TOOLBAR_H)
                .px(GRID_PAD)
                .gap(12.0)
                .center_y()
                .child(
                    text(collection_title(s))
                        .key("desk-lib-title")
                        .font(TextStyle::new(15.0, 600.0))
                        .color(t.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(format!("{shown} photo{}", plural(shown)))
                        .font(SMALL)
                        .color(t.text_secondary),
                )
                .child(search),
        )
        .child(
            row()
                .w_full()
                .h(34.0)
                .px(GRID_PAD)
                .gap(8.0)
                .center_y()
                .child(chips)
                .child(el().grow(1.0))
                .child(
                    toggle(
                        "desk-lib-group",
                        format!(
                            "Group: {}",
                            if group == Group::Day { "Day" } else { "None" }
                        ),
                        "Click to switch grouping",
                    )
                    .on_press(move |s: &mut State| {
                        s.lib.desk.group = if group == Group::Day {
                            Group::None
                        } else {
                            Group::Day
                        }
                    }),
                )
                .child(
                    toggle(
                        "desk-lib-sort",
                        format!("Sort: {}", sort.title()),
                        "Click to change the order",
                    )
                    .on_press(move |s: &mut State| s.lib.desk.sort = sort.next()),
                ),
        )
}

fn tile(s: &State, p: &Photo, x: f32, w: f32, h: f32, scale: f32) -> El {
    let t = tok::theme(true);
    let id = p.id;
    let px = s
        .lib
        .thumbs
        .record_demand(&ThumbKey::Library(id), w.max(h) * scale);
    let selected = s.lib.selection.contains(id);
    let focused = s.lib.desk.focus == Some(id);
    let missing = s.lib.missing.contains(&id);
    let mut c = el()
        .key(ThumbKey::Library(id).cell_key())
        .pin(Some(x), Some(0.0), None, None)
        .size(w, h)
        .radius(3.0)
        .clip_rounded(3.0)
        .role("button")
        .checked(selected)
        .label(p.name.clone())
        .opacity(if missing { 0.45 } else { 1.0 })
        .child(
            el().w_full()
                .h_full()
                .fill(t.card)
                .pixels_fit(&px, SurfaceFit::Fill)
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State, tx: &mut Tx| press_photo(s, id, tx.mods()))
        .on_double_press(move |s: &mut State| open_photo(s, id))
        .on_secondary_press(move |s: &mut State, at: rune::PointerPress, tx: &mut Tx| {
            photo_menu(s, id, at, tx)
        });
    if is_raw(&p.name) {
        c = c.child(
            el().pin(Some(6.0), Some(6.0), None, None)
                .px(5.0)
                .py(1.0)
                .radius(3.0)
                .fill(Color::BLACK.alpha(0.6))
                .child(
                    text("RAW")
                        .font(TextStyle::new(9.5, 700.0))
                        .color(Color::WHITE),
                )
                .a11y_hidden(),
        );
    }
    if p.edited {
        c = c.child(
            el().pin(None, None, Some(6.0), Some(6.0))
                .size(18.0, 18.0)
                .radius(9.0)
                .center()
                .fill(Color::BLACK.alpha(0.6))
                .child(icon(s, "ui:edit", 11.0))
                .a11y_hidden(),
        );
    }
    if selected || focused {
        c = c.child(
            el().key(format!("lib-photo-ring-{id}"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(3.0)
                .border(
                    if selected { 2.5 } else { 1.5 },
                    if selected {
                        tok::accent(0, true)
                    } else {
                        Color::WHITE.alpha(0.7)
                    },
                )
                .a11y_hidden(),
        );
    }
    c
}

fn photo_menu(s: &mut State, id: PhotoId, at: rune::PointerPress, tx: &mut Tx) {
    if !s.lib.selection.contains(id) {
        press_photo(s, id, rune::Mods::default());
    }
    let n = s.lib.selection.len();
    let menu = crate::desktop::context_menu([
        ("edit", "Edit".to_string(), true),
        ("show", "Show in folder".to_string(), true),
        ("-", String::new(), true),
        ("copy", "Copy edits".to_string(), n == 1),
        ("paste", "Paste edits".to_string(), s.lib.copied.is_some()),
        ("reset", "Reset edits".to_string(), true),
        ("-", String::new(), true),
        ("export", "Export…".to_string(), !s.export_running()),
        ("remove", "Remove from library".to_string(), true),
    ]);
    tx.popup_menu(
        menu,
        at,
        move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
            Some("edit") => open_photo(s, id),
            Some("show") => show_in_folder(s, id, tx),
            Some("copy") => copy_edits(s),
            Some("paste") => ask_paste(s),
            Some("reset") => s.lib.confirm = Some(LibraryConfirm::Reset),
            Some("export") => ask_export(s),
            Some("remove") => s.lib.confirm = Some(LibraryConfirm::Delete),
            _ => {}
        },
    );
}

fn show_in_folder(s: &mut State, id: PhotoId, tx: &mut Tx) {
    let Some(dir) = s
        .lib
        .library
        .get(id)
        .and_then(|p| Path::new(&p.uri).parent().map(Path::to_path_buf))
    else {
        return;
    };
    if let Err(e) = tx.open_url(&format!("file://{}", dir.display())) {
        s.toast_what_happened(format!("Can't show the folder: {e}"), ToastKind::Error);
    }
}

fn grid(s: &State, shown: &[PhotoId], scale: f32) -> El {
    let width = rune::memo::layout_size("desk-lib-grid-scroll")
        .map(|sz| sz[0] - 2.0 * GRID_PAD)
        .filter(|w| *w > 1.0)
        .unwrap_or(800.0);
    let items = Rc::new(items(s, shown, width));
    let version = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        width.to_bits().hash(&mut h);
        for it in items.iter() {
            match it {
                Item::Day { label, count } => (label, count).hash(&mut h),
                Item::Row { h: rh, tiles } => {
                    rh.to_bits().hash(&mut h);
                    for (id, _, _) in tiles {
                        id.hash(&mut h);
                    }
                }
            }
        }
        h.finish()
    };
    let key_items = items.clone();
    let build_items = items.clone();
    col()
        .key("desk-lib-grid-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key("desk-lib-grid")
                .w_full()
                .growth(GrowthSpec::default())
                .px(GRID_PAD)
                .pb(72.0)
                .virtual_rows(
                    items.len(),
                    ROW_TARGET_H,
                    move |_: &State, i| match key_items.get(i) {
                        Some(Item::Day { label, .. }) => format!("desk-lib-day-{label}").into(),
                        Some(Item::Row { tiles, .. }) => match tiles.first() {
                            Some(first) => format!("desk-lib-row-{}", first.0).into(),
                            None => format!("desk-lib-item-{i}").into(),
                        },
                        None => format!("desk-lib-item-{i}").into(),
                    },
                    move |s: &State, i| match build_items.get(i) {
                        Some(Item::Day { label, count }) => day_head(label, *count),
                        Some(Item::Row { h, tiles }) => {
                            let mut r = el().w_full().h(h + GAP);
                            for &(id, x, w) in tiles {
                                if let Some(p) = s.lib.library.get(id) {
                                    r = r.child(tile(s, p, x, w, *h, scale));
                                }
                            }
                            r
                        }
                        None => el(),
                    },
                )
                .virtual_rows_version(version),
        )
}

fn day_head(label: &str, count: usize) -> El {
    let t = tok::theme(true);
    row()
        .w_full()
        .h(DAY_H)
        .gap(8.0)
        .center_y()
        .child(text(label.to_string()).font(FONT_STRONG).color(t.text))
        .child(
            text(format!("{count} photo{}", plural(count)))
                .font(SMALL)
                .color(t.text_secondary),
        )
}

fn selection_bar(s: &State) -> Option<El> {
    let n = s.lib.selection.len();
    if n < 2 || s.lib.batch.is_some() {
        return None;
    }
    let t = tok::theme(true);
    let action = |key: &str, label: &str, enabled: bool| {
        el().key(key.to_string())
            .h(28.0)
            .px(10.0)
            .center()
            .radius(5.0)
            .hover(hover_fill())
            .opacity(if enabled { 1.0 } else { 0.4 })
            .role("button")
            .label(label.to_string())
            .child(
                text(label.to_string())
                    .font(FONT)
                    .color(t.text)
                    .a11y_hidden(),
            )
    };
    Some(
        row()
            .key("desk-lib-selection-bar")
            .h(40.0)
            .px(10.0)
            .gap(2.0)
            .center_y()
            .radius(10.0)
            .fill(t.card)
            .border(1.0, t.card_border)
            .paint_order(20)
            .child(
                text(format!("{n} selected"))
                    .font(FONT_STRONG)
                    .color(t.text)
                    .px(6.0),
            )
            .child(el().w(1.0).h(20.0).fill(t.separator).a11y_hidden())
            .child(
                action("desk-lib-sel-paste", "Paste edits", s.lib.copied.is_some())
                    .on_press(ask_paste),
            )
            .child(
                action("desk-lib-sel-reset", "Reset", true).on_press(|s: &mut State| {
                    s.lib.confirm = Some(LibraryConfirm::Reset);
                }),
            )
            .child(
                action("desk-lib-sel-export", "Export…", !s.export_running()).on_press(ask_export),
            )
            .child(
                action("desk-lib-sel-remove", "Remove", true).on_press(|s: &mut State| {
                    s.lib.confirm = Some(LibraryConfirm::Delete);
                }),
            )
            .child(
                el().key("desk-lib-sel-clear")
                    .size(26.0, 26.0)
                    .center()
                    .radius(5.0)
                    .hover(hover_fill())
                    .role("button")
                    .label("Clear selection")
                    .help("Clear selection (Esc)")
                    .child(icon(s, "ui:close", 12.0).a11y_hidden())
                    .on_press(|s: &mut State| s.lib.selection.clear()),
            ),
    )
    .map(|bar| {
        row()
            .pin(Some(0.0), None, Some(0.0), Some(14.0))
            .justify_center()
            .paint_order(20)
            .child(bar)
    })
}

fn info_line(label: &str, value: String) -> El {
    let t = tok::theme(true);
    row()
        .w_full()
        .gap(8.0)
        .child(
            text(label.to_string())
                .font(SMALL)
                .color(t.text_secondary)
                .w(64.0),
        )
        .child(
            text(value)
                .font(SMALL)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
}

fn info_panel(s: &State, scale: f32) -> El {
    let t = tok::theme(true);
    let panel = col()
        .key("desk-lib-info")
        .w(INFO_W)
        .h_full()
        .fill(t.card)
        .padding(14.0)
        .gap(10.0);
    let Some(p) = s.lib.desk.focus.and_then(|id| s.lib.library.get(id)) else {
        return panel.child(
            text("Select a photo to see its details.")
                .font(FONT)
                .color(t.text_secondary)
                .wrap(),
        );
    };
    let id = p.id;
    let w = INFO_W - 28.0;
    let aspect = p.desk_aspect();
    let px = s
        .lib
        .thumbs
        .record_demand(&ThumbKey::Library(id), w * scale);
    let meta = meta_of(s, p);
    let mut lines = col().w_full().gap(6.0);
    if let Some(m) = meta {
        if let Some(taken) = m.taken {
            lines = lines.child(info_line("Taken", when_label(taken)));
        }
        if let Some(c) = m.camera() {
            lines = lines.child(info_line("Camera", c));
        }
        if let Some(l) = m.shot.as_ref().and_then(|x| x.lens.clone()) {
            lines = lines.child(info_line("Lens", l));
        }
        if let Some(e) = m.exposure() {
            lines = lines.child(info_line("Exposure", e));
        }
        if let Some((pw, ph)) = m.shot.as_ref().and_then(|x| x.pixels) {
            lines = lines.child(info_line(
                "Size",
                format!(
                    "{pw} × {ph} · {:.0} MP",
                    pw as f32 * ph as f32 / 1_000_000.0
                ),
            ));
        }
        let ext = Path::new(&p.name)
            .extension()
            .map_or_else(String::new, |x| x.to_string_lossy().to_uppercase());
        lines = lines.child(info_line(
            "File",
            format!("{ext} · {:.1} MB", m.bytes as f32 / 1_048_576.0),
        ));
    }
    if let Some(dir) = Path::new(&p.uri).parent() {
        lines = lines.child(info_line("Folder", dir.display().to_string()));
    }
    let button = |key: &str, label: &str, primary: bool| {
        crate::value_entry::dialog_button(crate::Look::Pointer, key, label, primary).w_full()
    };
    panel
        .child(
            el().key("desk-lib-info-preview")
                .w(w)
                .h(w / aspect)
                .radius(4.0)
                .fill(t.bg)
                .pixels_fit(&px, SurfaceFit::Fit),
        )
        .child(
            text(p.name.clone())
                .key("desk-lib-info-name")
                .font(FONT_STRONG)
                .color(t.text)
                .truncate(),
        )
        .child(
            text(if p.edited { "Edited" } else { "Not edited" })
                .font(SMALL)
                .color(if p.edited {
                    tok::accent(0, true)
                } else {
                    t.text_secondary
                }),
        )
        .child(lines)
        .child(el().grow(1.0))
        .child(
            button("desk-lib-info-edit", "Edit photo", true)
                .on_press(move |s: &mut State| open_photo(s, id)),
        )
        .child(
            button("desk-lib-info-show", "Show in folder", false)
                .on_press(move |s: &mut State, tx: &mut Tx| show_in_folder(s, id, tx)),
        )
        .child(
            button("desk-lib-info-export", "Export…", false).on_press(move |s: &mut State| {
                s.lib.selection.set_all([id]);
                ask_export(s);
            }),
        )
}

fn status_bar(s: &State, shown: usize) -> El {
    let t = tok::theme(true);
    let n = s.lib.selection.len();
    let mut left = format!("{shown} photo{}", plural(shown));
    if n > 0 {
        left.push_str(&format!(" · {n} selected"));
    }
    if s.lib.desk.scans.busy() {
        left.push_str(" · reading folders…");
    }
    row()
        .key("desk-lib-status")
        .w_full()
        .h(STATUS_H)
        .px(GRID_PAD)
        .gap(16.0)
        .center_y()
        .fill(t.card)
        .child(text(left).font(SMALL).color(t.text_secondary))
        .child(el().grow(1.0))
        .child(
            text("Click selects · Shift/Ctrl+click adds · Double-click or Enter edits · Space previews")
                .font(SMALL)
                .color(t.text_secondary.alpha(0.8))
                .truncate()
                .min_w(0.0),
        )
}

fn empty(s: &State) -> El {
    let t = tok::theme(true);
    col()
        .key("desk-lib-empty")
        .w_full()
        .grow(1.0)
        .center()
        .gap(14.0)
        .child(
            text("Open a folder or some photos")
                .font(TextStyle::new(17.0, 600.0))
                .color(t.text),
        )
        .child(
            text(
                "Prism reads them where they are and keeps your edits beside them in its library.",
            )
            .font(FONT)
            .color(t.text_secondary),
        )
        .child(
            row()
                .gap(10.0)
                .child(
                    crate::value_entry::dialog_button(
                        crate::Look::Pointer,
                        "desk-lib-empty-folder",
                        "Open folder…",
                        true,
                    )
                    .on_press(open_folder),
                )
                .child(
                    crate::value_entry::dialog_button(
                        crate::Look::Pointer,
                        "desk-lib-empty-files",
                        "Open files…",
                        false,
                    )
                    .on_press(open_files),
                ),
        )
        .children((!s.lib.library.photos().is_empty()).then(|| {
            text("Nothing here matches. Try another collection, chip or search.")
                .font(SMALL)
                .color(t.text_secondary)
        }))
}

fn preview(s: &State) -> Option<[El; 2]> {
    if !s.lib.desk.preview {
        return None;
    }
    let p = s.lib.desk.focus.and_then(|id| s.lib.library.get(id))?;
    let px = s.lib.thumbs.record_preview_demand(&ThumbKey::Library(p.id), DESK_PREVIEW_PX);
    let card = col()
        .key("desk-lib-preview")
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(10.0)
        .items_center()
        .role("dialog")
        .label(p.name.clone())
        .child(
            el().w_full()
                .grow(1.0)
                .min_h(0.0)
                .pixels_fit(&px, SurfaceFit::Fit),
        )
        .child(
            text(format!(
                "{} · ←/→ next · Enter edits · Space or Esc closes",
                p.name
            ))
            .font(SMALL)
            .color(Color::WHITE.alpha(0.8)),
        )
        .modal(true, |s: &mut State| s.lib.desk.preview = false);
    Some(crate::modal_layers(
        crate::Look::Pointer,
        "desk-lib-preview",
        crate::Scrim::Viewer,
        card,
        [0.0; 2],
    ))
}

pub(crate) fn view(s: &State, area: [f32; 4], scale: f32) -> El {
    let t = tok::theme(true);
    let photos = shown(s);
    let body = if photos.is_empty() {
        empty(s)
    } else {
        grid(s, &photos, scale)
    };
    let mut centre = el()
        .key("desk-lib-centre")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(
            col()
                .w_full()
                .h_full()
                .child(toolbar(s, photos.len()))
                .child(body),
        );
    if let Some(b) = &s.lib.batch {
        centre = centre.child(batch_bar(b));
    } else if let Some(bar) = selection_bar(s) {
        centre = centre.child(bar);
    }
    let main = row()
        .key("desk-lib-main")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(sidebar(s))
        .child(el().w(1.0).h_full().fill(t.separator).a11y_hidden())
        .child(crate::chrome::measures_toast_area(centre, crate::chrome::ToastAreaPart::DeskLibraryCentre))
        .child(el().w(1.0).h_full().fill(t.separator).a11y_hidden())
        .child(info_panel(s, scale));
    let mut out = col()
        .key("desk-library")
        .w_full()
        .h_full()
        .pt(area[0])
        .fill(t.bg)
        .child(main)
        .child(status_bar(s, photos.len()))
        .children(confirm_layers(s, area));
    if let Some(layers) = preview(s) {
        out = out.children(layers);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_fill_the_width_and_the_last_row_keeps_its_height() {
        let a = [(1, 1.5), (2, 1.5), (3, 1.0), (4, 1.0)].map(|(id, aspect)| (PhotoId::numbered(id), aspect));
        let rows = justify(&a, 400.0, 100.0, 4.0);
        let Item::Row { h, tiles } = &rows[0] else {
            panic!()
        };
        let (_, x, w) = tiles.last().unwrap();
        assert!(
            (x + w - 400.0).abs() < 0.01,
            "the first row reaches the edge"
        );
        assert!(*h < 100.0);
        let Item::Row { h, .. } = rows.last().unwrap() else {
            panic!()
        };
        assert_eq!(*h, 100.0, "a short last row is not stretched");
    }

    #[test]
    fn exif_times_read_as_local_calendar_days() {
        let secs = exif_secs("2026:03:12 07:42:00").unwrap();
        assert_eq!(day_label(secs), "12 March 2026");
        assert_eq!(when_label(secs), "12 Mar 2026, 07:42");
        assert_eq!(exif_secs("0000:00:00 00:00:00"), None);
    }

    #[test]
    fn a_folder_holds_what_is_under_it_and_not_its_namesake_siblings() {
        let sep = MAIN_SEPARATOR;
        let root = format!("{sep}p{sep}Trip");
        assert!(under(&format!("{root}{sep}a.jpg"), &root));
        assert!(!under(&format!("{sep}p{sep}Trip 2{sep}a.jpg"), &root));
    }
}
