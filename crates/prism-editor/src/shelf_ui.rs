use crate::settings_ui::{
    Choice, Choices, Metrics, Press, SubPage, Tone, action_row, choice_row, disclosure, group,
    info_row, interactive, row_base, row_button, section, section_with, switch_row, title_text,
};
use crate::shelf::{Listed, ShelfId, ShelfKind};
use crate::value_entry::{dialog_button, dialog_field, dialog_field_text};
use crate::variations::Variation;
use crate::{ButtonFeel, DialogTone, IntoButton, Look, State, Unavailable, settings_ui};
use rune::tok;
use rune::{El, SurfaceFit, TextEdit, Tx, col, el, text, text_input};
use std::rc::Rc;

pub(crate) const NO_CATEGORY: &str = "No category";
const NEW_CATEGORY: &str = "New category";
const PREVIEW_H: f32 = 200.0;
const PREVIEW_RADIUS: f32 = 12.0;
const PREVIEW_GAP: f32 = 12.0;
const LONGEST_NAME_CHARS: usize = crate::rename::MAX_NAME_CHARS;

pub(crate) fn count_summary(s: &State, kind: ShelfKind) -> String {
    let built_in = match s.offered_on_the_shelf(kind).built_in().all().len() {
        0 => String::new(),
        n => format!(", {n} built in"),
    };
    match s.shelf(kind).listed().added().all().len() {
        0 => format!("None added{built_in}"),
        1 => format!("1 {}{built_in}", kind.one()),
        n => format!("{n} {}{built_in}", kind.several()),
    }
}

pub(crate) fn sections(
    s: &State,
    kind: ShelfKind,
    detail_of: impl Fn(ShelfId) -> String,
) -> Vec<El> {
    let added = s.shelf(kind).listed().added();
    let mut out = Vec::new();
    let rows = |items: Vec<Listed>| {
        let rows = items.into_iter();
        group(
            s,
            rows.map(|i| item_row(s, kind, &i, detail_of(i.id)))
                .collect(),
        )
    };
    let categories = added.categories();
    let uncategorized = added.in_category(None);
    if !uncategorized.is_empty() {
        let title = match categories.is_empty() {
            true => kind.several(),
            false => NO_CATEGORY,
        };
        out.push(section(s, title));
        out.push(rows(uncategorized));
    }
    for category in &categories {
        let renamed = category.clone();
        out.push(section_with(
            s,
            category,
            row_button(s, keys::rename_category(kind, category), "Rename", None).on_press(
                move |s: &mut State| {
                    s.lib.settings.category = Some((kind, renamed.clone()));
                    open_with_field(s, &renamed, rename_category_choices);
                },
            ),
        ));
        out.push(rows(added.in_category(Some(category))));
    }
    out
}

fn show_built_in(s: &mut State, kind: ShelfKind, shown: bool) {
    settings_ui::set(s, |settings| {
        if shown {
            settings.built_in_hidden.remove(&kind);
        } else {
            settings.built_in_hidden.insert(kind);
        }
    });
}

pub(crate) fn built_in_section(
    s: &State,
    kind: ShelfKind,
    detail_of: impl Fn(ShelfId) -> String,
) -> [El; 2] {
    let shown = !s.settings.built_in_hidden.contains(&kind);
    let switch = switch_row(
        s,
        &keys::show_built_in(kind),
        &format!("Show built-in {}", kind.several()),
        &format!("The {} that come with Prism.", kind.several()),
        shown,
        match kind {
            ShelfKind::Luts => |s, on| show_built_in(s, ShelfKind::Luts, on),
            ShelfKind::Presets => |s, on| show_built_in(s, ShelfKind::Presets, on),
        },
    );
    let listed = s.offered_on_the_shelf(kind).built_in();
    let items = (listed.all().iter()).map(|i| item_row(s, kind, i, detail_of(i.id)));
    [
        section(s, "Built in"),
        group(s, std::iter::once(switch).chain(items).collect()),
    ]
}

pub(crate) fn built_in_name_and_category(s: &State, kind: ShelfKind, id: ShelfId) -> Vec<El> {
    let Some(item) = s.shelf(kind).listed().find(id) else {
        return Vec::new();
    };
    vec![
        info_row(s, keys::NAME, "Name", item.name),
        info_row(
            s,
            keys::CATEGORY,
            "Category",
            item.category.unwrap_or(NO_CATEGORY),
        ),
    ]
}

fn item_row(s: &State, kind: ShelfKind, item: &Listed, detail: String) -> El {
    let t = tok::theme(true);
    let key = keys::item(kind, item.id);
    let id = item.id;
    interactive(
        row_base(s, &key)
            .into_button(key.clone(), item.name, ButtonFeel::Plain)
            .el(),
    )
    .description(detail.clone())
    .child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(title_text(s, item.name, t.text))
            .child(
                text(detail)
                    .key(settings_ui::keys::detail(&key))
                    .font(Metrics::of(s).detail)
                    .color(t.text_secondary)
                    .wrap()
                    .a11y_hidden(),
            ),
    )
    .child(disclosure(s, &key))
    .on_press(move |s: &mut State| s.lib.settings.open_sub_page(SubPage::Shelved(kind, id)))
}

