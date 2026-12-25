mod rows;

use crate::DialogTone;
use crate::UiIcon;
use crate::Unavailable;
use crate::desktop::selected_fill;
use crate::export::{
    Amount, BitDepthChoice, ColorSpaceChoice, ExportChoice, ExportLocation, SharpenChoice,
    SizeChoice,
};
use crate::export_ui::{self, EdgeEntry, amount_key, medium_key, quality_key, space_key};
use crate::library_ui::{self, Screen};
use crate::settings::{PhotoDrag, Settings, UnappliedGuides};
use crate::shelf::{ShelfId, ShelfKind};
use crate::value_entry::{dialog_button, dialog_card, dialog_shadow};
use crate::{ButtonFeel, IntoButton};
use crate::{Look, State, ToastKind, header_button, icon, modal_layers, takes_presses};
use prism_core::DynamicRange;
pub(crate) use rows::{
    Metrics, Tone, action_row, badge_fill, base as row_base, choice_row, disclosure, framed_icon,
    group, hairline, info_row, interactive, lede, note, row_button, section, section_with,
    switch_row, switch_row_with, title_text, unavailable_row, value_row,
};
use rune::tok::{self, TextStyle, type_};
use rune::{
    Color, Edge, El, FileDialogOptions, ScrollSpec, Spring, SpringPair, Transition, Tx, col, el,
    row, text,
};
use std::rc::Rc;
use std::time::Duration;

struct Category {
    id: &'static str,
    title: &'static str,
    icon: UiIcon,
    summary: fn(&State) -> String,
    page: fn(&State) -> Vec<El>,
    sub_page_title: fn(&State) -> Option<String>,
}

const CATEGORIES: &[Category] = &[
    Category {
        id: "general",
        title: "General",
        icon: UiIcon::Settings,
        summary: general_summary,
        page: general_page,
        sub_page_title: no_sub_page,
    },
    Category {
        id: "editing",
        title: "Editing",
        icon: UiIcon::Edit,
        summary: editing_summary,
        page: editing_page,
        sub_page_title: no_sub_page,
    },
    Category {
        id: "export",
        title: "Export",
        icon: UiIcon::Export,
        summary: export_summary,
        page: export_page,
        sub_page_title: no_sub_page,
    },
    Category {
        id: "raw",
        title: "RAW",
        icon: UiIcon::Raw,
        summary: raw_summary,
        page: raw_page,
        sub_page_title: no_sub_page,
    },
    Category {
        id: crate::luts_ui::SETTINGS_PAGE,
        title: "LUTs",
        icon: UiIcon::Lut,
        summary: crate::luts_ui::settings_summary,
        page: crate::luts_ui::settings_page,
        sub_page_title: crate::luts_ui::page_title,
    },
    Category {
        id: crate::presets_ui::SETTINGS_PAGE,
        title: "Presets",
        icon: UiIcon::Preset,
        summary: crate::presets_ui::settings_summary,
        page: crate::presets_ui::settings_page,
        sub_page_title: crate::presets_ui::page_title,
    },
    Category {
        id: "ai",
        title: "AI masks",
        icon: UiIcon::Mask,
        summary: crate::ai_masks::settings_summary,
        page: crate::ai_masks::settings_page,
        sub_page_title: no_sub_page,
    },
    Category {
        id: "tools",
        title: "Tool sources",
        icon: UiIcon::Import,
        summary: crate::tool_sources_ui::settings_summary,
        page: crate::tool_sources_ui::settings_page,
        sub_page_title: crate::tool_sources_ui::page_title,
    },
    Category {
        id: "about",
        title: "About",
        icon: UiIcon::Info,
        summary: about_summary,
        page: about_page,
        sub_page_title: no_sub_page,
    },
];

