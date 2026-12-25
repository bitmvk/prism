use super::*;
use crate::DialogTone;
use crate::IconId;
use crate::UiIcon;
use crate::chrome::Unavailable;
use crate::desktop::selected_fill;
use crate::frame_metrics::Measured;
use crate::{ButtonFeel, IntoButton};
use rune::{PopupItem, PopupMenu};
use tagging::{TagSpread, TagsOn};

pub(super) const SIDEBAR_W: f32 = 236.0;
pub(super) const INFO_W: f32 = 284.0;
pub(super) const TOOLBAR_H: f32 = 44.0;
pub(super) const STATUS_H: f32 = 26.0;
pub(super) const SIDE_ROW_H: f32 = 26.0;
pub(super) const SIDE_PAD: f32 = 12.0;
pub(super) const GRID_SCROLL: &str = "desk-lib-grid-scroll";
const SEPARATOR_W: f32 = 1.0;
const GRID_W_BEFORE_THE_FIRST_LAYOUT: f32 = 800.0;
pub(super) const GAP: f32 = 4.0;
pub(super) const TILE_RADIUS: f32 = 3.0;
pub(super) const DAY_H: f32 = 36.0;
pub(super) const GRID_PAD: f32 = 14.0;
pub(super) const GRID_ASPECTS_SHOWN: std::ops::RangeInclusive<f32> = 0.3..=4.0;
pub(super) const INFO_PREVIEW_ASPECTS_SHOWN: std::ops::RangeInclusive<f32> = 0.5..=2.5;
pub(super) const INFO_PREVIEW_W: f32 = INFO_W - 28.0;

pub(super) fn info_preview_box(p: &Photo) -> (f32, f32) {
    (
        INFO_PREVIEW_W,
        INFO_PREVIEW_W / p.aspect_within(&INFO_PREVIEW_ASPECTS_SHOWN),
    )
}
pub(super) const DESK_PREVIEW_PX: f32 = 2048.0;
pub(super) const FONT: TextStyle = TextStyle::new(12.5, 400.0);
pub(super) const FONT_STRONG: TextStyle = TextStyle::new(12.5, 600.0);
pub(super) const SMALL: TextStyle = TextStyle::new(11.5, 400.0);
pub(super) const SECTION: TextStyle = TextStyle::new(11.0, 600.0);
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Item {
    Day {
        label: String,
        count: usize,
    },
    Row {
        h: f32,
        tiles: Vec<(PhotoId, f32, f32)>,
    },
}

impl Item {
    pub(super) fn height(&self) -> f32 {
        match self {
            Item::Day { .. } => DAY_H,
            Item::Row { h, .. } => h + GAP,
        }
    }

    fn photos(&self) -> impl Iterator<Item = PhotoId> + '_ {
        let tiles = match self {
            Item::Day { .. } => &[][..],
            Item::Row { tiles, .. } => tiles,
        };
        tiles.iter().map(|(id, ..)| *id)
    }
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