pub(crate) fn page_title(s: &State, kind: ShelfKind) -> Option<String> {
    let id = open_item(s, kind)?;
    Some(s.shelf(kind).listed().find(id)?.name.to_string())
}

pub(crate) fn open_item(s: &State, kind: ShelfKind) -> Option<ShelfId> {
    match s.lib.settings.sub_page()? {
        SubPage::Shelved(of, id) if *of == kind => {
            s.shelf(kind).listed().find(*id)?;
            Some(*id)
        }
        _ => None,
    }
}

fn open_item_of_any_kind(s: &State) -> Option<(ShelfKind, ShelfId)> {
    match s.lib.settings.sub_page()? {
        SubPage::Shelved(kind, id) => {
            s.shelf(*kind).listed().find(*id)?;
            Some((*kind, *id))
        }
        SubPage::Source(_) => None,
    }
}

pub(crate) fn name_and_category_rows(s: &State, kind: ShelfKind, id: ShelfId) -> Vec<El> {
    let Some(item) = s.shelf(kind).listed().find(id) else {
        return Vec::new();
    };
    let name = item.name.to_string();
    let rename: Press = Rc::new(move |s: &mut State, _: &mut Tx| {
        open_with_field(s, &name, rename_choices);
    });
    vec![
        settings_ui::value_row(s, keys::NAME, "Name", item.name, rename),
        choice_row(
            s,
            keys::CATEGORY,
            "Category",
            item.category.unwrap_or(NO_CATEGORY),
            category_choices,
        ),
    ]
}

pub(crate) fn delete_row(s: &State, kind: ShelfKind) -> El {
    action_row(
        s,
        keys::DELETE,
        &format!("Delete {}", kind.one()),
        Some("Photos that use it keep it".into()),
        Tone::Danger,
        Some(Rc::new(|s: &mut State, _: &mut Tx| {
            settings_ui::open_dialog(s, delete_choices)
        })),
    )
}

pub(crate) fn preview(s: &State, variation: Variation, label: &str) -> El {
    el().w_full().pt(PREVIEW_GAP).child(
        el().key(keys::PREVIEW)
            .w_full()
            .h(PREVIEW_H)
            .radius(PREVIEW_RADIUS)
            .pixels_fit(&s.picture_of(variation), SurfaceFit::Fit)
            .label(label.to_string()),
    )
}

pub(crate) fn open_with_field(s: &mut State, typed: &str, build: fn(&State) -> Choices) {
    settings_ui::open_dialog(s, build);
    let mut edit = TextEdit::new(typed);
    edit.anchor = 0;
    edit.focus = edit.text.len();
    s.lib.settings.field = edit;
}

pub(crate) fn typed_name(s: &State) -> Option<String> {
    let name: String = s
        .lib
        .settings
        .field
        .text
        .trim()
        .chars()
        .take(LONGEST_NAME_CHARS)
        .collect();
    (!name.is_empty()).then_some(name)
}

pub(crate) fn name_field(s: &State, label: &str, submit: fn(&mut State)) -> El {
    let t = tok::theme(true);
    let look = Look::of(s);
    let input = text_input(&s.lib.settings.field, dialog_field_text(look))
        .key(keys::FIELD)
        .single_line()
        .label(label.to_string())
        .placeholder(label.to_string(), t.text_secondary)
        .color(t.text)
        .w_full()
        .on_edit(|s: &mut State| &mut s.lib.settings.field)
        .on_submit(move |s: &mut State, _| {
            if typed_name(s).is_some() {
                submit(s);
            }
        });
    dialog_field(look, input, true)
}

pub(crate) fn ok_once_named(s: &State, label: &str, press: fn(&mut State)) -> El {
    let ok = dialog_button(Look::of(s), keys::OK, label, DialogTone::Primary);
    match typed_name(s) {
        Some(_) => ok.default_button().on_press(press),
        None => ok.unavailable(),
    }
}

fn field_dialog(s: &State, title: &'static str, ok: &str, submit: fn(&mut State)) -> Choices {
    Choices {
        title,
        message: None,
        key: keys::NAME,
        options: Vec::new(),
        extra: vec![name_field(s, "Name", submit)],
        ok: Some(ok_once_named(s, ok, submit)),
        back: None,
    }
}

fn rename_choices(s: &State) -> Choices {
    field_dialog(s, "Rename", "Rename", |s| {
        if let (Some((kind, id)), Some(name)) = (open_item_of_any_kind(s), typed_name(s)) {
            s.change_shelf(kind, |shelf| shelf.rename(id, name));
        }
        settings_ui::close_dialog(s);
    })
}

