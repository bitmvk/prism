use super::*;
use crate::library::{Meta, TagId};
use crate::settings::TileSize;
use prism_core::raw::is_raw_name;
use rune::{FileDialogOptions, Key, KeyEvent, TextEdit, text_input};
use std::path::MAIN_SEPARATOR;

mod dates;
pub(crate) mod leaving;
mod meta;
pub(crate) mod scan;
pub(crate) mod screen;
pub(crate) mod tagging;
mod tags_ui;
pub(crate) mod undo;

use dates::*;
use leaving::*;
use meta::*;
use scan::*;
use screen::*;
use tagging::{TagFilter, TagPicker, TagRename, TagsOn};
use undo::UndoSteps;

const RECENT_HOURS: i64 = 7 * 24;
const META_QUEUED_AT_MOST: usize = 48;
const META_QUEUED_REFILLED_BELOW: usize = META_QUEUED_AT_MOST / 4;
const META_COMMIT_INTERVAL: Duration = Duration::from_millis(300);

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
            Chip::Raw => is_raw_name(&p.name),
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
    tag_filter: TagFilter,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PlacedAndReading {
    placed: usize,
    reading: usize,
}

impl PlacedAndReading {
    fn add(&mut self, held: bool) {
        match held {
            true => self.reading += 1,
            false => self.placed += 1,
        }
    }

    fn label(self) -> String {
        match self.reading {
            0 => self.placed.to_string(),
            reading => format!("{} +{reading}", self.placed),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct FolderCount {
    folder: String,
    photos: PlacedAndReading,
    subfolders: Vec<(String, PlacedAndReading)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct DeskCounts {
    all: usize,
    edited: usize,
    recent: usize,
    folders: Vec<FolderCount>,
    opened: usize,
    chips_in_collection: [usize; Chip::ALL.len()],
    untagged: usize,
    tagged: HashMap<TagId, usize>,
}

type CountsKey = (
    LibraryRevision,
    HourNumber,
    Vec<String>,
    Collection,
    TagFilter,
);

type TargetsKey = (LibraryRevision, (SelectionVersion, Option<PhotoId>));

type RowsKey = (crate::kept::Version, u32, Group, TileSize);

pub(crate) struct Desk {
    pub(crate) collection: Collection,
    pub(crate) chip: Chip,
    pub(crate) query: TextEdit,
    pub(crate) group: Group,
    pub(crate) sort: Sort,
    pub(crate) focus: Option<PhotoId>,
    anchor: Option<PhotoId>,
    pub(crate) preview: bool,
    pub(crate) tag_filter: TagFilter,
    pub(crate) tag_picker: Option<TagPicker>,
    pub(crate) tag_picker_text: TextEdit,
    pub(crate) tag_rename: Option<TagRename>,
    pub(crate) tag_rename_text: TextEdit,
    tags_on_the_targets: Kept<TargetsKey, TagsOn>,
    last_added_tags: Vec<TagId>,
    pub(crate) undo_steps: UndoSteps,
    selection_checked_against: Option<Versioned<Shown>>,
    where_the_focus_left: FocusGap,
    collapsed: HashSet<String>,
    scans: Jobs<String, Vec<(String, String)>>,
    scanned: bool,
    meta_jobs: Jobs<PhotoId, (PhotoId, Meta)>,
    meta_found: Vec<(PhotoId, Meta)>,
    meta_commits: OncePer,
    counts: Kept<CountsKey, DeskCounts>,
    rows: Kept<RowsKey, Vec<Item>>,
    grid_scroll_y: Rc<std::cell::Cell<f32>>,
    centre_the_focus: bool,
    leaving: LeavingTiles,
}

impl Desk {
    pub(crate) fn in_flight(&self) -> bool {
        self.scans.busy() || self.meta_jobs.busy()
    }

    pub(crate) fn editor_closed(&mut self, photo: Option<PhotoId>) {
        if photo.is_some() {
            self.focus = photo;
            self.centre_the_focus = true;
        }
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
            tag_filter: TagFilter::Off,
            tag_picker: None,
            tag_picker_text: TextEdit::default(),
            tag_rename: None,
            tag_rename_text: TextEdit::default(),
            tags_on_the_targets: Kept::new(crate::test_seam::Seen::TagsOnTheTargetsCounted),
            last_added_tags: Vec::new(),
            undo_steps: UndoSteps::default(),
            selection_checked_against: None,
            where_the_focus_left: FocusGap::default(),
            collapsed: HashSet::new(),
            scans: wake.pool("prism-scan", 1),
            scanned: false,
            meta_jobs: wake.pool("prism-meta", 2),
            meta_found: Vec::new(),
            meta_commits: OncePer::new(META_COMMIT_INTERVAL),
            counts: Kept::new(crate::test_seam::Seen::DeskCountsComputed),
            rows: Kept::new(crate::test_seam::Seen::DeskRowsLaidOut),
            grid_scroll_y: Rc::default(),
            centre_the_focus: false,
            leaving: LeavingTiles::default(),
        }
    }
}

fn folder_prefix(folder: &str) -> String {
    let mut f = folder.trim_end_matches(MAIN_SEPARATOR).to_string();
    f.push(MAIN_SEPARATOR);
    f
}

fn under(uri: &str, folder: &str) -> bool {
    uri.strip_prefix(folder.trim_end_matches(MAIN_SEPARATOR))
        .is_some_and(|rest| rest.starts_with(MAIN_SEPARATOR))
}

pub(super) fn folder_name(folder: &str) -> String {
    Path::new(folder)
        .file_name()
        .map_or_else(|| folder.to_string(), |n| n.to_string_lossy().into_owned())
}

pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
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
                s.lib
                    .add_photos(&found, OncePlaced::SayAddedFrom { folder });
            }
            Err(e) => s.toast_what_happened(format!("Can't read {folder}: {e}"), ToastKind::Error),
        }
        changed = true;
    }
    for (_, r) in s.lib.desk.meta_jobs.take_done() {
        match r {
            Ok((id, m)) if s.lib.library.meta(id) != Some(&m) => {
                s.lib.desk.meta_found.push((id, m));
            }
            Ok(_) => {}
            Err(why) => eprintln!("prism: no capture details read: {why}"),
        }
    }
    queue_meta_to_read(s);
    let reading_settled = !s.lib.library.has_meta_to_read() && !s.lib.desk.meta_jobs.busy();
    changed |= commit_meta_read(s, reading_settled, clock, tx);
    s.lib.library.save_meta_read(reading_settled);
    changed |= tagging::close_the_picker_once_the_selection_moves_on(s);
    changed |= keep_only_photos_in_view_selected(s);
    changed |= start_fading_the_leaving_tiles(s, tx);
    screen::centre_the_photo_the_editor_closed(s, tx);
    changed
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FocusGap {
    before: Option<PhotoId>,
    after: Option<PhotoId>,
}