fn no_sub_page(_: &State) -> Option<String> {
    None
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum NavDirection {
    #[default]
    Opened,
    Forward,
    Back,
}

impl NavDirection {
    fn edges(self) -> Option<(Edge, Edge)> {
        match self {
            NavDirection::Opened => None,
            NavDirection::Forward => Some((Edge::Trailing, Edge::Leading)),
            NavDirection::Back => Some((Edge::Leading, Edge::Trailing)),
        }
    }

    fn route_entrance(self) -> Transition {
        let Some((enters_from, leaves_to)) = self.edges() else {
            return Transition::identity();
        };
        Transition::asymmetric(
            Transition::move_edge(enters_from),
            Transition::move_edge(leaves_to),
        )
        .fade_last(ROUTE_FADES_ONLY_OFF_SCREEN)
        .springs(ROUTE_SLIDE)
    }

    fn route_exit(self) -> Transition {
        let Some((_, leaves_to)) = self.edges() else {
            return Transition::opacity();
        };
        Transition::move_edge(leaves_to)
            .fade_last(ROUTE_FADES_ONLY_OFF_SCREEN)
            .springs(ROUTE_SLIDE)
    }
}

const ROUTE_GLIDE: Spring = Spring::new(0.32, 0.0);
const ROUTE_SLIDE: SpringPair = SpringPair::new(ROUTE_GLIDE, ROUTE_GLIDE);
const ROUTE_FADES_ONLY_OFF_SCREEN: f32 = 0.01;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SubPage {
    Source(String),
    Shelved(ShelfKind, ShelfId),
}

impl SubPage {
    fn key(&self) -> String {
        match self {
            Self::Source(address) => address.clone(),
            Self::Shelved(_, id) => id.to_string(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Nav {
    page: Option<&'static str>,
    pub(crate) dialog: Option<fn(&State) -> Choices>,
    pub(crate) size_edge: Option<rune::TextEdit>,
    pub(crate) field: rune::TextEdit,
    pub(crate) category: Option<(ShelfKind, String)>,
    sub_page: Option<SubPage>,
    direction: NavDirection,
    over_the_screen: bool,
    opened_from_the_editor: bool,
    opened_at: Option<&'static str>,
}

impl Nav {
    pub(crate) fn sub_page(&self) -> Option<&SubPage> {
        self.sub_page.as_ref()
    }

    pub(crate) fn source(&self) -> Option<&str> {
        match self.sub_page.as_ref()? {
            SubPage::Source(address) => Some(address),
            SubPage::Shelved(..) => None,
        }
    }

    pub(crate) fn direction(&self) -> NavDirection {
        self.direction
    }

    pub(crate) fn open_page(&mut self, id: &'static str) {
        self.page = Some(id);
        self.sub_page = None;
        self.direction = NavDirection::Forward;
    }

    pub(crate) fn open_sub_page(&mut self, sub_page: SubPage) {
        self.sub_page = Some(sub_page);
        self.direction = NavDirection::Forward;
    }

    pub(crate) fn close_sub_page(&mut self) {
        self.sub_page = None;
        self.direction = NavDirection::Back;
    }

    fn close_page(&mut self) {
        self.page = None;
        self.sub_page = None;
        self.direction = NavDirection::Back;
    }
}

pub(crate) struct Choices {
    pub(crate) title: &'static str,
    pub(crate) message: Option<String>,
    pub(crate) key: &'static str,
    pub(crate) options: Vec<Choice>,
    pub(crate) extra: Vec<El>,
    pub(crate) ok: Option<El>,
    pub(crate) back: Option<fn(&mut State)>,
}

impl Choices {
    pub(crate) fn empty(title: &'static str) -> Self {
        Self {
            title,
            message: None,
            key: title,
            options: Vec::new(),
            extra: Vec::new(),
            ok: None,
            back: None,
        }
    }

    pub(crate) fn drops_down(&self) -> bool {
        !self.options.is_empty()
            && self.options.iter().all(|o| !o.stays)
            && self.extra.is_empty()
            && self.ok.is_none()
            && self.back.is_none()
    }
}

pub(crate) type Press = Rc<dyn Fn(&mut State, &mut Tx)>;

pub(crate) struct Choice {
    pub(crate) heading: Option<&'static str>,
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) detail: Option<String>,
    pub(crate) on: bool,
    pub(crate) pick: Press,
    pub(crate) stays: bool,
}

impl Choice {
    pub(crate) fn new(
        key: String,
        label: impl Into<String>,
        on: bool,
        pick: impl Fn(&mut State) + 'static,
    ) -> Self {
        Self {
            heading: None,
            key,
            label: label.into(),
            detail: None,
            on,
            pick: Rc::new(move |s, _| pick(s)),
            stays: false,
        }
    }

    pub(crate) fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = Some(d.into());
        self
    }
}

pub(crate) fn page_called(id: &str) -> Option<&'static str> {
    CATEGORIES.iter().map(|c| c.id).find(|page| *page == id)
}

pub(crate) fn open_at(s: &mut State, page: &'static str) {
    if s.lib.screen() == Screen::Editor
        && crate::pending_guides::defer_until_settled(s, move |s| open_at(s, page))
    {
        return;
    }
    open(s);
    s.lib.settings.open_page(page);
    s.lib.settings.opened_at = Some(page);
    s.lib.settings.direction = NavDirection::Opened;
}

pub(crate) fn open(s: &mut State) {
    s.lib.settings = Nav {
        opened_from_the_editor: s.lib.screen() == Screen::Editor,
        ..Nav::default()
    };
    if s.phone() {
        s.lib.show(Screen::Settings);
    } else {
        s.lib.settings.over_the_screen = true;
    }
    if s.ai.store.is_some()
        && matches!(
            s.ai.catalog,
            crate::ai_masks::CatalogState::NotLoaded | crate::ai_masks::CatalogState::Failed(_)
        )
    {
        crate::ai_masks::load_catalog(s);
    }
}

pub(crate) fn back(s: &mut State) {
    if s.lib.settings.dialog.is_some() {
        close_dialog(s);
    } else if s.lib.settings.sub_page.is_some() {
        close_sub_page(s);
    } else if s.phone()
        && s.lib.settings.page.is_some()
        && s.lib.settings.page != s.lib.settings.opened_at
    {
        go_to_the_category_list(s);
    } else {
        close(s);
    }
}

pub(crate) fn close(s: &mut State) {
    if s.lib.settings.dialog.is_some() {
        close_dialog(s);
    }
    let nav = std::mem::take(&mut s.lib.settings);
    if s.lib.screen() == Screen::Settings {
        match nav.opened_from_the_editor {
            true => s.lib.show(Screen::Editor),
            false => library_ui::show_library(s),
        }
    }
}

pub(crate) fn floats_over_the_screen(s: &State) -> bool {
    s.lib.settings.over_the_screen
}

pub(crate) fn is_open(s: &State) -> bool {
    s.lib.screen() == Screen::Settings || floats_over_the_screen(s)
}

pub(crate) fn toggle(s: &mut State) {
    if is_open(s) {
        close(s);
    } else {
        open(s);
    }
}

pub(crate) fn is_the_shortcut(ev: &rune::KeyEvent) -> bool {
    ev.key == rune::Key::Command(SHORTCUT)
}

fn open_page(s: &mut State, id: &'static str) {
    s.lib.settings.open_page(id);
}

fn close_sub_page(s: &mut State) {
    s.lib.settings.close_sub_page();
}

fn go_to_the_category_list(s: &mut State) {
    s.lib.settings.close_page();
}

pub(crate) fn open_dialog(s: &mut State, build: fn(&State) -> Choices) {
    s.lib.settings.dialog = Some(build);
    s.lib.settings.field = Default::default();
}

pub(crate) fn close_dialog(s: &mut State) {
    s.lib.settings.dialog = None;
    s.lib.settings.size_edge = None;
    s.lib.settings.field = Default::default();
    s.lib.settings.category = None;
    s.sources.adding = None;
    s.luts.adding = None;
    s.presets.saving = None;
    s.snapshots.asked_about = None;
}

pub(crate) fn dialog_over_the_editor(s: &State, avoid: crate::layers::Avoid) -> Vec<El> {
    match is_open(s) {
        true => Vec::new(),
        false => open_dialog_layers(s, avoid),
    }
}

pub(crate) fn close_the_dialog_over_the_editor(s: &mut State) -> bool {
    let shown = !is_open(s) && s.lib.settings.dialog.is_some();
    if shown {
        close_dialog(s);
    }
    shown
}

const SETTINGS_TITLE: &str = "Settings";
const SHORTCUT: char = ',';
const DESK_CARD_MAX_W: f32 = 860.0;
const DESK_CARD_MAX_H: f32 = 620.0;
const DESK_CARD_RADIUS: f32 = 12.0;
const DESK_BAR_PAD_LEFT: f32 = 16.0;
const DESK_BAR_PAD_RIGHT: f32 = 6.0;
const NO_SAFE_AREA_IN_A_CARD: f32 = 0.0;
const SIDEBAR_W: f32 = 256.0;
const SIDEBAR_PAD: f32 = 8.0;
const SIDEBAR_ROW_H: f32 = 44.0;
const SIDEBAR_ROW_RADIUS: f32 = 6.0;
const SIDEBAR_ICON: f32 = 16.0;
const SIDEBAR_ICON_REST_OPACITY: f32 = 0.7;
const SIDEBAR_TITLE: TextStyle = TextStyle::new(13.0, 500.0);
const SIDEBAR_SUMMARY: TextStyle = TextStyle::new(11.5, 400.0);
const PAGE_MAX_W: f32 = 720.0;
const DESK_PAGE_PAD_X: f32 = 32.0;
const PHONE_PAGE_PAD_X: f32 = 16.0;
const PAGE_BOTTOM_ROOM: f32 = 32.0;
const BAR_TITLE: TextStyle = TextStyle::new(17.0, 600.0);
const DESK_HEADING: TextStyle = TextStyle::new(22.0, 600.0);
const CRUMB: TextStyle = TextStyle::new(12.5, 500.0);
const CRUMB_CURRENT: TextStyle = TextStyle::new(12.5, 600.0);
const CRUMB_ARROW: f32 = 12.0;
const CRUMB_ARROW_OPACITY: f32 = 0.4;
const CRUMBS_H: f32 = 34.0;
const CRUMB_PAD_X: f32 = 6.0;
const CRUMB_ENTERS_FROM_X: f32 = 12.0;

#[derive(Clone)]
enum Place {
    Root,
    Category(&'static Category),
    SubPage(&'static Category, String),
}

impl Place {
    fn of(s: &State) -> Self {
        let open = (s.lib.settings.page).and_then(|id| CATEGORIES.iter().find(|c| c.id == id));
        let category = match open {
            Some(c) => c,
            None if s.phone() => return Place::Root,
            None => &CATEGORIES[0],
        };
        match (category.sub_page_title)(s) {
            Some(title) => Place::SubPage(category, title),
            None => Place::Category(category),
        }
    }

    fn category(&self) -> Option<&'static Category> {
        match self {
            Place::Root => None,
            Place::Category(c) | Place::SubPage(c, _) => Some(c),
        }
    }

    fn route_key(&self, nav: &Nav) -> String {
        match self {
            Place::Root => keys::SETTINGS_ROUTE_ROOT.to_string(),
            Place::Category(c) => keys::settings_route_category(c.id),
            Place::SubPage(c, _) => {
                let sub_page = nav.sub_page.as_ref().map(SubPage::key);
                keys::settings_route_sub_page(c.id, &sub_page.unwrap_or_default())
            }
        }
    }

    fn title(&self) -> String {
        match self {
            Place::Root => SETTINGS_TITLE.to_string(),
            Place::Category(c) => c.title.to_string(),
            Place::SubPage(_, title) => title.clone(),
        }
    }
}

struct Crumb {
    key: String,
    label: String,
    go: Option<fn(&mut State)>,
}

fn trail(place: &Place) -> Vec<Crumb> {
    let root = Crumb {
        key: keys::SETTINGS_CRUMB_ROOT.to_string(),
        label: SETTINGS_TITLE.to_string(),
        go: Some(go_to_the_category_list),
    };
    let category = |c: &Category, go| Crumb {
        key: keys::settings_crumb(c.id),
        label: c.title.to_string(),
        go,
    };
    match place {
        Place::Root => Vec::new(),
        Place::Category(c) => vec![root, category(c, None)],
        Place::SubPage(c, title) => vec![
            root,
            category(c, Some(close_sub_page)),
            Crumb {
                key: keys::settings_crumb_sub(c.id),
                label: title.clone(),
                go: None,
            },
        ],
    }
}

fn crumb_appears() -> Transition {
    Transition::opacity().combined(Transition::offset(CRUMB_ENTERS_FROM_X, 0.0))
}

fn crumbs(s: &State, trail: Vec<Crumb>) -> El {
    let t = tok::theme(true);
    let mut out = row()
        .key(keys::SETTINGS_CRUMBS)
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .center_y()
        .role("navigation")
        .label("Breadcrumbs");
    for (i, c) in trail.into_iter().enumerate() {
        if i > 0 {
            out = out.child(
                icon(s, UiIcon::ChevronRight, CRUMB_ARROW)
                    .key(keys::crumb_separator(&c.key))
                    .opacity(CRUMB_ARROW_OPACITY)
                    .transition(crumb_appears())
                    .a11y_hidden(),
            );
        }
        out = out.child(crumb(&t, c));
    }
    out
}

fn crumb(t: &tok::Theme, c: Crumb) -> El {
    let shell = row()
        .px(CRUMB_PAD_X)
        .py(3.0)
        .radius(5.0)
        .center_y()
        .transition(crumb_appears());
    let label = text(c.label.clone()).key(keys::crumb_label(&c.key));
    match c.go {
        Some(go) => shell
            .into_button(c.key, c.label, ButtonFeel::Action)
            .el()
            .child(
                label
                    .font(CRUMB)
                    .color(t.text_secondary)
                    .nowrap()
                    .a11y_hidden(),
            )
            .on_press(go),
        None => shell
            .key(c.key)
            .shrink()
            .min_w(0.0)
            .child(label.font(CRUMB_CURRENT).color(t.text).truncate()),
    }
}

pub(crate) fn view(s: &State, area: [f32; 4], avoid: crate::layers::Avoid) -> El {
    let t = tok::theme(true);
    let place = Place::of(s);
    let [top, right, bottom, left] = area;
    col()
        .key(keys::SETTINGS_SCREEN)
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pl(left)
        .fill(t.bg)
        .child(phone_top_bar(s, place.title()))
        .child(phone_crumbs_bar(s, trail(&place)))
        .child(hairline().key(keys::SETTINGS_TOP_RULE))
        .child(phone_viewport(s, &place, bottom))
        .children(open_dialog_layers(s, avoid))
}

pub(crate) fn overlay(s: &State, avoid: crate::layers::Avoid) -> Vec<El> {
    if !floats_over_the_screen(s) {
        return Vec::new();
    }
    let look = Look::Pointer;
    let layers = modal_layers(
        look,
        keys::SETTINGS_OVERLAY,
        crate::Scrim::Dialog,
        desk_card(s),
        avoid,
    );
    layers
        .into_iter()
        .chain(open_dialog_layers(s, avoid))
        .collect()
}

fn open_dialog_layers(s: &State, avoid: crate::layers::Avoid) -> Vec<El> {
    s.lib
        .settings
        .dialog
        .map_or_else(Vec::new, |build| Vec::from(dialog(s, build(s), avoid)))
}

fn desk_card(s: &State) -> El {
    let t = tok::theme(true);
    let place = Place::of(s);
    takes_presses(col())
        .key(keys::SETTINGS_OVERLAY)
        .role("dialog")
        .label(SETTINGS_TITLE)
        .w_full()
        .max_w(DESK_CARD_MAX_W)
        .h_full()
        .max_h(DESK_CARD_MAX_H)
        .radius(DESK_CARD_RADIUS)
        .fill(t.bg)
        .border(1.0, t.card_border)
        .box_shadow(dialog_shadow(Look::Pointer))
        .clip_rounded(DESK_CARD_RADIUS)
        .modal(true, close)
        .on_escape(|s: &mut State, _: &mut Tx| back(s))
        .child(desk_top_bar(s))
        .child(hairline().key(keys::SETTINGS_TOP_RULE))
        .child(
            el().key(keys::SETTINGS_VIEWPORT)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(desk_split(s, &place, NO_SAFE_AREA_IN_A_CARD)),
        )
}

fn phone_crumbs_bar(s: &State, trail: Vec<Crumb>) -> El {
    row()
        .key(keys::SETTINGS_CRUMBS_BAR)
        .w_full()
        .h(CRUMBS_H)
        .px(PHONE_PAGE_PAD_X - CRUMB_PAD_X)
        .center_y()
        .children((!trail.is_empty()).then(|| crumbs(s, trail)))
}

fn phone_viewport(s: &State, place: &Place, bottom: f32) -> El {
    let direction = s.lib.settings.direction();
    let page = match place.category() {
        Some(c) => page_body(s, c, bottom, None),
        None => scroller(s, keys::SETTINGS_BODY, bottom).child(phone_category_list(s)),
    };
    let route = col()
        .key(place.route_key(&s.lib.settings))
        .w_full()
        .h_full()
        .transition(direction.route_entrance())
        .child(page);
    el().key(keys::SETTINGS_VIEWPORT)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_soft(0.0)
        .child_exit(direction.route_exit())
        .child(route)
}

fn bar_title(title: String) -> El {
    text(title)
        .key(keys::SETTINGS_TITLE)
        .font(BAR_TITLE)
        .color(tok::theme(true).text)
        .role("heading")
        .truncate()
        .shrink()
        .min_w(0.0)
}

fn phone_top_bar(s: &State, title: String) -> El {
    let back = header_button(s, keys::SETTINGS_BACK, UiIcon::Back, "Back", false).on_press(back);
    row()
        .key(keys::SETTINGS_TOP_BAR)
        .w_full()
        .px(4.0)
        .h(crate::HEADER_H)
        .center_y()
        .gap(2.0)
        .child(back)
        .child(bar_title(title))
}

fn desk_top_bar(s: &State) -> El {
    let close_button = header_button(
        s,
        keys::SETTINGS_BACK,
        UiIcon::Close,
        "Close settings",
        false,
    )
    .on_press(close);
    row()
        .key(keys::SETTINGS_TOP_BAR)
        .w_full()
        .pl(DESK_BAR_PAD_LEFT)
        .pr(DESK_BAR_PAD_RIGHT)
        .h(crate::HEADER_H)
        .center_y()
        .gap(2.0)
        .child(bar_title(SETTINGS_TITLE.to_string()).grow(1.0))
        .child(close_button)
}

fn desk_split(s: &State, place: &Place, bottom: f32) -> El {
    let t = tok::theme(true);
    let c = place.category().unwrap_or(&CATEGORIES[0]);
    let rows = CATEGORIES.iter().map(|k| sidebar_row(s, k, k.id == c.id));
    let sidebar = col()
        .key(keys::SETTINGS_LIST)
        .w(SIDEBAR_W)
        .min_w(SIDEBAR_W)
        .h_full()
        .min_h(0.0)
        .grow(0.0)
        .px(SIDEBAR_PAD)
        .pt(SIDEBAR_PAD)
        .pb(bottom + SIDEBAR_PAD)
        .gap(2.0)
        .fill(t.card)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.separator)
        .label("Settings categories")
        .children(rows)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let head = desk_page_head(s, place);
    let detail = page_body(s, c, bottom, Some(head))
        .w(0.0)
        .min_w(0.0)
        .grow(1.0);
    row()
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(sidebar)
        .child(detail)
}

fn desk_page_head(s: &State, place: &Place) -> El {
    let t = tok::theme(true);
    let sub_trail = match place {
        Place::SubPage(..) => Some(trail(place).into_iter().skip(1).collect()),
        Place::Root | Place::Category(_) => None,
    };
    col()
        .w_full()
        .pt(20.0)
        .pb(2.0)
        .gap(6.0)
        .children(sub_trail.map(|t| {
            row()
                .w_full()
                .px(Metrics::of(s).pad_x - CRUMB_PAD_X)
                .child(crumbs(s, t))
        }))
        .child(
            text(place.title())
                .key(keys::SETTINGS_HEADING)
                .font(DESK_HEADING)
                .color(t.text)
                .role("heading")
                .wrap()
                .px(Metrics::of(s).pad_x),
        )
}

fn sidebar_row(s: &State, c: &'static Category, selected: bool) -> El {
    let t = tok::theme(true);
    let summary = (c.summary)(s);
    let id = c.id;
    let mut glyph = icon(s, c.icon, SIDEBAR_ICON).a11y_hidden();
    glyph = if selected {
        glyph.pixels_tint(tok::accent(0, true))
    } else {
        glyph.opacity(SIDEBAR_ICON_REST_OPACITY)
    };
    row()
        .w_full()
        .min_h(SIDEBAR_ROW_H)
        .px(10.0)
        .py(5.0)
        .gap(10.0)
        .center_y()
        .radius(SIDEBAR_ROW_RADIUS)
        .fill(if selected {
            selected_fill()
        } else {
            Color::TRANSPARENT
        })
        .into_button(keys::settings_cat(id), c.title, ButtonFeel::Action)
        .selected(selected)
        .el()
        .description(summary.clone())
        .child(glyph)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(c.title.to_string())
                        .font(SIDEBAR_TITLE)
                        .color(t.text)
                        .truncate()
                        .a11y_hidden(),
                )
                .child(
                    text(summary)
                        .key(keys::settings_cat_summary(id))
                        .font(SIDEBAR_SUMMARY)
                        .color(t.text_secondary)
                        .truncate()
                        .a11y_hidden(),
                ),
        )
        .on_press(move |s: &mut State| open_page(s, id))
}

