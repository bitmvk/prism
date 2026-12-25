use super::screen::{FONT, FONT_STRONG, SIDE_PAD, SMALL, section, side_row};
use super::tagging::{self, PickerRow, TagFilter, TagSpread, TagsOn, keys};
use super::*;
use crate::DialogTone;
use crate::UiIcon;
use crate::library::{MAX_TAG_NAME_CHARS, Tag, TagId};
use crate::value_entry::{dialog_button, dialog_card, dialog_field, dialog_field_text};
use crate::{ButtonFeel, IntoButton, Look};

const PICKER_W: f32 = 320.0;
const PICKER_ROW_H: f32 = 28.0;
const PICKER_ABOVE_THE_SELECTION_BAR: f32 = 62.0;
const PICKER_PAINT_ORDER: i16 = 30;
const ON_SOME_OPACITY: f32 = 0.6;

pub(super) fn sidebar_section(s: &State, counts: &DeskCounts) -> Vec<El> {
    let t = tok::theme(true);
    let mut rows = vec![section("TAGS")];
    let tags = s.lib.library.tags();
    if tags.is_empty() {
        rows.push(
            text("Select photos and press T to tag them.")
                .font(SMALL)
                .color(t.text_secondary)
                .px(SIDE_PAD)
                .py(4.0)
                .wrap(),
        );
        return rows;
    }
    rows.push(
        side_row(
            s,
            keys::UNTAGGED.into(),
            UiIcon::Tag,
            "Untagged".into(),
            Some(counts.untagged.to_string()),
            s.lib.desk.tag_filter == TagFilter::Untagged,
            0.0,
        )
        .on_press(tagging::press_untagged_in_the_sidebar),
    );
    rows.extend(tags.by_name().into_iter().map(|tag| {
        let id = tag.id;
        side_row(
            s,
            keys::sidebar_tag(id),
            UiIcon::Tag,
            tag.name.to_string(),
            Some(counts.tagged.get(&id).copied().unwrap_or(0).to_string()),
            s.lib.desk.tag_filter.holds(id),
            0.0,
        )
        .help("Ctrl+click to combine tags")
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tagging::press_tag_in_the_sidebar(s, id, tx.mods());
        })
        .on_secondary_press(move |_: &mut State, at: rune::PointerPress, tx: &mut Tx| {
            tag_menu(id, at, tx);
        })
    }));
    rows
}

fn tag_menu(tag: TagId, at: rune::PointerPress, tx: &mut Tx) {
    let menu = crate::desktop::context_menu([
        ("rename", "Rename…".into(), true),
        ("delete", "Delete tag…".into(), true),
    ]);
    tx.popup_menu(
        menu,
        at,
        move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
            Some("rename") => {
                tagging::start_renaming(s, tag);
                tx.focus(keys::TAG_RENAME_FIELD, true);
            }
            Some("delete") => s.lib.confirm = Some(LibraryConfirm::DeleteTag(tag)),
            _ => {}
        },
    );
}