impl FocusGap {
    fn around(left: PhotoId, shown_before: &Shown, in_view: &HashSet<PhotoId>) -> Self {
        let order = shown_before.ids();
        let Some(at) = order.iter().position(|id| *id == left) else {
            return Self::default();
        };
        let still_in_view = |id: &&PhotoId| in_view.contains(id);
        Self {
            before: order[..at].iter().rev().find(still_in_view).copied(),
            after: order[at..].iter().find(still_in_view).copied(),
        }
    }

    fn stepped_from(self, by: isize) -> Option<PhotoId> {
        match by < 0 {
            true => self.before.or(self.after),
            false => self.after.or(self.before),
        }
    }
}

fn keep_only_photos_in_view_selected(s: &mut State) -> bool {
    let waits_for_an_answer = s.lib.confirm.is_some() || s.desk.popup_request.is_some();
    if s.lib.screen() != Screen::Library || waits_for_an_answer {
        return false;
    }
    let shown = shown(s);
    let lib = &mut s.lib;
    let shown_before = (lib.desk.selection_checked_against).replace(shown.clone());
    if (shown_before.as_ref()).is_some_and(|before| before.version() == shown.version()) {
        return false;
    }
    let in_view: HashSet<PhotoId> = shown.photos.iter().map(|p| p.id).collect();
    let selected = lib.selection.len();
    lib.selection.keep_only(&in_view);
    tagging::keep_the_picker_open_over_photos_that_left_the_view(lib);
    let focused = lib.desk.focus;
    lib.desk.focus = focused.filter(|id| in_view.contains(id));
    if let (Some(left), None, Some(before)) = (focused, lib.desk.focus, shown_before) {
        lib.desk.where_the_focus_left = FocusGap::around(left, &before, &in_view);
    }
    lib.selection.len() != selected || lib.desk.focus != focused
}