pub(super) fn items(s: &State, photos: &[ShownPhoto], width: f32) -> Vec<Item> {
    let target = s.settings.library_tile_size.row_target_height();
    let day_of = |p: &ShownPhoto| p.day_taken_when_sorted_by_it;
    if s.lib.desk.group == Group::None || s.lib.desk.sort != Sort::Taken {
        let a: Vec<(PhotoId, f32)> = photos
            .iter()
            .map(|p| (p.id, p.aspect_within(&GRID_ASPECTS_SHOWN)))
            .collect();
        return justify(&a, width, target, GAP);
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < photos.len() {
        let day = day_of(&photos[i]);
        let mut j = i;
        while j < photos.len() && day_of(&photos[j]) == day {
            j += 1;
        }
        out.push(Item::Day {
            label: day_label(day.expect("photos sorted by capture time carry its day")),
            count: j - i,
        });
        let a: Vec<(PhotoId, f32)> = photos[i..j]
            .iter()
            .map(|p| (p.id, p.aspect_within(&GRID_ASPECTS_SHOWN)))
            .collect();
        out.extend(justify(&a, width, target, GAP));
        i = j;
    }
    out
}

pub(super) fn section(title: &str) -> El {
    let t = tok::theme(true);
    row().w_full().h(28.0).px(SIDE_PAD).center_y().child(
        text(title.to_string())
            .font(SECTION)
            .color(t.text_secondary)
            .grow(1.0),
    )
}

pub(super) fn side_row(
    s: &State,
    key: String,
    icon_id: UiIcon,
    label: String,
    count: Option<String>,
    on: bool,
    indent: f32,
) -> El {
    let t = tok::theme(true);
    row()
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
        .into_button(key, label.clone(), ButtonFeel::Row)
        .selected(on)
        .el()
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
        .children(count.map(|n| text(n).font(SMALL).color(t.text_secondary).a11y_hidden()))
}

pub(super) fn open_button<'i>(
    s: &State,
    key: &str,
    icon_id: impl Into<IconId<'i>>,
    label: &str,
    chord: &str,
) -> El {
    let t = tok::theme(true);
    row()
        .w_full()
        .h(30.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(Color::WHITE.alpha(0.05))
        .border(1.0, Color::WHITE.alpha(0.08))
        .into_button(key, label, ButtonFeel::OpenFile)
        .help(format!("{label} ({chord})"))
        .el()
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

pub(super) fn sidebar(s: &State) -> El {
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
                UiIcon::Grid,
                "All photos".into(),
                Some(counts.all.to_string()),
                *current == Collection::All,
                0.0,
            )
            .on_press(pick(Collection::All)),
        )
        .child(
            side_row(
                s,
                "desk-lib-edited".into(),
                UiIcon::Edit,
                "Edited".into(),
                Some(counts.edited.to_string()),
                *current == Collection::Edited,
                0.0,
            )
            .on_press(pick(Collection::Edited)),
        )
        .child(
            side_row(
                s,
                "desk-lib-recent".into(),
                UiIcon::History,
                "Recently added".into(),
                Some(counts.recent.to_string()),
                *current == Collection::Recent,
                0.0,
            )
            .on_press(pick(Collection::Recent)),
        )
        .child(
            row().w_full().child(section("FOLDERS").grow(1.0)).child(
                el().size(22.0, 22.0)
                    .mr(6.0)
                    .radius(5.0)
                    .center()
                    .into_button("desk-lib-add-folder", "Open folder", ButtonFeel::Row)
                    .help("Open folder (Ctrl+Shift+O)")
                    .el()
                    .child(icon(s, UiIcon::Add, 13.0).a11y_hidden())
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
    for FolderCount {
        folder: f,
        photos,
        subfolders: subs,
    } in &counts.folders
    {
        let count = photos.label();
        let open = !s.lib.desk.collapsed.contains(f);
        let folder = f.clone();
        let toggle_key = f.clone();
        let mut head = side_row(
            s,
            folder_row_key(f),
            UiIcon::Folder,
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
                el().size(18.0, 18.0)
                    .center()
                    .rotate(if open {
                        0.0
                    } else {
                        -std::f32::consts::FRAC_PI_2
                    })
                    .into_button(
                        folder_toggle_key(f),
                        if open { "Collapse" } else { "Expand" },
                        ButtonFeel::Plain,
                    )
                    .el()
                    .child(icon(s, UiIcon::Chevron, 11.0).opacity(0.7).a11y_hidden())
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
                        folder_row_key(sub),
                        UiIcon::Folder,
                        folder_name(sub),
                        Some(n.label()),
                        *current == Collection::Folder(sub.clone()),
                        16.0,
                    )
                    .on_press(pick(Collection::Folder(sub.clone()))),
                );
            }
        }
    }
    list = list.children(super::tags_ui::sidebar_section(s, &counts));
    if counts.opened > 0 {
        list = list.child(section("OPENED FILES")).child(
            side_row(
                s,
                "desk-lib-opened".into(),
                UiIcon::Image,
                "Opened files".into(),
                Some(counts.opened.to_string()),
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
                        UiIcon::Folder,
                        "Open folder…",
                        "Ctrl+Shift+O",
                    )
                    .on_press(open_folder),
                )
                .child(
                    open_button(
                        s,
                        "desk-lib-open-files",
                        UiIcon::Image,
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
                    .h(28.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(5.0)
                    .into_button(
                        crate::library_ui::keys::LIBRARY_SETTINGS,
                        "Settings",
                        ButtonFeel::Row,
                    )
                    .el()
                    .child(icon(s, UiIcon::Settings, 14.0).a11y_hidden())
                    .child(text("Settings").font(FONT).color(t.text).a11y_hidden())
                    .on_press(crate::settings_ui::open),
            ),
        )
}

pub(super) fn title(s: &State) -> String {
    let collection = collection_title(s);
    match &s.lib.desk.tag_filter {
        TagFilter::Off => collection,
        TagFilter::Untagged => format!("{collection} · Untagged"),
        TagFilter::Every(tags) => (s.lib.library.tags().by_name().iter())
            .filter(|t| tags.contains(&t.id))
            .fold(collection, |title, t| format!("{title} · {}", t.name)),
    }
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

pub(super) fn chip(key: String, label: &str, on: bool) -> El {
    let t = tok::theme(true);
    el().h(24.0)
        .px(10.0)
        .center()
        .radius(12.0)
        .fill(if on {
            tok::accent(0, true)
        } else {
            Color::WHITE.alpha(0.06)
        })
        .into_button(key, label, ButtonFeel::Chip)
        .selected(on)
        .el()
        .child(
            text(label.to_string())
                .font(SMALL)
                .color(if on { Color::WHITE } else { t.text })
                .a11y_hidden(),
        )
}

pub(super) fn toolbar(s: &State, shown: usize) -> El {
    let t = tok::theme(true);
    let search = row()
        .key("desk-lib-search-box")
        .w(240.0)
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(crate::desktop::main_background())
        .border(1.0, Color::WHITE.alpha(0.1))
        .child(icon(s, UiIcon::Search, 13.0).opacity(0.6).a11y_hidden())
        .child(
            text_input(&s.lib.desk.query, FONT)
                .key("desk-lib-search")
                .single_line()
                .label("Search photos")
                .placeholder("Search name, tag, camera", t.text_secondary)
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
            .h(26.0)
            .px(8.0)
            .center_y()
            .radius(5.0)
            .into_button(key.to_string(), label.clone(), ButtonFeel::Row)
            .help(help.to_string())
            .el()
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
                    text(title(s))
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

const REMOVED_PHOTO: &str = "Removed";

fn tile_of_a_photo_removed_since_the_grid_was_laid_out(x: f32, w: f32, h: f32) -> El {
    let t = tok::theme(true);
    el().pin(Some(x), Some(0.0), None, None)
        .size(w, h)
        .radius(3.0)
        .fill(t.card)
        .center()
        .role("img")
        .label(REMOVED_PHOTO)
        .child(text(REMOVED_PHOTO).font(SMALL).color(t.text_secondary))
}

pub(super) fn tile(s: &State, p: &Photo, x: f32, w: f32, h: f32, scale: f32, spot: TileSpot) -> El {
    let t = tok::theme(true);
    let id = p.id;
    let image = s
        .lib
        .thumbs
        .record_demand(&ThumbKey::Library(id), w.max(h) * scale, spot);
    let selected = s.lib.selection.contains(id);
    let focused = s.lib.desk.focus == Some(id);
    let missing = s.lib.missing.contains(&id);
    let mut c = glides_to_its_place(el(), id)
        .pin(Some(x), Some(0.0), None, None)
        .size(w, h)
        .radius(TILE_RADIUS)
        .clip_rounded(TILE_RADIUS)
        .into_button(
            ThumbKey::Library(id).cell_key(),
            image.label_for(&p.name),
            ButtonFeel::Plain,
        )
        .selected(selected)
        .el()
        .opacity(if missing { 0.45 } else { 1.0 })
        .child(
            thumb_in(
                s,
                el().w_full().h_full().fill(t.card),
                &image,
                SurfaceFit::Fill,
            )
            .a11y_hidden(),
        )
        .on_press(move |s: &mut State, tx: &mut Tx| press_photo(s, id, tx.mods()))
        .on_double_press(move |s: &mut State| open_photo(s, id))
        .on_secondary_press(move |s: &mut State, at: rune::PointerPress, tx: &mut Tx| {
            photo_menu(s, id, at, tx)
        });
    if is_raw_name(&p.name) {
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
                .child(icon(s, UiIcon::Edit, 11.0))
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

const TAG_ITEM: &str = "tag-";
const TAGS_IN_THE_MENU: usize = 8;

fn tags_menu(s: &State, photos: &[PhotoId]) -> PopupMenu {
    let tags = s.lib.library.tags();
    let last_used: HashSet<TagId> = (tags.last_used_first().iter())
        .take(TAGS_IN_THE_MENU)
        .map(|t| t.id)
        .collect();
    let on = TagsOn::the(photos, &s.lib.library);
    let mut menu = PopupMenu::new();
    for tag in tags.by_name() {
        if !last_used.contains(&tag.id) {
            continue;
        }
        let spread = on.spread(tag.id);
        let title = match spread {
            TagSpread::Partial(n) => format!("{} ({n} of {})", tag.name, on.photos),
            TagSpread::Absent | TagSpread::Complete => tag.name.to_string(),
        };
        menu = menu.item(
            PopupItem::new(format!("{TAG_ITEM}{}", tag.id), title)
                .checked(spread == TagSpread::Complete),
        );
    }
    if !tags.is_empty() {
        menu = menu.separator();
    }
    menu.item(with_shortcut("tags", "Edit tags…", "t"))
}

fn with_shortcut(id: &str, title: &str, shortcut: &str) -> PopupItem {
    let shortcut = shortcut
        .parse()
        .unwrap_or_else(|e| panic!("the menu's own shortcut {shortcut} is valid: {e}"));
    PopupItem::new(id, title).key_equivalent(shortcut)
}

fn photo_menu_items(s: &State, photos: &[PhotoId]) -> PopupMenu {
    let any_edited = photos
        .iter()
        .any(|&id| s.lib.library.get(id).is_some_and(|p| p.edited));
    let paste = with_shortcut("paste", "Paste edits", "ctrl+v").enabled(s.lib.copied.is_some());
    let reset = PopupItem::new("reset", "Reset edits…").enabled(any_edited);
    let export = with_shortcut("export", "Export…", "ctrl+e").enabled(!s.export_running());
    let remove = with_shortcut("remove", "Remove from library…", "delete").destructive(true);
    let tags = tags_menu(s, photos);
    if let [_] = photos {
        return PopupMenu::new()
            .item(with_shortcut("edit", "Edit", "enter"))
            .item(with_shortcut("preview", "Preview", "space"))
            .separator()
            .submenu("Tags", tags)
            .separator()
            .item(with_shortcut("copy", "Copy edits", "ctrl+c").enabled(any_edited))
            .item(paste)
            .item(reset)
            .separator()
            .item(export)
            .item(PopupItem::new("show", "Show in folder"))
            .separator()
            .item(remove);
    }
    PopupMenu::new()
        .item(PopupItem::new("count", format!("{} photos", photos.len())).enabled(false))
        .submenu("Tags", tags)
        .separator()
        .item(paste)
        .item(reset)
        .separator()
        .item(export)
        .separator()
        .item(remove)
}

pub(super) fn photo_menu(s: &mut State, id: PhotoId, at: rune::PointerPress, tx: &mut Tx) {
    if !s.lib.selection.contains(id) {
        press_photo(s, id, rune::Mods::default());
    }
    s.lib.desk.focus = Some(id);
    let photos = s.lib.selection.ids().to_vec();
    tx.popup_menu(
        photo_menu_items(s, &photos),
        at,
        move |s: &mut State, picked: Option<&str>, tx: &mut Tx| {
            let Some(picked) = picked else {
                return;
            };
            if let Some(tag) = picked.strip_prefix(TAG_ITEM).and_then(|t| t.parse().ok()) {
                super::tagging::toggle_and_say_so(s, &photos, tag);
                return;
            }
            match picked {
                "edit" => open_photo(s, id),
                "preview" => s.lib.desk.preview = true,
                "tags" => super::tagging::open_picker(s, tx),
                "show" => show_in_folder(s, id, tx),
                "copy" => copy_edits(s),
                "paste" => ask_paste(s),
                "reset" => s.lib.confirm = Some(LibraryConfirm::Reset),
                "export" => ask_export(s),
                "remove" => s.lib.confirm = Some(LibraryConfirm::Delete),
                unknown => unreachable!("the photo menu has no item {unknown}"),
            }
        },
    );
}

pub(super) fn show_in_folder(s: &mut State, id: PhotoId, tx: &mut Tx) {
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

fn row_key(items: &[Item], at: usize) -> String {
    match items.get(at) {
        Some(Item::Day { label, .. }) => format!("desk-lib-day-{label}"),
        Some(Item::Row { h, tiles }) if !tiles.is_empty() => {
            row_of_tiles_key("desk-lib-row", tiles[0].0, *h)
        }
        _ => crate::library_ui::keys::desk_lib_item(at),
    }
}

fn laid_out(s: &State, shown: &Versioned<Shown>, width: f32) -> Versioned<Vec<Item>> {
    let size = s.settings.library_tile_size;
    s.lib.desk.rows.get(
        (shown.version(), width.to_bits(), s.lib.desk.group, size),
        || items(s, &shown.photos, width),
    )
}

fn grid_width(s: &State) -> f32 {
    let Measured::Measured([window_width, _]) = s.metrics.window else {
        return GRID_W_BEFORE_THE_FIRST_LAYOUT;
    };
    let beside_the_photos = SIDEBAR_W + INFO_W + 2.0 * (SEPARATOR_W + GRID_PAD);
    (window_width - beside_the_photos).max(1.0)
}

fn key_of_the_row_with(items: &[Item], photo: PhotoId) -> Option<String> {
    let its_row = (items.iter()).position(|item| item.photos().any(|id| id == photo))?;
    Some(row_key(items, its_row))
}

pub(super) fn centre_the_photo_the_editor_closed(s: &mut State, tx: &mut Tx) {
    if s.lib.screen() != Screen::Library || !std::mem::take(&mut s.lib.desk.centre_the_focus) {
        return;
    }
    let desk = &s.lib.desk;
    let photo = (desk.focus).or_else(|| desk.where_the_focus_left.stepped_from(1));
    let items = laid_out(s, &shown(s), grid_width(s));
    if let Some(its_row) = photo.and_then(|photo| key_of_the_row_with(&items, photo)) {
        tx.scroll_center_in_instant(GRID_SCROLL, its_row);
    }
}

fn photo_to_hold_in_place(s: &State, items: &[Item]) -> Option<PhotoId> {
    let in_view = s.lib.thumbs.rows_in_view();
    let photos_in_view: Vec<PhotoId> = (items.get(in_view)?.iter())
        .flat_map(Item::photos)
        .collect();
    (s.lib.desk.focus)
        .filter(|focused| photos_in_view.contains(focused))
        .or_else(|| photos_in_view.first().copied())
}

pub(super) fn resize_tiles(s: &mut State, to: TileSize, tx: &mut Tx) {
    if to == s.settings.library_tile_size {
        return;
    }
    let laid_out_last = s.lib.desk.rows.last();
    let held = (laid_out_last.as_ref()).and_then(|(_, items)| photo_to_hold_in_place(s, items));
    s.settings.library_tile_size = to;
    let Some(held) = held else {
        return;
    };
    let items = laid_out(s, &shown(s), grid_width(s));
    let Some(its_row_key) = key_of_the_row_with(&items, held) else {
        return;
    };
    let viewport_top = std::rc::Rc::new(std::cell::Cell::new(0.0));
    let top_read = viewport_top.clone();
    tx.read_layout(GRID_SCROLL, move |_: &mut State, viewport, _| {
        top_read.set(viewport.map_or(0.0, |[_, y, ..]| y));
    });
    let its_tile = ThumbKey::Library(held).cell_key();
    tx.read_layout(its_tile, move |_: &mut State, tile, tx: &mut Tx| {
        if let Some([_, y, ..]) = tile {
            tx.scroll_key_to(its_row_key, y - viewport_top.get());
        }
    });
}

pub(super) fn grid(s: &State, shown: &Versioned<Shown>, scale: f32) -> El {
    let items = laid_out(s, shown, grid_width(s));
    let scroll_y = s.lib.desk.grid_scroll_y.clone();
    let key_items = items.clone();
    let build_items = items.clone();
    col()
        .key(GRID_SCROLL)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .on_scroll_offset(move |at| scroll_y.set(at.offset[1]))
        .child(rows_of_photos(
            col()
                .key("desk-lib-grid")
                .w_full()
                .px(GRID_PAD)
                .pb(72.0)
                .virtual_rows(
                    items.len(),
                    s.settings.library_tile_size.row_target_height(),
                    move |_: &State, i| row_key(&key_items, i).into(),
                    move |s: &State, i| match build_items.get(i) {
                        Some(Item::Day { label, count }) => day_head(label, *count),
                        Some(Item::Row { h, tiles }) => row_of_tiles(s, tiles, *h, scale, i),
                        None => el(),
                    },
                )
                .virtual_rows_version(items.version()),
        ))
}

fn row_of_tiles(s: &State, tiles: &[(PhotoId, f32, f32)], h: f32, scale: f32, at: usize) -> El {
    let tiles = tiles.iter().map(|&(id, x, w)| match s.lib.library.get(id) {
        Some(p) => tile(s, p, x, w, h, scale, TileSpot::ListRow(at)),
        None => tile_of_a_photo_removed_since_the_grid_was_laid_out(x, w, h),
    });
    el().w_full().h(h + GAP).children(tiles)
}

pub(super) fn day_head(label: &str, count: usize) -> El {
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

pub(crate) fn folder_row_key(folder: &str) -> String {
    format!("desk-lib-folder-{folder}")
}

pub(crate) fn folder_toggle_key(folder: &str) -> String {
    format!("desk-lib-folder-toggle-{folder}")
}

pub(super) fn selection_bar(s: &State) -> Option<El> {
    let n = s.lib.selection.len();
    if n < 2 || s.lib.batch.is_some() {
        return None;
    }
    let t = tok::theme(true);
    let action = |key: &str, label: &str, enabled: bool| {
        el().h(28.0)
            .px(10.0)
            .center()
            .radius(5.0)
            .shown_unavailable(!enabled)
            .into_button(key.to_string(), label.to_string(), ButtonFeel::Row)
            .el()
            .child(
                text(label.to_string())
                    .font(FONT)
                    .color(t.text)
                    .a11y_hidden(),
            )
    };
    Some(
        row()
            .key(crate::library_ui::keys::DESK_LIB_SELECTION_BAR)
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
                action(super::tagging::keys::SELECTION_TAG, "Tags…", true)
                    .on_press(super::tagging::open_picker),
            )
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
                el().size(26.0, 26.0)
                    .center()
                    .radius(5.0)
                    .into_button("desk-lib-sel-clear", "Clear selection", ButtonFeel::Row)
                    .help("Clear selection (Esc)")
                    .el()
                    .child(icon(s, UiIcon::Close, 12.0).a11y_hidden())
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

pub(super) fn info_line(label: &str, value: String) -> El {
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

pub(super) fn info_panel(s: &State, scale: f32) -> El {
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
    let (w, h) = info_preview_box(p);
    let image =
        s.lib
            .thumbs
            .record_demand(&ThumbKey::Library(id), w * scale, TileSpot::AlwaysOnScreen);
    let meta = p.meta.as_ref();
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
    let button = |key: &str, label: &str, tone: DialogTone| {
        crate::value_entry::dialog_button(crate::Look::Pointer, key, label, tone).w_full()
    };
    panel
        .child(thumb_in(
            s,
            el().key("desk-lib-info-preview")
                .w(w)
                .h(h)
                .radius(4.0)
                .fill(t.bg),
            &image,
            SurfaceFit::Fit,
        ))
        .child(
            text(p.name.clone())
                .key(crate::library_ui::keys::DESK_LIB_INFO_NAME)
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
        .child(super::tags_ui::info_section(s))
        .child(el().grow(1.0))
        .child(
            button("desk-lib-info-edit", "Edit photo", DialogTone::Primary)
                .on_press(move |s: &mut State| open_photo(s, id)),
        )
        .child(
            button(
                "desk-lib-info-show",
                "Show in folder",
                DialogTone::Secondary,
            )
            .on_press(move |s: &mut State, tx: &mut Tx| show_in_folder(s, id, tx)),
        )
        .child(
            button("desk-lib-info-export", "Export…", DialogTone::Secondary).on_press(
                move |s: &mut State| {
                    s.lib.selection.set_all([id]);
                    ask_export(s);
                },
            ),
        )
}

pub(super) fn status_bar(s: &State, shown: usize) -> El {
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
            text("Click selects · Shift/Ctrl+click adds · Double-click or Enter edits · Space previews · T tags · Ctrl +/− resizes")
                .font(SMALL)
                .color(t.text_secondary.alpha(0.8))
                .truncate()
                .min_w(0.0),
        )
}

pub(super) fn reading_line(key: &str, reading: usize) -> El {
    let t = tok::theme(true);
    text(format!("Reading {reading} photo{}…", plural(reading)))
        .key(key.to_string())
        .font(SMALL)
        .color(t.text_secondary)
}

pub(super) fn empty(s: &State, reading: usize) -> El {
    let t = tok::theme(true);
    if reading > 0 {
        return col()
            .key(crate::library_ui::keys::DESK_LIB_EMPTY)
            .w_full()
            .grow(1.0)
            .center()
            .gap(12.0)
            .child(
                s.lib
                    .reading_spinner
                    .spinner("desk-lib-reading-spinner", 152.0),
            )
            .child(reading_line("desk-lib-reading", reading));
    }
    col()
        .key(crate::library_ui::keys::DESK_LIB_EMPTY)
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
                        DialogTone::Primary,
                    )
                    .on_press(open_folder),
                )
                .child(
                    crate::value_entry::dialog_button(
                        crate::Look::Pointer,
                        "desk-lib-empty-files",
                        "Open files…",
                        DialogTone::Secondary,
                    )
                    .on_press(open_files),
                ),
        )
        .children(s.lib.library.placed().next().is_some().then(|| {
            text("Nothing here matches. Try another collection, chip or search.")
                .font(SMALL)
                .color(t.text_secondary)
        }))
}

pub(super) fn preview(s: &State) -> Option<[El; 2]> {
    if !s.lib.desk.preview {
        return None;
    }
    let p = s.lib.desk.focus.and_then(|id| s.lib.library.get(id))?;
    let image = s
        .lib
        .thumbs
        .record_preview_demand(&ThumbKey::Library(p.id), DESK_PREVIEW_PX);
    let card = col()
        .key("desk-lib-preview")
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(10.0)
        .items_center()
        .role("dialog")
        .label(image.label_for(&p.name))
        .child(thumb_in(
            s,
            el().w_full().grow(1.0).min_h(0.0),
            &image,
            SurfaceFit::Fit,
        ))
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

pub(crate) fn view(s: &State, area: [f32; 4], scale: f32, avoid: crate::layers::Avoid) -> El {
    let t = tok::theme(true);
    let photos = shown(s);
    let reading = reading_shown(s);
    let body = if photos.photos.is_empty() {
        empty(s, reading)
    } else {
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .children((reading > 0).then(|| {
                reading_line("desk-lib-reading", reading)
                    .px(GRID_PAD)
                    .py(4.0)
            }))
            .child(grid(s, &photos, scale))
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
                .child(toolbar(s, photos.photos.len()))
                .child(
                    el().w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .clip_rounded(0.0)
                        .child(body.h_full())
                        .children(leaving_tiles(s)),
                ),
        );
    if let Some(b) = &s.lib.batch {
        centre = centre.child(batch_bar(b));
    } else if let Some(bar) = selection_bar(s) {
        centre = centre.child(bar);
    }
    centre = centre.children(super::tags_ui::picker(s));
    let main = row()
        .key("desk-lib-main")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(sidebar(s))
        .child(el().w(SEPARATOR_W).h_full().fill(t.separator).a11y_hidden())
        .child(crate::chrome::measures_toast_area(
            centre,
            crate::chrome::ToastAreaPart::DeskLibraryCentre,
        ))
        .child(el().w(SEPARATOR_W).h_full().fill(t.separator).a11y_hidden())
        .child(info_panel(s, scale));
    let mut out = col()
        .key("desk-library")
        .w_full()
        .h_full()
        .pt(area[0])
        .fill(crate::desktop::main_background())
        .child(main)
        .child(status_bar(s, photos.photos.len()));
    if let Some(layers) = preview(s) {
        out = out.children(layers);
    }
    out.children(confirm_layers(s, avoid))
        .children(
            super::tags_ui::rename_dialog(s, avoid)
                .into_iter()
                .flatten(),
        )
        .children(crate::desktop::popup_menu(s))
}