fn rename_category_choices(s: &State) -> Choices {
    field_dialog(s, "Rename category", "Rename", |s| {
        if let (Some((kind, from)), Some(to)) = (s.lib.settings.category.take(), typed_name(s)) {
            s.change_shelf(kind, |shelf| shelf.rename_category(&from, to));
        }
        settings_ui::close_dialog(s);
    })
}

fn delete_choices(s: &State) -> Choices {
    Choices {
        title: "Delete it?",
        message: Some("Photos that use it keep it. This can't be undone.".into()),
        key: keys::DELETE,
        options: Vec::new(),
        extra: Vec::new(),
        ok: Some(
            dialog_button(Look::of(s), keys::OK, "Delete", DialogTone::Danger).on_press(
                |s: &mut State| {
                    let open = open_item_of_any_kind(s);
                    settings_ui::close_dialog(s);
                    if let Some((kind, id)) = open {
                        s.lib.settings.close_sub_page();
                        s.change_shelf(kind, |shelf| shelf.remove(id));
                    }
                },
            ),
        ),
        back: None,
    }
}

pub(crate) struct CategoryPicker {
    pub(crate) kind: ShelfKind,
    pub(crate) chosen: Option<String>,
    pub(crate) choose: fn(&mut State, Option<String>),
    pub(crate) back: Option<fn(&mut State)>,
}

pub(crate) fn category_picker(
    s: &State,
    picker: CategoryPicker,
    add_typed: fn(&mut State),
) -> Choices {
    let CategoryPicker {
        kind,
        chosen,
        choose,
        back,
    } = picker;
    let mut categories = s.shelf(kind).listed().categories();
    if let Some(new) = chosen.as_ref().filter(|c| !categories.contains(c)) {
        categories.push(new.clone());
    }
    let named = categories.into_iter().map(Some);
    let options = std::iter::once(None)
        .chain(named)
        .map(|category: Option<String>| {
            let label = category.clone().unwrap_or_else(|| NO_CATEGORY.to_string());
            let on = category == chosen;
            let mut choice = Choice::new(
                keys::category(category.as_deref()),
                label,
                on,
                move |s: &mut State| choose(s, category.clone()),
            );
            choice.stays = back.is_some();
            choice
        })
        .collect();
    Choices {
        title: "Category",
        message: None,
        key: keys::CATEGORY,
        options,
        extra: vec![name_field(s, NEW_CATEGORY, add_typed)],
        ok: Some(ok_once_named(s, "Add category", add_typed)),
        back,
    }
}

pub(crate) fn typed_category(s: &State, kind: ShelfKind) -> Option<String> {
    let typed = typed_name(s)?;
    Some(
        s.shelf(kind)
            .listed()
            .category_spelled_like(&typed)
            .unwrap_or(typed),
    )
}

fn category_choices(s: &State) -> Choices {
    let open = open_item_of_any_kind(s);
    let kind = open.map_or(ShelfKind::Luts, |(kind, _)| kind);
    let item = open.and_then(|(kind, id)| s.shelf(kind).listed().find(id));
    let chosen = item.and_then(|i| i.category.map(str::to_string));
    category_picker(
        s,
        CategoryPicker {
            kind,
            chosen,
            choose: move_the_open_item,
            back: None,
        },
        |s| {
            let category = open_item_of_any_kind(s).and_then(|(kind, _)| typed_category(s, kind));
            move_the_open_item(s, category);
            settings_ui::close_dialog(s);
        },
    )
}

fn move_the_open_item(s: &mut State, category: Option<String>) {
    if let Some((kind, id)) = open_item_of_any_kind(s) {
        s.change_shelf(kind, |shelf| shelf.move_to(id, category));
    }
}

pub(crate) mod keys {
    use crate::shelf::{ShelfId, ShelfKind};

    pub(crate) const PREVIEW: &str = "settings-shelved-preview";
    pub(crate) const NAME: &str = "settings-shelved-name";
    pub(crate) const CATEGORY: &str = "settings-shelved-category";
    pub(crate) const DELETE: &str = "settings-shelved-delete";
    pub(crate) const FIELD: &str = "settings-shelved-field";
    pub(crate) const OK: &str = "settings-shelved-ok";

    pub(crate) fn item(kind: ShelfKind, id: ShelfId) -> String {
        format!("settings-{}-item-{id}", kind.settings_page())
    }

    pub(crate) fn show_built_in(kind: ShelfKind) -> String {
        format!("settings-{}-show-built-in", kind.settings_page())
    }

    pub(crate) fn rename_category(kind: ShelfKind, category: &str) -> String {
        format!("settings-{}-rename-{category}", kind.settings_page())
    }

    pub(crate) fn category(category: Option<&str>) -> String {
        match category {
            Some(category) => format!("{CATEGORY}-named-{category}"),
            None => format!("{CATEGORY}-none"),
        }
    }
}