fn commit_meta_read(s: &mut State, reading_settled: bool, clock: f64, tx: &mut Tx) -> bool {
    let lib = &mut s.lib;
    let nothing_found = lib.desk.meta_found.is_empty();
    if nothing_found || !(reading_settled || lib.desk.meta_commits.is_due(clock, tx)) {
        return false;
    }
    lib.desk.meta_commits.took_its_turn(clock);
    for (id, meta) in lib.desk.meta_found.drain(..) {
        lib.library.set_meta(id, meta);
    }
    true
}

fn queue_meta_to_read(s: &mut State) {
    if !s.lib.library.has_meta_to_read() {
        return;
    }
    let queued = s.lib.desk.meta_jobs.queued();
    if queued > META_QUEUED_REFILLED_BELOW {
        return;
    }
    for job in s
        .lib
        .library
        .take_meta_to_read(META_QUEUED_AT_MOST - queued)
    {
        s.lib.desk.meta_jobs.push_back(
            job.id,
            Box::new(move || match read_meta(&job) {
                Ok(meta) => Ok((job.id, meta)),
                Err(e) => Err(format!("{}: {e}", job.uri)),
            }),
        );
    }
}

fn when_of(p: &Photo) -> i64 {
    p.meta.as_ref().and_then(Meta::when).unwrap_or(p.added)
}

fn recent(p: &Photo, this_hour: HourNumber) -> bool {
    p.added >= this_hour.hours_before(RECENT_HOURS).first_second()
}

fn in_linked_folder(p: &Photo, folders: &[String]) -> bool {
    folders.iter().any(|f| under(&p.uri, f))
}

fn in_collection(
    collection: &Collection,
    p: &Photo,
    folders: &[String],
    this_hour: HourNumber,
) -> bool {
    match collection {
        Collection::All => true,
        Collection::Edited => p.edited,
        Collection::Recent => recent(p, this_hour),
        Collection::Folder(f) => under(&p.uri, f),
        Collection::Opened => !in_linked_folder(p, folders),
    }
}

fn matches_query(p: &Photo, q: &str, tags_that_match: &BTreeSet<TagId>) -> bool {
    if q.is_empty() || p.name.to_lowercase().contains(q) || !p.tags.is_disjoint(tags_that_match) {
        return true;
    }
    let Some(m) = &p.meta else {
        return false;
    };
    let lens = m.shot.as_ref().and_then(|x| x.lens.as_ref());
    m.camera().is_some_and(|c| c.to_lowercase().contains(q))
        || lens.is_some_and(|l| l.to_lowercase().contains(q))
}

fn query(s: &State) -> DeskQuery {
    let desk = &s.lib.desk;
    DeskQuery {
        collection: desk.collection.clone(),
        chip: desk.chip,
        text: desk.query.text.trim().to_lowercase(),
        sort: desk.sort,
        folders: s.app_data.linked_folders().to_vec(),
        tag_filter: desk.tag_filter.clone(),
    }
}

fn matching(lib: &Library, q: &DeskQuery, this_hour: HourNumber) -> impl Fn(&&Photo) -> bool {
    let tags_that_match: BTreeSet<TagId> = (lib.tags().last_used_first().iter())
        .filter(|t| t.name.ignoring_case().contains(&q.text))
        .map(|t| t.id)
        .collect();
    move |p| {
        in_collection(&q.collection, p, &q.folders, this_hour)
            && q.chip.keeps(p)
            && q.tag_filter.keeps(p)
            && matches_query(p, &q.text, &tags_that_match)
    }
}

pub(super) fn select(lib: &Library, q: &DeskQuery, this_hour: HourNumber) -> Shown {
    let mut out: Vec<&Photo> = lib.placed().filter(matching(lib, q, this_hour)).collect();
    match q.sort {
        Sort::Taken => out.sort_by_cached_key(|p| std::cmp::Reverse((when_of(p), p.id))),
        Sort::Added => out.sort_by_key(|p| std::cmp::Reverse((p.added, p.id))),
        Sort::Name => out.sort_by_cached_key(|p| p.name.to_lowercase()),
    }
    let day_taken = |p: &Photo| (q.sort == Sort::Taken).then(|| DayNumber::of(when_of(p)));
    Shown {
        photos: out
            .into_iter()
            .map(|p| ShownPhoto::of(p, day_taken(p)))
            .collect(),
    }
}

