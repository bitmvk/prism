use crate::shelf::{ALL_CATEGORIES, ShelfId, ShelfKind};
use crate::variations::Variation;
use crate::{ButtonFeel, IntoButton, Look, State, UiIcon, icon};
use rune::tok::{self, TextStyle};
use rune::{Color, El, SurfaceFit, col, el, row, text};
use std::collections::HashMap;
use std::rc::Rc;

struct Metrics {
    picture_w: f32,
    picture_h: f32,
    gap: f32,
    tab_h: f32,
    tab_text: TextStyle,
    name: TextStyle,
}

const TOUCH: Metrics = Metrics {
    picture_w: 76.0,
    picture_h: 58.0,
    gap: 8.0,
    tab_h: 34.0,
    tab_text: TextStyle::new(13.0, 600.0),
    name: TextStyle::new(11.0, 500.0),
};

const POINTER: Metrics = Metrics {
    picture_w: 62.0,
    picture_h: 46.0,
    gap: 6.0,
    tab_h: 28.0,
    tab_text: TextStyle::new(12.0, 600.0),
    name: TextStyle::new(11.0, 500.0),
};

const PICTURE_RADIUS: f32 = 9.0;
const RING_W: f32 = 2.0;
const NAME_H: f32 = 18.0;
const TILES_PAD_Y: f32 = 6.0;
const TAB_PAD_X: f32 = 10.0;
const UNDERLINE_H: f32 = 2.0;
const ADD_ICON: f32 = 20.0;

impl Metrics {
    fn of(s: &State) -> &'static Self {
        match Look::of(s) {
            Look::Touch => &TOUCH,
            Look::Pointer => &POINTER,
        }
    }

    fn tiles_h(&self) -> f32 {
        self.picture_h + NAME_H + 2.0 * TILES_PAD_Y
    }
}

#[derive(Default)]
pub(crate) struct Strips {
    open_category: HashMap<ShelfKind, String>,
}

pub(crate) struct Tile {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) picture: Option<Variation>,
    pub(crate) selected: bool,
    pub(crate) pick: Rc<dyn Fn(&mut State)>,
}

type TileOfAnItem = Box<dyn Fn(ShelfId, &str) -> Tile>;

pub(crate) struct Tiles {
    pub(crate) kind: ShelfKind,
    pub(crate) none: Tile,
    pub(crate) not_on_the_shelf: Option<Tile>,
    pub(crate) of_an_item: TileOfAnItem,
}

fn open_category(s: &State, kind: ShelfKind, categories: &[String]) -> Option<String> {
    let open = s.strips.open_category.get(&kind)?;
    categories.contains(open).then(|| open.clone())
}

pub(crate) fn has_tabs(s: &State, kind: ShelfKind) -> bool {
    !s.offered_on_the_shelf(kind).categories().is_empty()
}

pub(crate) fn height(s: &State, kind: ShelfKind) -> f32 {
    let m = Metrics::of(s);
    let tabs = if has_tabs(s, kind) { m.tab_h } else { 0.0 };
    tabs + m.tiles_h()
}

pub(crate) fn strip(s: &State, tiles: Tiles) -> El {
    let m = Metrics::of(s);
    let kind = tiles.kind;
    let offered = s.offered_on_the_shelf(kind);
    let categories = offered.categories();
    let open = open_category(s, kind, &categories);
    let listed = match &open {
        Some(category) => offered.in_category(Some(category)),
        None => offered.all().to_vec(),
    };
    let nothing_added = offered.added().all().is_empty();
    let mut all: Vec<Tile> = vec![tiles.none];
    all.extend(tiles.not_on_the_shelf);
    all.extend(
        listed
            .into_iter()
            .map(|item| (tiles.of_an_item)(item.id, item.name)),
    );
    if nothing_added {
        all.push(add_tile(kind));
    }
    let all = Rc::new(all);
    let keyed = all.clone();
    let list = row()
        .key(keys::list(kind))
        .h(m.tiles_h())
        .py(TILES_PAD_Y)
        .gap(m.gap)
        .role("radiogroup")
        .label(kind.several())
        .virtual_cols(
            all.len(),
            m.picture_w,
            move |_: &State, i| keyed[i].key.clone().into(),
            move |s: &State, i| tile(s, &all[i]),
        );
    let scroller_key = keys::scroller(kind, open.as_deref());
    col()
        .key(keys::strip(kind))
        .w_full()
        .h(height(s, kind))
        .children((!categories.is_empty()).then(|| tabs(m, kind, &categories, open.as_deref())))
        .child(
            row()
                .key(scroller_key)
                .w_full()
                .h(m.tiles_h())
                .child(list)
                .scroll_x(),
        )
}

fn tabs(m: &Metrics, kind: ShelfKind, categories: &[String], open: Option<&str>) -> El {
    let all = std::iter::once((None, ALL_CATEGORIES));
    let named = categories.iter().map(|c| (Some(c.clone()), c.as_str()));
    row()
        .key(keys::tabs(kind))
        .w_full()
        .h(m.tab_h)
        .children(all.chain(named).map(|(category, label)| {
            let selected = category.as_deref() == open;
            tab(m, kind, category, label, selected)
        }))
        .role("tablist")
        .scroll_x()
}