fn phone_category_list(s: &State) -> El {
    let rows = CATEGORIES
        .iter()
        .map(|c| phone_category_row(s, c))
        .collect();
    col().w_full().pt(16.0).child(group(s, rows))
}

fn phone_category_row(s: &State, c: &'static Category) -> El {
    let t = tok::theme(true);
    let m = Metrics::of(s);
    let summary = (c.summary)(s);
    let id = c.id;
    let key = keys::settings_cat(id);
    interactive(
        rows::base(s, &key)
            .into_button(key.clone(), c.title, ButtonFeel::Plain)
            .el(),
    )
    .description(summary.clone())
    .child(framed_icon(s, c.icon))
    .child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(title_text(s, c.title, t.text))
            .child(
                text(summary)
                    .key(keys::settings_cat_summary(id))
                    .font(m.detail)
                    .color(t.text_secondary)
                    .truncate()
                    .a11y_hidden(),
            ),
    )
    .child(disclosure(s, &key))
    .on_press(move |s: &mut State| open_page(s, id))
}

fn scroller(s: &State, key: &str, bottom: f32) -> El {
    let pad_x = match Look::of(s) {
        Look::Pointer => DESK_PAGE_PAD_X,
        Look::Touch => PHONE_PAGE_PAD_X,
    };
    col()
        .key(key.to_string())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(pad_x)
        .pb(bottom + PAGE_BOTTOM_ROOM)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
}