pub(super) fn reading(lib: &Library, q: &DeskQuery, this_hour: HourNumber) -> usize {
    lib.held().filter(matching(lib, q, this_hour)).count()
}

pub(crate) fn shown(s: &State) -> Versioned<Shown> {
    s.lib.shown(ShownQuery::Desk(query(s)))
}

fn reading_shown(s: &State) -> usize {
    s.lib.reading(ShownQuery::Desk(query(s)))
}

fn count(
    lib: &Library,
    folders: &[String],
    collection: &Collection,
    tag_filter: &TagFilter,
    this_hour: HourNumber,
) -> DeskCounts {
    let mut counts = DeskCounts {
        folders: folders
            .iter()
            .map(|f| FolderCount {
                folder: f.clone(),
                ..FolderCount::default()
            })
            .collect(),
        ..DeskCounts::default()
    };
    let mut subfolders: Vec<std::collections::BTreeMap<&str, PlacedAndReading>> =
        vec![Default::default(); folders.len()];
    let prefixes: Vec<String> = folders.iter().map(|f| folder_prefix(f)).collect();
    for p in lib.photos_placed_or_held() {
        let held = lib.is_held(p.id);
        for (i, prefix) in prefixes.iter().enumerate() {
            let Some(rest) = p.uri.strip_prefix(prefix.as_str()) else {
                continue;
            };
            counts.folders[i].photos.add(held);
            if let Some((first, _)) = rest.split_once(MAIN_SEPARATOR) {
                subfolders[i]
                    .entry(&p.uri[..prefix.len() + first.len()])
                    .or_default()
                    .add(held);
            }
        }
        if held {
            continue;
        }
        counts.all += 1;
        counts.edited += usize::from(p.edited);
        counts.recent += usize::from(recent(p, this_hour));
        counts.opened += usize::from(!in_linked_folder(p, folders));
        if in_collection(collection, p, folders, this_hour) {
            for (n, chip) in counts.chips_in_collection.iter_mut().zip(Chip::ALL) {
                *n += usize::from(tag_filter.keeps(p) && chip.keeps(p));
            }
            counts.untagged += usize::from(p.tags.is_empty());
            for &tag in &p.tags {
                *counts.tagged.entry(tag).or_default() += 1;
            }
        }
    }
    for (f, subs) in counts.folders.iter_mut().zip(subfolders) {
        f.subfolders = subs
            .into_iter()
            .map(|(subfolder, photos)| (subfolder.to_string(), photos))
            .collect();
    }
    counts
}

fn counts(s: &State) -> Versioned<DeskCounts> {
    let lib = &s.lib.library;
    let folders = s.app_data.linked_folders();
    let (collection, tag_filter) = (&s.lib.desk.collection, &s.lib.desk.tag_filter);
    let this_hour = HourNumber::now();
    let key = (
        lib.revision(),
        this_hour,
        folders.to_vec(),
        collection.clone(),
        s.lib.desk.tag_filter.clone(),
    );
    s.lib.desk.counts.get(key, || {
        count(lib, folders, collection, tag_filter, this_hour)
    })
}

pub(crate) fn press_photo(s: &mut State, id: PhotoId, mods: rune::Mods) {
    let order = shown(s).ids();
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
    let order = shown(s).ids();
    if order.is_empty() {
        return;
    }
    let place_of = |id: PhotoId| order.iter().position(|x| *x == id);
    let next = match s.lib.desk.focus.and_then(place_of) {
        Some(i) => (i as isize + by).clamp(0, order.len() as isize - 1) as usize,
        None => (s.lib.desk.where_the_focus_left.stepped_from(by))
            .and_then(place_of)
            .unwrap_or(0),
    };
    let id = order[next];
    s.lib.selection.set_all([id]);
    s.lib.desk.anchor = Some(id);
    s.lib.desk.focus = Some(id);
}