fn tab(m: &Metrics, kind: ShelfKind, category: Option<String>, label: &str, selected: bool) -> El {
    let t = tok::theme(true);
    col()
        .h(m.tab_h)
        .px(TAB_PAD_X)
        .center()
        .into_button(
            keys::tab(kind, category.as_deref()),
            label,
            ButtonFeel::Plain,
        )
        .selected(selected)
        .el()
        .role("tab")
        .child(
            text(label.to_string())
                .font(m.tab_text)
                .color(if selected { t.text } else { t.text_secondary })
                .nowrap()
                .a11y_hidden(),
        )
        .children(selected.then(|| {
            el().key(keys::tab_underline(kind))
                .size(0.0, UNDERLINE_H)
                .w_full()
                .absolute(0.0, m.tab_h - UNDERLINE_H)
                .radius(UNDERLINE_H * 0.5)
                .fill(tok::accent(0, true))
                .a11y_hidden()
        }))
        .on_press(move |s: &mut State| {
            match category.clone() {
                Some(category) => s.strips.open_category.insert(kind, category),
                None => s.strips.open_category.remove(&kind),
            };
        })
}

fn add_tile(kind: ShelfKind) -> Tile {
    Tile {
        key: keys::add(kind),
        name: match kind {
            ShelfKind::Luts => "Add LUTs".into(),
            ShelfKind::Presets => "Save preset".into(),
        },
        picture: None,
        selected: false,
        pick: Rc::new(match kind {
            ShelfKind::Luts => |s| crate::settings_ui::open_at(s, crate::luts_ui::SETTINGS_PAGE),
            ShelfKind::Presets => crate::presets::start_saving,
        }),
    }
}

fn tile(s: &State, tile: &Tile) -> El {
    let t = tok::theme(true);
    let m = Metrics::of(s);
    let frame = el()
        .size(m.picture_w, m.picture_h)
        .radius(PICTURE_RADIUS)
        .fill(t.bg)
        .center()
        .a11y_hidden();
    let picture = match &tile.picture {
        Some(variation) => frame.pixels_fit(&s.picture_of(variation.clone()), SurfaceFit::Fill),
        None => frame
            .border(1.0, t.card_border)
            .child(icon(s, UiIcon::Add, ADD_ICON)),
    };
    let ring = tile.selected.then(|| {
        el().absolute(0.0, 0.0)
            .size(m.picture_w, m.picture_h)
            .radius(PICTURE_RADIUS)
            .fill(Color::TRANSPARENT)
            .border(RING_W, tok::accent(0, true))
            .a11y_hidden()
    });
    let pick = tile.pick.clone();
    col()
        .w(m.picture_w)
        .into_button(tile.key.clone(), tile.name.clone(), ButtonFeel::Plain)
        .el()
        .role("radio")
        .checked(tile.selected)
        .child(picture)
        .children(ring)
        .child(
            row().w_full().h(NAME_H).center().child(
                text(tile.name.clone())
                    .font(m.name)
                    .color(if tile.selected {
                        t.text
                    } else {
                        t.text_secondary
                    })
                    .min_w(0.0)
                    .shrink()
                    .truncate()
                    .a11y_hidden(),
            ),
        )
        .on_press(move |s: &mut State| pick(s))
}

pub(crate) mod keys {
    use crate::shelf::{ShelfId, ShelfKind};

    fn of(kind: ShelfKind) -> String {
        format!("strip-{}", kind.settings_page())
    }

    pub(crate) fn strip(kind: ShelfKind) -> String {
        of(kind)
    }

    pub(crate) fn list(kind: ShelfKind) -> String {
        format!("{}-list", of(kind))
    }

    pub(crate) fn scroller(kind: ShelfKind, category: Option<&str>) -> String {
        format!("{}-scroller-{}", of(kind), category.unwrap_or_default())
    }

    pub(crate) fn tabs(kind: ShelfKind) -> String {
        format!("{}-tabs", of(kind))
    }

    pub(crate) fn tab(kind: ShelfKind, category: Option<&str>) -> String {
        match category {
            Some(category) => format!("{}-tab-{category}", of(kind)),
            None => format!("{}-every-category", of(kind)),
        }
    }

    pub(crate) fn tab_underline(kind: ShelfKind) -> String {
        format!("{}-tab-underline", of(kind))
    }

    pub(crate) fn item(kind: ShelfKind, id: ShelfId) -> String {
        format!("{}-item-{id}", of(kind))
    }

    pub(crate) fn none(kind: ShelfKind) -> String {
        format!("{}-none", of(kind))
    }

    pub(crate) fn not_on_the_shelf(kind: ShelfKind) -> String {
        format!("{}-this-photo", of(kind))
    }

    pub(crate) fn add(kind: ShelfKind) -> String {
        format!("{}-add", of(kind))
    }

    pub(crate) fn manage(kind: ShelfKind) -> String {
        format!("{}-manage", of(kind))
    }
}