fn page_body(s: &State, c: &Category, bottom: f32, head: Option<El>) -> El {
    let content = col()
        .key(format!("settings-page-{}", c.id))
        .w_full()
        .max_w(PAGE_MAX_W)
        .children(head)
        .children((c.page)(s));
    scroller(s, keys::SETTINGS_BODY, bottom).child(content)
}

fn dialog(s: &State, c: Choices, avoid: [f32; 2]) -> [El; 2] {
    if c.drops_down() {
        return crate::dropdown::layer(dropdown(s, c));
    }
    let t = tok::theme(true);
    let look = Look::of(s);
    let mut body: Vec<El> = Vec::new();
    if let Some(m) = c.message {
        body.push(text(m).font(type_::LABEL).color(t.text_secondary).wrap());
    }
    if !c.options.is_empty() {
        let rows = c.options.into_iter().flat_map(|o| {
            let (pick, stays) = (o.pick, o.stays);
            let radio = radio_row(look, o.key, &o.label, o.detail.as_deref(), o.on).on_press(
                move |s: &mut State, tx: &mut Tx| {
                    if !stays {
                        close_dialog(s);
                    }
                    pick(s, tx);
                },
            );
            (o.heading.map(crate::dropdown::heading).into_iter()).chain([radio])
        });
        body.push(
            col()
                .key(keys::list(c.key))
                .w_full()
                .role("radiogroup")
                .label(c.title)
                .children(rows),
        );
    }
    body.extend(c.extra);
    let back = c.back.map(|go_back| {
        dialog_button(
            look,
            keys::SETTINGS_DIALOG_BACK,
            "Back",
            DialogTone::Secondary,
        )
        .on_press(move |s: &mut State| go_back(s))
    });
    let push_the_rest_right = back.is_some().then(|| el().grow(1.0).a11y_hidden());
    let cancel = dialog_button(
        look,
        "settings-dialog-cancel",
        "Cancel",
        DialogTone::Secondary,
    )
    .on_press(close_dialog);
    let buttons = (back.into_iter())
        .chain(push_the_rest_right)
        .chain(std::iter::once(cancel))
        .chain(c.ok)
        .collect();
    let card = dialog_card(
        look,
        "settings-dialog",
        c.title.to_string(),
        c.title,
        body,
        buttons,
    )
    .modal(true, close_dialog);
    modal_layers(look, "settings-dialog", crate::Scrim::Dialog, card, avoid)
}

fn dropdown(s: &State, c: Choices) -> El {
    let rows = c.options.into_iter().flat_map(|o| {
        let pick = o.pick;
        let option = crate::dropdown::option(s, o.key, &o.label, None, o.detail.as_deref(), o.on)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                close_dialog(s);
                pick(s, tx);
            });
        (o.heading.map(crate::dropdown::heading).into_iter()).chain([option])
    });
    let body = col()
        .w_full()
        .children(c.message.map(|m| crate::dropdown::message(&m)))
        .child(
            col()
                .key(keys::list(c.key))
                .w_full()
                .role("radiogroup")
                .label(c.title)
                .children(rows),
        );
    crate::dropdown::card(
        "settings-dialog",
        c.title.to_string(),
        match Look::of(s) {
            Look::Touch => crate::dropdown::Anchor::field(c.key),
            Look::Pointer => crate::dropdown::Anchor::below_end(c.key),
        },
        close_dialog,
        body,
    )
}