pub(crate) fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let m = ev.mods;
    let plain = !m.cmd && !m.ctrl && !m.alt;
    if s.desk.popup_request.is_some() {
        return ev.key == Key::Escape && crate::desktop::dismiss_popup_menu(s, tx);
    }
    let a_dialog_takes_the_keys = s.lib.confirm.is_some() || s.lib.desk.tag_rename.is_some();
    if a_dialog_takes_the_keys {
        return false;
    }
    match &ev.key {
        Key::Command(c) if c.eq_ignore_ascii_case(&'o') && m.shift => open_folder(s, tx),
        Key::Command(c) if c.eq_ignore_ascii_case(&'o') => open_files(s, tx),
        Key::Command(c) if c.eq_ignore_ascii_case(&'f') => tx.focus("desk-lib-search", true),
        Key::Command(c) if c.eq_ignore_ascii_case(&'a') => {
            let ids = shown(s).ids();
            s.lib.selection.set_all(ids);
        }
        Key::Command(c) if c.eq_ignore_ascii_case(&'c') => copy_edits(s),
        Key::Command(c) if c.eq_ignore_ascii_case(&'v') => ask_paste(s),
        Key::Command(c) if c.eq_ignore_ascii_case(&'e') && !s.export_running() => ask_export(s),
        Key::Command(c) if c.eq_ignore_ascii_case(&'z') && !m.shift => undo::undo(s),
        Key::Command('=' | '+') => {
            resize_tiles(s, s.settings.library_tile_size.larger(), tx);
        }
        Key::Command('-' | '_') => {
            resize_tiles(s, s.settings.library_tile_size.smaller(), tx);
        }
        Key::Text(t) if plain && m.shift && t.eq_ignore_ascii_case("t") => {
            tagging::repeat_the_last_tags(s);
        }
        Key::Text(t) if plain && t.eq_ignore_ascii_case("t") => tagging::open_picker(s, tx),
        Key::Escape if s.lib.desk.tag_picker.is_some() => tagging::close_picker(s),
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
        Key::Delete if plain && !s.lib.selection.is_empty() => {
            s.lib.confirm = Some(LibraryConfirm::Delete)
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo_named(name: &str) -> Photo {
        Photo {
            id: PhotoId::for_test(1),
            uri: format!("fake:{name}"),
            name: name.into(),
            added: 0,
            source: None,
            edited: false,
            key: None,
            aspect: None,
            meta: None,
            tags: Default::default(),
        }
    }

    #[test]
    fn the_raw_chip_keeps_every_kind_of_raw_the_app_opens() {
        for name in ["a.dng", "a.CR3", "a.crw", "a.3fr", "a.iiq", "a.x3f"] {
            assert_eq!(media::MediaKind::of("", name), media::MediaKind::Raw);
            assert!(Chip::Raw.keeps(&photo_named(name)), "{name}");
        }
        assert!(!Chip::Raw.keeps(&photo_named("a.jpg")));
    }

    #[test]
    fn the_info_panels_preview_of_a_very_tall_photo_keeps_its_own_shape_limit() {
        let tall = Photo {
            aspect: Some(0.1),
            ..photo_named("tall.jpg")
        };
        let (w, h) = info_preview_box(&tall);
        assert_eq!(
            h,
            w / INFO_PREVIEW_ASPECTS_SHOWN.start(),
            "the box is as tall as the panel's limit allows"
        );
        assert!(
            tall.aspect_within(&GRID_ASPECTS_SHOWN) < *INFO_PREVIEW_ASPECTS_SHOWN.start(),
            "the grid's limit is wider"
        );
    }

    #[test]
    fn rows_fill_the_width_and_the_last_row_keeps_its_height() {
        let a = [(1, 1.5), (2, 1.5), (3, 1.0), (4, 1.0)]
            .map(|(id, aspect)| (PhotoId::for_test(id), aspect));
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
        assert_eq!(day_label(DayNumber::of(secs)), "12 March 2026");
        assert_eq!(when_label(secs), "12 Mar 2026, 07:42");
        assert_eq!(exif_secs("0000:00:00 00:00:00"), None);
        assert_eq!(exif_secs("2026:03:12 25:61:00"), None);
    }

    #[test]
    fn a_folder_holds_what_is_under_it_and_not_its_namesake_siblings() {
        let sep = MAIN_SEPARATOR;
        let root = format!("{sep}p{sep}Trip");
        assert!(under(&format!("{root}{sep}a.jpg"), &root));
        assert!(!under(&format!("{sep}p{sep}Trip 2{sep}a.jpg"), &root));
    }
}
