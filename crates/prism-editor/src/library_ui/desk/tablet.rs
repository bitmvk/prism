use super::screen::grid;
use super::*;
use crate::frame_metrics::Measured;
use crate::tablet::{EDGE, RAIL_THICKNESS, ToolsAt, glass};
use crate::{ButtonFeel, IntoButton, UiIcon};
use rune::{PopupItem, PopupMenu};

const SIDEBAR_W: f32 = 250.0;
const SIDEBAR_GAP: f32 = 8.0;
const CONTROL_H: f32 = 48.0;
const CONTROL_RADIUS: f32 = 16.0;
const CONTROLS_PAD: f32 = 6.0;
const CONTROL_ICON: f32 = 21.0;
const SEARCH_H: f32 = 44.0;
const GRID_SIDE_PAD: f32 = 8.0;
const BELOW_THE_LAST_ROW: f32 = 96.0;
const DETAILS_H: f32 = 600.0;
const FILTERED_DOT: f32 = 6.0;
pub(super) const ROW_H_BEFORE_A_PINCH: f32 = 200.0;
const ROW_H_A_PINCH_REACHES: std::ops::RangeInclusive<f32> = 90.0..=480.0;

const FILTER_KEY: &str = "tablet-lib-filter";
const ADD_KEY: &str = "tablet-lib-add";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SidebarShown {
    #[default]
    WhereThereIsRoom,
    Always,
    Never,
}

impl SidebarShown {
    fn now(self, s: &State) -> bool {
        match self {
            SidebarShown::WhereThereIsRoom => ToolsAt::of(s) == ToolsAt::Side,
            SidebarShown::Always => true,
            SidebarShown::Never => false,
        }
    }
}

pub(super) fn tap_photo(s: &mut State, id: PhotoId) {
    match s.lib.selecting {
        true => press_photo(s, id, rune::Mods::default()),
        false => open_photo(s, id),
    }
}

fn toggle_sidebar(s: &mut State) {
    s.lib.desk.sidebar = match s.lib.desk.sidebar.now(s) {
        true => SidebarShown::Never,
        false => SidebarShown::Always,
    };
}

fn pinch_the_rows(s: &mut State, e: rune::MagnifyEvent, tx: &mut Tx) -> bool {
    let h = s.lib.desk.row_h * (1.0 + e.delta).max(0.1);
    s.lib.desk.row_h = h.clamp(*ROW_H_A_PINCH_REACHES.start(), *ROW_H_A_PINCH_REACHES.end());
    tx.instant();
    true
}

pub(crate) fn view(s: &State, area: [f32; 4], scale: f32, avoid: crate::layers::Avoid) -> El {
    let [top, right, bottom, left] = area;
    let photos = shown(s);
    let sidebar_shown = s.lib.desk.sidebar.now(s);
    let sidebar_beside_the_grid = sidebar_shown && ToolsAt::of(s) == ToolsAt::Side;
    let grid_from = match sidebar_beside_the_grid {
        true => left + EDGE + SIDEBAR_W,
        false => left,
    };
    let controls_from = match sidebar_shown {
        true => left + EDGE + SIDEBAR_W + SIDEBAR_GAP,
        false => left + EDGE,
    };
    let under_the_controls = top + EDGE + RAIL_THICKNESS + SIDEBAR_GAP;
    let mut out = el()
        .key("desk-library")
        .w_full()
        .h_full()
        .fill(tok::theme(true).bg)
        .child(
            photos_or_why_there_are_none(s, &photos, scale, under_the_controls, bottom).pin(
                Some(grid_from),
                Some(0.0),
                Some(right),
                Some(0.0),
            ),
        )
        .child(
            row()
                .pin(
                    Some(controls_from),
                    Some(top + EDGE),
                    Some(right + EDGE),
                    None,
                )
                .h(RAIL_THICKNESS)
                .gap(SIDEBAR_GAP)
                .justify_between()
                .child(sidebar_control(s, sidebar_shown))
                .child(photo_controls(s)),
        );
    if sidebar_shown {
        out = out.child(sidebar(s).pin(
            Some(left + EDGE),
            Some(top + EDGE),
            None,
            Some(avoid[1] + EDGE),
        ));
    }
    let bar = match &s.lib.batch {
        Some(b) => Some(batch_bar(b)),
        None => selection_bar(s),
    };
    out.children(bar.map(|bar| {
        el().pin(Some(grid_from), None, Some(right), Some(bottom))
            .h(0.0)
            .child(bar)
    }))
    .children(details(s, scale, avoid))
    .children(confirm_layers(s, avoid))
    .children(crate::desktop::popup_menu(s))
}