pub(super) fn info_section(s: &State) -> El {
    let t = tok::theme(true);
    let on = tagging::tags_on_the_targets(s);
    let heading = match on.photos {
        0 | 1 => "TAGS".to_string(),
        n => format!("TAGS ON {n} PHOTOS"),
    };
    let by_name = s.lib.library.tags().by_name();
    let chips = by_name
        .into_iter()
        .filter_map(|tag| match on.spread(tag.id) {
            TagSpread::Absent => None,
            TagSpread::Partial(n) => Some(info_chip(s, tag, Some((n, on.photos)))),
            TagSpread::Complete => Some(info_chip(s, tag, None)),
        });
    let add = row()
        .h(24.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(12.0)
        .border(1.0, Color::WHITE.alpha(0.16))
        .into_button(keys::INFO_ADD_TAG, "Add tag", ButtonFeel::Chip)
        .help("Add tag (T)")
        .el()
        .child(icon(s, UiIcon::Add, 13.0).a11y_hidden())
        .child(text("Add tag").font(SMALL).color(t.text).a11y_hidden())
        .on_press(tagging::open_picker);
    col()
        .w_full()
        .gap(6.0)
        .child(
            text(heading)
                .font(super::screen::SECTION)
                .color(t.text_secondary),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .children(chips)
                .child(add),
        )
}

fn info_chip(s: &State, tag: &Tag, on_some: Option<(usize, usize)>) -> El {
    let t = tok::theme(true);
    let id = tag.id;
    let name = tag.name.to_string();
    let label = match on_some {
        Some((n, of)) => format!("{name} · {n} of {of}"),
        None => name.clone(),
    };
    let shown = text(label.clone())
        .font(SMALL)
        .color(t.text)
        .min_w(0.0)
        .truncate()
        .a11y_hidden();
    let named = match on_some {
        Some(_) => el()
            .min_w(0.0)
            .shrink()
            .into_button(
                keys::info_tag(id),
                format!("Add {name} to all"),
                ButtonFeel::Plain,
            )
            .help("Add to all of them")
            .el()
            .opacity(ON_SOME_OPACITY)
            .child(shown)
            .on_press(move |s: &mut State| {
                let photos = tagging::targets(s);
                tagging::toggle_and_say_so(s, &photos, id);
            }),
        None => el()
            .key(keys::info_tag(id))
            .min_w(0.0)
            .shrink()
            .child(shown),
    };
    row()
        .max_w(super::screen::INFO_PREVIEW_W)
        .h(24.0)
        .pl(9.0)
        .pr(4.0)
        .gap(3.0)
        .center_y()
        .radius(12.0)
        .fill(Color::WHITE.alpha(0.09))
        .child(named)
        .child(
            el().size(18.0, 18.0)
                .center()
                .radius(9.0)
                .into_button(
                    keys::info_remove_tag(id),
                    format!("Remove {name}"),
                    ButtonFeel::Row,
                )
                .el()
                .child(icon(s, UiIcon::Close, 9.0).a11y_hidden())
                .on_press(move |s: &mut State| tagging::remove_from_the_targets(s, id)),
        )
}

pub(super) fn picker(s: &State) -> Option<El> {
    let picker = s.lib.desk.tag_picker.as_ref()?;
    let t = tok::theme(true);
    let typed = &s.lib.desk.tag_picker_text;
    let rows = picker.rows(&typed.text, &s.lib.library);
    let highlighted = picker.highlighted(&typed.text, rows.len());
    let on = TagsOn::the(&picker.photos, &s.lib.library);
    let field = text_input(typed, FONT)
        .key(keys::TAG_PICKER_FIELD)
        .single_line()
        .label("Find or create a tag")
        .placeholder("Find or create a tag", t.text_secondary)
        .color(t.text)
        .w_full()
        .on_edit(|s: &mut State| &mut s.lib.desk.tag_picker_text)
        .on_input_key(tagging::picker_key);
    let hint = match (highlighted, rows.is_empty()) {
        (None, true) => "Type a name for your first tag",
        (None, false) => "Type or press ↓ to choose · Enter or Esc closes",
        (Some(_), _) => "Enter applies · Esc closes",
    };
    let card = col()
        .key(keys::TAG_PICKER)
        .role("dialog")
        .label("Edit tags")
        .w(PICKER_W)
        .padding(10.0)
        .gap(6.0)
        .radius(10.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .box_shadow(crate::value_entry::dialog_shadow(Look::Pointer))
        .on_focus_within_change(|s: &mut State, within, _: &mut Tx| {
            if !within {
                tagging::close_picker(s);
            }
        })
        .child(
            text(format!(
                "Tagging {}",
                tagging::photos_named(s, &picker.photos)
            ))
            .font(FONT_STRONG)
            .color(t.text)
            .truncate(),
        )
        .child(dialog_field(Look::Pointer, field, true))
        .children(
            rows.into_iter()
                .enumerate()
                .map(|(at, row)| picker_row(s, &on, at, row, highlighted == Some(at))),
        )
        .child(text(hint).font(SMALL).color(t.text_secondary));
    Some(
        row()
            .pin(
                Some(0.0),
                None,
                Some(0.0),
                Some(PICKER_ABOVE_THE_SELECTION_BAR),
            )
            .justify_center()
            .paint_order(PICKER_PAINT_ORDER)
            .child(card),
    )
}

fn picker_row(s: &State, on: &TagsOn, at: usize, choice: PickerRow, highlighted: bool) -> El {
    let t = tok::theme(true);
    let lib = &s.lib.library;
    let (label, mark, trailing) = match &choice {
        PickerRow::Create(name) => (format!("Create “{name}”"), Some(UiIcon::Add), None),
        PickerRow::Existing(tag) => {
            let name = (lib.tags().get(*tag)).map_or_else(String::new, |t| t.name.to_string());
            match on.spread(*tag) {
                TagSpread::Absent => (name, None, None),
                TagSpread::Partial(n) => (name, None, Some(format!("{n} of {}", on.photos))),
                TagSpread::Complete => (
                    name,
                    Some(UiIcon::Check),
                    highlighted.then(|| "Remove".into()),
                ),
            }
        }
    };
    row()
        .w_full()
        .h(PICKER_ROW_H)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .fill(match highlighted {
            true => crate::desktop::selected_fill(),
            false => Color::TRANSPARENT,
        })
        .into_button(keys::picker_row(at), label.clone(), ButtonFeel::Row)
        .selected(highlighted)
        .el()
        .child(
            el().size(14.0, 14.0)
                .children(mark.map(|m| icon(s, m, 13.0)))
                .a11y_hidden(),
        )
        .child(
            text(label)
                .font(FONT)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(trailing.map(|n| text(n).font(SMALL).color(t.text_secondary)))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tagging::choose_in_the_picker(s, &choice);
            tx.focus(keys::TAG_PICKER_FIELD, true);
        })
}

pub(super) fn rename_dialog(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    let rename = s.lib.desk.tag_rename.as_ref()?;
    let typed = &s.lib.desk.tag_rename_text;
    let look = Look::Pointer;
    let t = tok::theme(true);
    let input = text_input(typed, dialog_field_text(look))
        .key(keys::TAG_RENAME_FIELD)
        .single_line()
        .label("Tag name")
        .color(t.text)
        .w_full()
        .on_edit(|s: &mut State| &mut s.lib.desk.tag_rename_text)
        .on_submit(|s: &mut State, _| tagging::finish_renaming(s));
    let merges_into = rename.merges_into(typed, &s.lib.library);
    let note = match merges_into {
        Some(tag) => format!("“{}” exists already: the two tags become one.", tag.name),
        None => format!("Up to {MAX_TAG_NAME_CHARS} characters."),
    };
    let body = vec![
        dialog_field(look, input, true),
        text(note).font(type_::LABEL).color(t.text_secondary).wrap(),
    ];
    let cancel = |s: &mut State| s.lib.desk.tag_rename = None;
    let ok = if merges_into.is_some() {
        "Merge"
    } else {
        "Rename"
    };
    let buttons = vec![
        dialog_button(look, "tag-rename-cancel", "Cancel", DialogTone::Secondary).on_press(cancel),
        dialog_button(look, "tag-rename-ok", ok, DialogTone::Primary)
            .default_button()
            .on_press(tagging::finish_renaming),
    ];
    let card = dialog_card(
        look,
        "tag-rename-dialog",
        "Rename tag".into(),
        "Rename tag",
        body,
        buttons,
    )
    .modal(true, cancel);
    Some(modal_layers(
        look,
        "tag-rename",
        crate::Scrim::Dialog,
        card,
        avoid,
    ))
}