struct RadioLook {
    min_h: f32,
    pad_x: f32,
    pad_y: f32,
    gap: f32,
    radius: f32,
    ring: f32,
    ring_w: f32,
    dot: f32,
    label: TextStyle,
    detail: TextStyle,
}

const POINTER_RADIO: RadioLook = RadioLook {
    min_h: 36.0,
    pad_x: 8.0,
    pad_y: 5.0,
    gap: 10.0,
    radius: 6.0,
    ring: 16.0,
    ring_w: 1.5,
    dot: 8.0,
    label: TextStyle::new(13.5, 500.0),
    detail: TextStyle::new(12.0, 400.0),
};

const TOUCH_RADIO: RadioLook = RadioLook {
    min_h: 48.0,
    pad_x: 8.0,
    pad_y: 6.0,
    gap: 14.0,
    radius: 10.0,
    ring: 20.0,
    ring_w: 2.0,
    dot: 10.0,
    label: TextStyle::new(15.0, 500.0),
    detail: type_::LABEL,
};

impl RadioLook {
    fn of(look: Look) -> &'static Self {
        match look {
            Look::Pointer => &POINTER_RADIO,
            Look::Touch => &TOUCH_RADIO,
        }
    }
}

pub(crate) fn radio_row(
    look: Look,
    key: String,
    label: &str,
    detail: Option<&str>,
    on: bool,
) -> El {
    let t = tok::theme(true);
    let r = RadioLook::of(look);
    let accent = tok::accent(0, true);
    let mark = el()
        .size(r.ring, r.ring)
        .radius(r.ring / 2.0)
        .center()
        .border(r.ring_w, if on { accent } else { t.text_secondary })
        .children(on.then(|| el().size(r.dot, r.dot).radius(r.dot / 2.0).fill(accent)))
        .a11y_hidden();
    let mut out = row()
        .key(key)
        .w_full()
        .min_h(r.min_h)
        .px(r.pad_x)
        .py(r.pad_y)
        .gap(r.gap)
        .center_y()
        .radius(r.radius)
        .hover(t.hover)
        .press(t.press)
        .role("radio")
        .checked(on)
        .label(label)
        .child(mark)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(label.to_string())
                        .font(r.label)
                        .color(t.text)
                        .wrap()
                        .a11y_hidden(),
                )
                .children(detail.map(|d| {
                    text(d.to_string())
                        .font(r.detail)
                        .color(t.text_secondary)
                        .wrap()
                        .a11y_hidden()
                })),
        );
    if let Some(d) = detail {
        out = out.description(d.to_string());
    }
    out
}

pub(crate) fn set(s: &mut State, f: impl FnOnce(&mut Settings)) {
    f(&mut s.settings);
    crate::settings::save(s);
}

fn general_summary(s: &State) -> String {
    format!("Drag on photo: {}", s.settings.photo_drag.label())
}

fn general_page(s: &State) -> Vec<El> {
    vec![
        section(s, "Touch"),
        group(
            s,
            vec![choice_row(
                s,
                crate::settings_ui::keys::SETTING_GESTURE,
                "Drag on the photo",
                s.settings.photo_drag.label(),
                photo_drag_choices,
            )],
        ),
    ]
}