fn photos_or_why_there_are_none(
    s: &State,
    photos: &Versioned<Shown>,
    scale: f32,
    above: f32,
    safe_bottom: f32,
) -> El {
    let reading = reading_shown(s);
    let banner = access_banner_shown(s).then(|| no_access_banner(s));
    if photos.photos.is_empty() {
        return col().pt(above).children(banner).child(empty(s, reading));
    }
    let above_the_grid: Vec<El> = banner
        .into_iter()
        .chain((reading > 0).then(|| {
            reading_line("desk-lib-reading", reading)
                .px(GRID_SIDE_PAD)
                .py(4.0)
        }))
        .collect();
    let scrolls_under_the_controls = above_the_grid.is_empty();
    let shape = GridShape {
        row_target_h: s.lib.desk.row_h,
        side_pad: GRID_SIDE_PAD,
        above: if scrolls_under_the_controls {
            above
        } else {
            0.0
        },
        below: BELOW_THE_LAST_ROW + safe_bottom,
    };
    col()
        .pt(if scrolls_under_the_controls {
            0.0
        } else {
            above
        })
        .children(above_the_grid)
        .child(grid(s, photos, scale, shape).on_magnify(pinch_the_rows))
}

fn controls(key: &str) -> El {
    glass(row())
        .key(key.to_string())
        .h(RAIL_THICKNESS)
        .padding(CONTROLS_PAD)
        .gap(2.0)
        .center_y()
}

fn icon_control(s: &State, key: &str, icon_id: UiIcon, label: &str) -> El {
    el().size(CONTROL_H, CONTROL_H)
        .radius(CONTROL_RADIUS)
        .center()
        .into_button(key, label, ButtonFeel::Action)
        .el()
        .child(icon(s, icon_id, CONTROL_ICON).a11y_hidden())
}

fn text_control(key: &str, label: &str, on: bool) -> El {
    let t = tok::theme(true);
    el().h(CONTROL_H)
        .px(16.0)
        .radius(CONTROL_RADIUS)
        .center()
        .fill(if on { t.text } else { Color::TRANSPARENT })
        .into_button(
            key,
            label,
            if on {
                ButtonFeel::Plain
            } else {
                ButtonFeel::Action
            },
        )
        .selected(on)
        .el()
        .child(
            text(label.to_string())
                .font(type_::BODY)
                .color(if on { t.bg } else { t.text })
                .nowrap()
                .a11y_hidden(),
        )
}

fn sidebar_control(s: &State, sidebar_shown: bool) -> El {
    let title = (!sidebar_shown).then(|| {
        text(collection_title(s))
            .key("desk-lib-title")
            .font(type_::TITLE)
            .color(tok::theme(true).text)
            .pr(12.0)
            .nowrap()
    });
    controls("tablet-lib-sidebar-control")
        .child(
            icon_control(
                s,
                "tablet-lib-sidebar-toggle",
                UiIcon::PanelLeft,
                if sidebar_shown {
                    "Hide the sidebar"
                } else {
                    "Show the sidebar"
                },
            )
            .expanded(sidebar_shown)
            .on_press(toggle_sidebar),
        )
        .children(title)
}

fn photo_controls(s: &State) -> El {
    let selecting = s.lib.selecting;
    let filtered = s.lib.desk.chip != Chip::All;
    let dot = filtered.then(|| {
        el().pin(None, Some(7.0), Some(7.0), None)
            .size(FILTERED_DOT, FILTERED_DOT)
            .radius(FILTERED_DOT * 0.5)
            .fill(tok::accent(0, true))
            .a11y_hidden()
    });
    controls("tablet-lib-photo-controls")
        .child(icon_control(s, ADD_KEY, UiIcon::Add, "Add photos").on_press(add_menu))
        .child(
            text_control(
                crate::library_ui::keys::DESK_LIB_SELECT,
                if selecting { "Done" } else { "Select" },
                selecting,
            )
            .on_press(move |s: &mut State| match selecting {
                true => stop_selecting(s),
                false => {
                    s.lib.selection.clear();
                    s.lib.selecting = true;
                }
            }),
        )
        .child(
            icon_control(s, FILTER_KEY, UiIcon::Filter, "Filter and sort")
                .children(dot)
                .on_press(filter_menu),
        )
}