fn photo_drag_choices(s: &State) -> Choices {
    Choices {
        title: "Drag on the photo",
        message: Some("With a tool open, one finger on the photo adjusts its sliders and two fingers pan. Choose whether one finger still adjusts once zoomed in, or pans.".into()),
        key: crate::settings_ui::keys::SETTING_GESTURE,
        options: (PhotoDrag::ALL.iter().enumerate())
            .map(|(i, &g)| {
                Choice::new(
                    format!("setting-gesture-{i}"),
                    g.label(),
                    s.settings.photo_drag == g,
                    move |s| set(s, |st| st.photo_drag = g),
                )
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
        back: None,
    }
}

fn editing_summary(s: &State) -> String {
    format!("Unapplied guides: {}", s.settings.unapplied_guides.label())
}

fn editing_page(s: &State) -> Vec<El> {
    vec![
        section(s, "Guided Upright"),
        group(
            s,
            vec![choice_row(
                s,
                crate::settings_ui::keys::SETTING_GUIDES,
                "Unapplied guides when leaving",
                s.settings.unapplied_guides.label(),
                guides_choices,
            )],
        ),
    ]
}

fn guides_choices(s: &State) -> Choices {
    Choices {
        title: "Unapplied guides",
        message: Some("Guided Upright aligns the photo when you tap Done. Leaving its panel before that can ask, or always apply or discard the new guides.".into()),
        key: keys::SETTING_GUIDES,
        options: (UnappliedGuides::ALL.iter().enumerate())
            .map(|(i, &g)| {
                Choice::new(
                    keys::setting_guides(i),
                    g.label(),
                    s.settings.unapplied_guides == g,
                    move |s| set(s, |st| st.unapplied_guides = g),
                )
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
        back: None,
    }
}

fn raw_summary(s: &State) -> String {
    let on = if s.settings.raw_vignette_correction {
        "on"
    } else {
        "off"
    };
    format!("Vignette correction {on}")
}

fn raw_page(s: &State) -> Vec<El> {
    vec![
        section(s, "New RAW photos"),
        group(
            s,
            vec![switch_row(
                s,
                crate::settings_ui::keys::SETTING_VIGNETTE,
                "Vignette correction",
                "Turns on lens vignette correction when a RAW photo is opened for the first time.",
                s.settings.raw_vignette_correction,
                |s, on| set(s, |st| st.raw_vignette_correction = on),
            )],
        ),
    ]
}

fn export_summary(s: &State) -> String {
    let c = s.settings.export_choice(DynamicRange::Sdr);
    let mut parts = vec![c.format.label().to_string()];
    if let Ok(q) = export_rules(s).quality {
        parts.push(q.shown.label().to_string());
    }
    parts.push(size_label(c.size));
    parts.join(" · ")
}

fn size_label(size: SizeChoice) -> String {
    match size {
        SizeChoice::Original => "Original size".into(),
        SizeChoice::LongEdge(px) => format!("{px} px"),
    }
}

fn sharpen_label(c: SharpenChoice) -> &'static str {
    match c {
        SharpenChoice::Off => "Off",
        SharpenChoice::On(m, _) => m.label(),
    }
}

fn export_page(s: &State) -> Vec<El> {
    let c = s.settings.export_choice(DynamicRange::Sdr);
    let hdr = s.settings.export_choice(DynamicRange::Hdr);
    let fmt = c.format;
    let location = match &s.settings.export_location {
        ExportLocation::PrismAlbum => "Prism album (Pictures/Prism)".to_string(),
        ExportLocation::Folder { name, .. } => name.clone(),
    };
    let rules = export_rules(s);
    let quality = match rules.quality {
        Ok(q) => choice_row(
            s,
            crate::settings_ui::keys::SETTING_EXPORT_QUALITY,
            "Quality",
            q.shown.label(),
            quality_choices,
        ),
        Err(why) => unavailable_row(
            s,
            crate::settings_ui::keys::SETTING_EXPORT_QUALITY,
            "Quality",
            why,
        ),
    };
    let depth = match rules.high_depth {
        Ok(high) => {
            let v = if c.depth == BitDepthChoice::High {
                high
            } else {
                "8-bit"
            };
            choice_row(
                s,
                crate::settings_ui::keys::SETTING_EXPORT_DEPTH,
                "Bit depth",
                v,
                depth_choices,
            )
        }
        Err(why) => unavailable_row(
            s,
            crate::settings_ui::keys::SETTING_EXPORT_DEPTH,
            "Bit depth",
            why,
        ),
    };
    let space = match rules.space {
        Ok(spaces) => choice_row(
            s,
            crate::settings_ui::keys::SETTING_EXPORT_SPACE,
            "Colour space",
            spaces.shown.label(),
            space_choices,
        ),
        Err(why) => unavailable_row(
            s,
            crate::settings_ui::keys::SETTING_EXPORT_SPACE,
            "Colour space",
            why,
        ),
    };
    let amount = match rules.sharpening {
        Some((_, a)) => choice_row(
            s,
            crate::settings_ui::keys::SETTING_EXPORT_AMOUNT,
            "Sharpening amount",
            a.label(),
            amount_choices,
        ),
        None => unavailable_row(
            s,
            crate::settings_ui::keys::SETTING_EXPORT_AMOUNT,
            "Sharpening amount",
            export_ui::SHARPENING_IS_OFF,
        ),
    };
    vec![
        lede(
            s,
            "Every export starts from these; the export panel changes only its own export. Library exports use them as they are.",
        ),
        section(s, "Saving"),
        group(
            s,
            vec![choice_row(
                s,
                crate::settings_ui::keys::SETTING_EXPORT_WHERE,
                "Export location",
                location,
                location_choices,
            )],
        ),
        section(s, "File"),
        group(
            s,
            vec![
                choice_row(
                    s,
                    crate::settings_ui::keys::SETTING_EXPORT_FORMAT,
                    "Format",
                    fmt.label(),
                    format_choices,
                ),
                quality,
                depth,
                space,
            ],
        ),
        section(s, "HDR photos"),
        group(
            s,
            vec![
                choice_row(
                    s,
                    crate::settings_ui::keys::SETTING_EXPORT_HDR_FORMAT,
                    "Format",
                    hdr.format.label(),
                    hdr_format_choices,
                ),
                choice_row(
                    s,
                    crate::settings_ui::keys::SETTING_EXPORT_HDR_SPACE,
                    "Colour space",
                    hdr.space.label(),
                    hdr_space_choices,
                ),
            ],
        ),
        section(s, "Size and sharpening"),
        group(
            s,
            vec![
                choice_row(
                    s,
                    crate::settings_ui::keys::SETTING_EXPORT_SIZE,
                    "Size",
                    size_label(c.size),
                    size_choices,
                ),
                choice_row(
                    s,
                    crate::settings_ui::keys::SETTING_EXPORT_SHARPEN,
                    "Output sharpening",
                    sharpen_label(c.sharpen),
                    sharpen_choices,
                ),
                amount,
            ],
        ),
        section(s, "Metadata"),
        group(
            s,
            vec![switch_row(
                s,
                crate::settings_ui::keys::SETTING_EXPORT_LOCATION,
                "Keep location",
                "Keep the original's GPS position in the file.",
                c.keep_location,
                |s, on| apply_export(s, &|c| c.keep_location = on),
            )],
        ),
    ]
}

fn apply_export(s: &mut State, f: &dyn Fn(&mut ExportChoice)) {
    apply_export_of(s, DynamicRange::Sdr, f);
}

fn apply_export_of(s: &mut State, range: DynamicRange, f: &dyn Fn(&mut ExportChoice)) {
    let mut c = s.settings.export_choice(range);
    f(&mut c);
    set(s, |st| st.set_export_choice(c));
}

fn export_choices<T: Copy + PartialEq + 'static>(
    title: &'static str,
    key: &'static str,
    items: impl IntoIterator<Item = (T, String, &'static str)>,
    current: T,
    f: fn(&mut ExportChoice, T),
) -> Choices {
    export_choices_of(DynamicRange::Sdr, title, key, items, current, f)
}

fn export_choices_of<T: Copy + PartialEq + 'static>(
    range: DynamicRange,
    title: &'static str,
    key: &'static str,
    items: impl IntoIterator<Item = (T, String, &'static str)>,
    current: T,
    f: fn(&mut ExportChoice, T),
) -> Choices {
    Choices {
        title,
        message: None,
        key,
        options: items
            .into_iter()
            .map(|(v, k, label)| {
                Choice::new(format!("{key}-{k}"), label, v == current, move |s| {
                    apply_export_of(s, range, &|c| f(c, v))
                })
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
        back: None,
    }
}

fn export_rules(s: &State) -> export_ui::ExportRules {
    export_rules_of(s, DynamicRange::Sdr)
}

fn export_rules_of(s: &State, range: DynamicRange) -> export_ui::ExportRules {
    export_ui::ExportRules::of(
        &s.settings.export_choice(range),
        s.lib.media.heic_supported(),
    )
}

fn format_choices(s: &State) -> Choices {
    format_choices_of(
        s,
        DynamicRange::Sdr,
        crate::settings_ui::keys::SETTING_EXPORT_FORMAT,
    )
}

fn hdr_format_choices(s: &State) -> Choices {
    format_choices_of(
        s,
        DynamicRange::Hdr,
        crate::settings_ui::keys::SETTING_EXPORT_HDR_FORMAT,
    )
}

fn format_choices_of(s: &State, range: DynamicRange, key: &'static str) -> Choices {
    let formats = export_rules_of(s, range).formats;
    let mut c = export_choices_of(
        range,
        "Format",
        key,
        formats
            .iter()
            .map(|&f| (f, f.extension().to_string(), f.label())),
        s.settings.export_choice(range).format,
        |c, f| c.format = f,
    );
    for (o, f) in c.options.iter_mut().zip(formats) {
        o.detail = f.note().map(str::to_string);
    }
    c
}

fn quality_choices(s: &State) -> Choices {
    let qualities = export_rules(s)
        .quality
        .unwrap_or_else(|_| export_ui::Qualities {
            offered: Vec::new(),
            shown: s.settings.export_choice(DynamicRange::Sdr).quality,
        });
    export_choices(
        "Quality",
        crate::settings_ui::keys::SETTING_EXPORT_QUALITY,
        qualities
            .offered
            .into_iter()
            .map(|q| (q, quality_key(q).to_string(), q.label())),
        qualities.shown,
        |c, q| c.quality = q,
    )
}

fn depth_choices(s: &State) -> Choices {
    let high = export_rules(s).high_depth.unwrap_or("16-bit");
    export_choices(
        "Bit depth",
        crate::settings_ui::keys::SETTING_EXPORT_DEPTH,
        [
            (BitDepthChoice::Eight, "8".to_string(), "8-bit"),
            (BitDepthChoice::High, "high".to_string(), high),
        ],
        s.settings.export_bit_depth,
        |c, d| c.depth = d,
    )
}

fn space_choices(s: &State) -> Choices {
    space_choices_of(
        s,
        DynamicRange::Sdr,
        crate::settings_ui::keys::SETTING_EXPORT_SPACE,
    )
}

fn hdr_space_choices(s: &State) -> Choices {
    space_choices_of(
        s,
        DynamicRange::Hdr,
        crate::settings_ui::keys::SETTING_EXPORT_HDR_SPACE,
    )
}

fn space_choices_of(s: &State, range: DynamicRange, key: &'static str) -> Choices {
    let spaces = export_rules_of(s, range)
        .space
        .unwrap_or_else(|_| export_ui::Spaces {
            offered: Vec::new(),
            shown: ColorSpaceChoice::Srgb,
        });
    export_choices_of(
        range,
        "Colour space",
        key,
        (spaces.offered.into_iter()).map(|sp| (sp, space_key(sp).to_string(), sp.label())),
        spaces.shown,
        |c, sp| c.space = sp,
    )
}

fn sharpen_choices(s: &State) -> Choices {
    let medium = match s.settings.export_sharpening {
        SharpenChoice::Off => None,
        SharpenChoice::On(m, _) => Some(m),
    };
    let mut c = export_choices(
        "Output sharpening",
        crate::settings_ui::keys::SETTING_EXPORT_SHARPEN,
        std::iter::once((None, "off".to_string(), "Off")).chain(
            (crate::export::Medium::ALL.into_iter())
                .map(|m| (Some(m), medium_key(m).to_string(), m.label())),
        ),
        medium,
        |c, m| {
            c.sharpen = match m {
                None => SharpenChoice::Off,
                Some(m) => match c.sharpen {
                    SharpenChoice::On(_, a) => SharpenChoice::On(m, a),
                    SharpenChoice::Off => SharpenChoice::On(m, Amount::Standard),
                },
            }
        },
    );
    c.message = Some("Sharpens for where the photo will be seen, after resizing.".into());
    c
}

fn amount_choices(s: &State) -> Choices {
    let amount = match s.settings.export_sharpening {
        SharpenChoice::On(_, a) => a,
        SharpenChoice::Off => Amount::Standard,
    };
    export_choices(
        "Sharpening amount",
        crate::settings_ui::keys::SETTING_EXPORT_AMOUNT,
        (Amount::ALL.into_iter()).map(|a| (a, amount_key(a).to_string(), a.label())),
        amount,
        |c, a| {
            if let SharpenChoice::On(m, _) = c.sharpen {
                c.sharpen = SharpenChoice::On(m, a);
            }
        },
    )
}

fn size_choices(s: &State) -> Choices {
    let typing = EdgeEntry::SettingsSizeDialog.of(s).is_some();
    let size = s.settings.export_size;
    let mut options = vec![
        Choice::new(
            "setting-export-size-original".into(),
            "Original",
            !typing && size == SizeChoice::Original,
            |s| apply_export(s, &|c| c.size = SizeChoice::Original),
        )
        .detail("Photos are never enlarged."),
    ];
    options.extend(SizeChoice::PRESETS.into_iter().map(|px| {
        Choice::new(
            format!("setting-export-size-{px}"),
            format!("{px} px"),
            !typing && size == SizeChoice::LongEdge(px),
            move |s| apply_export(s, &|c| c.size = SizeChoice::LongEdge(px)),
        )
    }));
    let custom = Choice {
        detail: size.custom().then(|| size_label(size)),
        stays: true,
        pick: Rc::new(move |s, _| {
            let size = s.settings.export_size;
            s.lib.settings.size_edge.get_or_insert_with(|| {
                rune::TextEdit::new(match size {
                    SizeChoice::LongEdge(px) => px.to_string(),
                    SizeChoice::Original => String::new(),
                })
            });
        }),
        ..Choice::new(
            "setting-export-size-custom".into(),
            "Custom",
            typing || size.custom(),
            |_| {},
        )
    };
    options.push(custom);
    let ok = typing.then(|| {
        let valid = EdgeEntry::SettingsSizeDialog
            .of(s)
            .is_some_and(|e| export_ui::edge_error(&e.text).is_none());
        let ok = dialog_button(
            crate::Look::of(s),
            "setting-export-size-ok",
            "OK",
            DialogTone::Primary,
        );
        if valid {
            ok.on_press(take_edge)
        } else {
            ok.unavailable()
        }
    });
    Choices {
        title: "Size",
        message: Some("Long edge in pixels.".into()),
        key: crate::settings_ui::keys::SETTING_EXPORT_SIZE,
        options,
        extra: export_ui::edge_field(
            s,
            "setting-export",
            EdgeEntry::SettingsSizeDialog,
            |s, f| {
                apply_export(s, f);
                close_dialog(s);
            },
        ),
        ok,
        back: None,
    }
}

fn take_edge(s: &mut State) {
    export_ui::commit_edge(s, EdgeEntry::SettingsSizeDialog, apply_export);
    close_dialog(s);
}

fn location_choices(s: &State) -> Choices {
    let loc = &s.settings.export_location;
    let mut options = vec![
        Choice::new(
            "setting-export-where-album".into(),
            "Prism album",
            *loc == ExportLocation::PrismAlbum,
            |s| set_location(s, ExportLocation::PrismAlbum),
        )
        .detail("Pictures/Prism"),
    ];
    if let ExportLocation::Folder { name, .. } = loc {
        options.push(Choice::new(
            "setting-export-where-current".into(),
            name.clone(),
            true,
            |_| {},
        ));
    }
    let other = matches!(loc, ExportLocation::Folder { .. });
    options.push(Choice {
        pick: Rc::new(choose_export_folder),
        ..Choice::new(
            "setting-export-where-folder".into(),
            if other {
                "Choose another folder…"
            } else {
                "Choose a folder…"
            },
            false,
            |_| {},
        )
    });
    Choices {
        title: "Export location",
        message: Some("A name already there gets a number added.".into()),
        key: crate::settings_ui::keys::SETTING_EXPORT_WHERE,
        options,
        extra: Vec::new(),
        ok: None,
        back: None,
    }
}

fn choose_export_folder(s: &mut State, tx: &mut Tx) {
    if s.lib.media.pick_export_folder() {
        s.lib.picking_folder = true;
        tx.wake_after(FOLDER_POLL);
        return;
    }
    let options = FileDialogOptions {
        title: "Export location".into(),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, res, _tx: &mut Tx| match res {
        Ok(Some(dir)) => {
            let name = dir
                .file_name()
                .map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into());
            let uri = dir.to_string_lossy().into_owned();
            set_location(s, ExportLocation::Folder { uri, name });
        }
        Ok(None) => {}
        Err(e) => s.toast_what_happened(format!("Couldn't choose a folder: {e}"), ToastKind::Error),
    });
}

const FOLDER_POLL: Duration = Duration::from_millis(250);

pub(crate) fn land_folder_pick(s: &mut State, tx: &mut Tx) -> bool {
    if !s.lib.picking_folder {
        return false;
    }
    let Some(answer) = s.lib.media.picked_export_folder() else {
        tx.wake_after(FOLDER_POLL);
        return false;
    };
    s.lib.picking_folder = false;
    if let Some(loc) = answer {
        set_location(s, loc);
    }
    true
}

fn set_location(s: &mut State, loc: ExportLocation) {
    let old = std::mem::replace(&mut s.settings.export_location, loc);
    if matches!(old, ExportLocation::Folder { .. }) && old != s.settings.export_location {
        s.lib.media.release_export_folder(&old);
    }
    crate::settings::save(s);
}

const REPO: &str = "https://github.com/bitmvk/prism";
const NOTICES: &str = "https://github.com/bitmvk/prism/blob/main/THIRD_PARTY_NOTICES.md";

fn about_summary(_: &State) -> String {
    format!("Prism {}", env!("CARGO_PKG_VERSION"))
}

fn about_page(s: &State) -> Vec<El> {
    let link = |url: &'static str| -> Option<Press> {
        Some(Rc::new(move |s: &mut State, tx: &mut Tx| {
            if let Err(e) = tx.open_url(url) {
                s.toast_what_happened(format!("Couldn't open the link: {e}"), ToastKind::Error);
            }
        }))
    };
    vec![
        section(s, "Prism"),
        group(
            s,
            vec![
                info_row(
                    s,
                    "settings-about-version",
                    "Version",
                    env!("CARGO_PKG_VERSION"),
                ),
                info_row(
                    s,
                    "settings-about-license",
                    "Licence",
                    env!("CARGO_PKG_LICENSE"),
                ),
            ],
        ),
        section(s, "Links"),
        group(
            s,
            vec![
                action_row(
                    s,
                    crate::settings_ui::keys::SETTINGS_ABOUT_SOURCE,
                    "Source code",
                    Some("github.com/bitmvk/prism".into()),
                    Tone::Plain,
                    link(REPO),
                ),
                action_row(
                    s,
                    "settings-about-notices",
                    "Open-source licences",
                    Some("The licences of the libraries and icons Prism uses".into()),
                    Tone::Plain,
                    link(NOTICES),
                ),
            ],
        ),
        section(s, "Diagnostics"),
        group(
            s,
            vec![action_row(
                s,
                crate::settings_ui::keys::SETTINGS_ABOUT_DIAGNOSTICS,
                "Share diagnostic log",
                Some("Crash reasons and recent activity for debugging".into()),
                Tone::Plain,
                Some(Rc::new(|s: &mut State, _tx: &mut Tx| {
                    share_the_diagnostic_log(s, crate::diag::log_path())
                })),
            )],
        ),
        note(s, "Each AI model's licence is listed with it in AI masks."),
    ]
}

fn share_the_diagnostic_log(s: &mut State, log: Option<std::path::PathBuf>) {
    let text = crate::diag::snapshot(s.lib.media.as_ref());
    let (said, kind) = if s.lib.media.share_text("Prism diagnostic log", &text) {
        ("Opened share sheet".to_string(), ToastKind::Info)
    } else if let Some(log) = log {
        let export = log.with_file_name("diag-export.txt");
        match std::fs::write(&export, &text) {
            Ok(()) => (
                format!("Diagnostic log saved to {}", export.display()),
                ToastKind::Info,
            ),
            Err(e) => (
                format!("Can't save the diagnostic log: {e}"),
                ToastKind::Error,
            ),
        }
    } else {
        ("No diagnostic log available".to_string(), ToastKind::Info)
    };
    s.toast_what_happened(said, kind);
}

pub(crate) mod keys {
    pub(crate) const SETTING_EXPORT_AMOUNT: &str = "setting-export-amount";
    pub(crate) const SETTING_EXPORT_DEPTH: &str = "setting-export-depth";
    pub(crate) const SETTING_EXPORT_FORMAT: &str = "setting-export-format";
    pub(crate) const SETTING_EXPORT_HDR_FORMAT: &str = "setting-export-hdr-format";
    pub(crate) const SETTING_EXPORT_HDR_SPACE: &str = "setting-export-hdr-space";
    pub(crate) const SETTING_EXPORT_LOCATION: &str = "setting-export-location";
    pub(crate) const SETTING_EXPORT_QUALITY: &str = "setting-export-quality";
    pub(crate) const SETTING_EXPORT_SHARPEN: &str = "setting-export-sharpen";
    pub(crate) const SETTING_EXPORT_SIZE: &str = "setting-export-size";
    pub(crate) const SETTING_EXPORT_SPACE: &str = "setting-export-space";
    pub(crate) const SETTING_EXPORT_WHERE: &str = "setting-export-where";
    pub(crate) const SETTING_GESTURE: &str = "setting-gesture";
    pub(crate) const SETTING_VIGNETTE: &str = "setting-vignette";
    pub(crate) const SETTINGS_ABOUT_DIAGNOSTICS: &str = "settings-about-diagnostics";
    pub(crate) const SETTINGS_ABOUT_SOURCE: &str = "settings-about-source";
    pub(crate) const SETTINGS_BODY: &str = "settings-body";
    pub(crate) const SETTINGS_DIALOG_BACK: &str = "settings-dialog-back";
    pub(crate) const SETTINGS_TITLE: &str = "settings-title";

    pub(crate) const SETTINGS_LIST: &str = "settings-list";
    pub(crate) const SETTINGS_HEADING: &str = "settings-heading";
    pub(crate) const SETTINGS_SCREEN: &str = "settings-screen";
    pub(crate) const SETTINGS_OVERLAY: &str = "settings-overlay";
    pub(crate) const SETTINGS_BACK: &str = "settings-back";
    pub(crate) const SETTINGS_CRUMBS: &str = "settings-crumbs";
    pub(crate) const SETTINGS_CRUMB_ROOT: &str = "settings-crumb-root";
    pub(crate) const SETTINGS_CRUMBS_BAR: &str = "settings-crumbs-bar";
    pub(crate) const SETTINGS_VIEWPORT: &str = "settings-viewport";
    pub(crate) const SETTINGS_TOP_RULE: &str = "settings-top-rule";
    pub(crate) const SETTINGS_TOP_BAR: &str = "settings-top-bar";
    pub(crate) const SETTINGS_ROUTE_ROOT: &str = "settings-route-root";
    pub(crate) const SETTING_GUIDES: &str = "setting-guides";

    pub(crate) fn settings_cat(id: &str) -> String {
        format!("settings-cat-{id}")
    }

    pub(crate) fn settings_crumb(id: &str) -> String {
        format!("settings-crumb-{id}")
    }

    pub(crate) fn settings_crumb_sub(id: &str) -> String {
        format!("settings-crumb-sub-{id}")
    }

    pub(crate) fn crumb_label(crumb: &str) -> String {
        format!("{crumb}-label")
    }

    pub(crate) fn crumb_separator(crumb: &str) -> String {
        format!("{crumb}-sep")
    }

    pub(crate) fn settings_route_category(id: &str) -> String {
        format!("settings-route-cat-{id}")
    }

    pub(crate) fn settings_route_sub_page(id: &str, source: &str) -> String {
        format!("settings-route-sub-{id}-{source}")
    }

    pub(crate) fn chevron(owner: &str) -> String {
        format!("{owner}-chevron")
    }

    pub(crate) fn settings_cat_summary(id: &str) -> String {
        format!("settings-cat-{id}-summary")
    }

    pub(crate) fn setting_guides(index: usize) -> String {
        format!("{SETTING_GUIDES}-{index}")
    }

    pub(crate) fn list(key: &str) -> String {
        format!("{key}-list")
    }

    pub(crate) fn detail(key: &str) -> String {
        format!("{key}-detail")
    }

    pub(crate) fn na(key: &str) -> String {
        format!("{key}-na")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diagnostic_log_that_could_not_be_saved_is_not_called_saved() {
        let dir = crate::library::tests::temp_dir("diag-export");
        let mut s = State::new::<crate::app_tests::PhoneTest>();
        share_the_diagnostic_log(&mut s, Some(dir.join("gone").join("diag.log")));
        let said = crate::app_tests::toast_text(&s);
        assert!(said.starts_with("Can't save the diagnostic log"), "{said}");
        s.toasts.dismiss_all();
        share_the_diagnostic_log(&mut s, Some(dir.join("diag.log")));
        let said = crate::app_tests::toast_text(&s);
        assert!(said.starts_with("Diagnostic log saved to"), "{said}");
        assert!(dir.join("diag-export.txt").exists());
    }

    #[test]
    fn closing_the_size_dialog_ends_only_its_own_entry() {
        let mut s = State::new::<crate::app_tests::PhoneTest>();
        EdgeEntry::ExportPanel.type_into(&mut s, "2400");
        EdgeEntry::SettingsSizeDialog.type_into(&mut s, "3000");
        close_dialog(&mut s);
        assert!(EdgeEntry::SettingsSizeDialog.of(&s).is_none());
        assert_eq!(
            EdgeEntry::ExportPanel.of(&s).map(|e| e.text.as_str()),
            Some("2400"),
            "a size half typed in the export panel stays"
        );
    }
}