fn add_menu(_: &mut State, tx: &mut Tx) {
    let menu = crate::desktop::context_menu([
        ("photos", "Add photos…".to_string(), true),
        ("files", "Import files…".to_string(), true),
    ]);
    tx.popup_menu(
        menu,
        ADD_KEY,
        |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
            Some("photos") => open_picker(s),
            Some("files") => pick_files(s, tx),
            _ => {}
        },
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FilterChoice {
    Keep(Chip),
    Sort(Sort),
    Group(Group),
}

impl FilterChoice {
    const KEEPS: [FilterChoice; 4] = [
        FilterChoice::Keep(Chip::All),
        FilterChoice::Keep(Chip::Edited),
        FilterChoice::Keep(Chip::Unedited),
        FilterChoice::Keep(Chip::Raw),
    ];
    const SORTS: [FilterChoice; 3] = [
        FilterChoice::Sort(Sort::Taken),
        FilterChoice::Sort(Sort::Added),
        FilterChoice::Sort(Sort::Name),
    ];
    const GROUPS: [FilterChoice; 2] = [
        FilterChoice::Group(Group::Day),
        FilterChoice::Group(Group::None),
    ];

    fn all() -> impl Iterator<Item = Self> {
        Self::KEEPS
            .into_iter()
            .chain(Self::SORTS)
            .chain(Self::GROUPS)
    }

    fn title(self) -> String {
        match self {
            FilterChoice::Keep(Chip::All) => "All photos".into(),
            FilterChoice::Keep(chip) => chip.title().into(),
            FilterChoice::Sort(sort) => format!("Sort by {}", sort.title().to_lowercase()),
            FilterChoice::Group(Group::Day) => "Group by day".into(),
            FilterChoice::Group(Group::None) => "Don't group".into(),
        }
    }

    fn is_chosen(self, s: &State) -> bool {
        match self {
            FilterChoice::Keep(chip) => s.lib.desk.chip == chip,
            FilterChoice::Sort(sort) => s.lib.desk.sort == sort,
            FilterChoice::Group(group) => s.lib.desk.group == group,
        }
    }

    fn choose(self, s: &mut State) {
        match self {
            FilterChoice::Keep(chip) => s.lib.desk.chip = chip,
            FilterChoice::Sort(sort) => s.lib.desk.sort = sort,
            FilterChoice::Group(group) => s.lib.desk.group = group,
        }
    }
}

fn filter_menu(s: &mut State, tx: &mut Tx) {
    let add = |menu: PopupMenu, choices: &[FilterChoice]| {
        choices.iter().fold(menu, |menu, choice| {
            let title = choice.title();
            menu.item(PopupItem::new(title.clone(), title).checked(choice.is_chosen(s)))
        })
    };
    let menu = add(PopupMenu::new(), &FilterChoice::KEEPS).separator();
    let menu = add(menu, &FilterChoice::SORTS).separator();
    let menu = add(menu, &FilterChoice::GROUPS);
    tx.popup_menu(
        menu,
        FILTER_KEY,
        |s: &mut State, picked: Option<&str>, _: &mut Tx| {
            if let Some(choice) =
                FilterChoice::all().find(|choice| picked == Some(choice.title().as_str()))
            {
                choice.choose(s);
            }
        },
    );
}

fn search(s: &State) -> El {
    let t = tok::theme(true);
    row()
        .key("desk-lib-search-box")
        .w_full()
        .h(SEARCH_H)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .radius(12.0)
        .fill(Color::WHITE.alpha(0.07))
        .child(icon(s, UiIcon::Search, 16.0).opacity(0.6).a11y_hidden())
        .child(
            text_input(&s.lib.desk.query, type_::BODY)
                .key("desk-lib-search")
                .single_line()
                .label("Search photos")
                .placeholder("Name, camera, lens", t.text_secondary)
                .color(t.text)
                .grow(1.0)
                .on_edit(|s: &mut State| &mut s.lib.desk.query),
        )
}

fn sidebar(s: &State) -> El {
    let counts = counts(s);
    let current = &s.lib.desk.collection;
    let collection = |key: &str, icon_id, label: &str, count: usize, collection: Collection| {
        side_row(
            s,
            key.into(),
            icon_id,
            label.into(),
            Some(count.to_string()),
            *current == collection,
            0.0,
        )
        .on_press(move |s: &mut State| s.lib.desk.collection = collection.clone())
    };
    glass(col())
        .key("desk-lib-sidebar")
        .w(SIDEBAR_W)
        .padding(10.0)
        .gap(4.0)
        .child(
            text("Library")
                .font(type_::TITLE)
                .color(tok::theme(true).text)
                .role("heading")
                .px(SIDE_PAD)
                .py(8.0),
        )
        .child(search(s).mb(6.0))
        .child(collection(
            "desk-lib-all",
            UiIcon::Grid,
            "All photos",
            counts.all,
            Collection::All,
        ))
        .child(collection(
            "desk-lib-edited",
            UiIcon::Edit,
            "Edited",
            counts.edited,
            Collection::Edited,
        ))
        .child(collection(
            "desk-lib-recent",
            UiIcon::History,
            "Recently added",
            counts.recent,
            Collection::Recent,
        ))
        .child(el().grow(1.0))
        .child(
            side_row(
                s,
                crate::library_ui::keys::LIBRARY_SETTINGS.into(),
                UiIcon::Settings,
                "Settings".into(),
                None,
                false,
                0.0,
            )
            .on_press(crate::settings_ui::open),
        )
}

fn details(s: &State, scale: f32, avoid: crate::layers::Avoid) -> Vec<El> {
    if !s.lib.desk.details_open {
        return Vec::new();
    }
    let most_h = match s.metrics.window {
        Measured::Measured([_, h]) => h - avoid[0] - avoid[1] - 2.0 * EDGE,
        Measured::Unmeasured => DETAILS_H,
    };
    let card = crate::takes_presses(col())
        .key("tablet-lib-details")
        .h(DETAILS_H.min(most_h))
        .radius(16.0)
        .clip_rounded(16.0)
        .role("dialog")
        .label("Details")
        .child(info_panel(s, scale))
        .modal(true, close_details);
    crate::modal_layers(
        crate::Look::Touch,
        "tablet-lib-details",
        crate::Scrim::Dialog,
        card,
        avoid,
    )
    .into()
}

pub(crate) fn close_details(s: &mut State) {
    s.lib.desk.details_open = false;
}
