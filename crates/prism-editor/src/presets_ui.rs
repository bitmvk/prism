use crate::params::Field;
use crate::presets::{self, FULL_AMOUNT};
use crate::settings::PresetTools;
use crate::settings_ui::{
    Choice, Choices, Press, choice_row, group, info_row, note, open_dialog, section, set, value_row,
};
use crate::shelf::{ShelfId, ShelfKind};
use crate::shelf_ui::{
    self, CategoryPicker, NO_CATEGORY, category_picker, name_field, ok_once_named, open_with_field,
    typed_category, typed_name,
};
use crate::strip::{self, Tile, Tiles};
use crate::tool_panel::{Ctl, ParamSlider, Rows, manage_button};
use crate::value_format::ValueFormat;
use crate::variations::Variation;
use crate::widgets;
use crate::{Kit, PANEL_HEADER_H, PanelParts, State, UiIcon, icon, panel_button, toggle_entry};
use prism_core::edit::{MaskStack, PresetId};
use rune::tok::{self, type_};
use rune::{El, Tx, col, el, row, text};
use std::rc::Rc;

pub(crate) const SETTINGS_PAGE: &str = "presets";
const KIND: ShelfKind = ShelfKind::Presets;
const TITLE: &str = "Presets";
pub(crate) const SAVE_AS_PRESET: &str = "Save as preset";
const HEADER_ICON: f32 = 24.0;
const NOTHING_PICKED: &str = "Pick a preset, or save one from the menu in the top bar.";
const ABOUT_SAVING: &str =
    "Save the edit of an open photo as a preset from the menu in the editor's top bar.";
const TOOLS_OPEN: &str = "When a preset is on, tools open";
const ABOUT_TOOLS_OPEN: &str =
    "A tool you already added yourself always opens first, whichever you choose.";

pub(crate) fn settings_summary(s: &State) -> String {
    shelf_ui::count_summary(s, KIND)
}

pub(crate) fn page_title(s: &State) -> Option<String> {
    shelf_ui::page_title(s, KIND)
}

pub(crate) fn settings_page(s: &State) -> Vec<El> {
    match shelf_ui::open_item(s, KIND) {
        Some(id) => preset_page(s, id),
        None => list_page(s),
    }
}

fn list_page(s: &State) -> Vec<El> {
    let mut out = vec![
        section(s, "Tools"),
        group(
            s,
            vec![choice_row(
                s,
                keys::TOOLS_OPEN,
                TOOLS_OPEN,
                s.settings.preset_tools.label(),
                tools_open_choices,
            )],
        ),
    ];
    out.extend(shelf_ui::sections(s, KIND, |id| {
        (s.presets.shelf.get(id)).map_or_else(String::new, |preset| preset.content.tools())
    }));
    out.push(note(s, ABOUT_SAVING));
    out.extend(shelf_ui::built_in_section(s, KIND, |id| {
        (s.presets.shelf.get(id)).map_or_else(String::new, |preset| preset.content.tools())
    }));
    out
}

fn tools_open_choices(s: &State) -> Choices {
    Choices {
        title: TOOLS_OPEN,
        message: Some(ABOUT_TOOLS_OPEN.into()),
        key: keys::TOOLS_OPEN,
        options: (PresetTools::ALL.into_iter())
            .map(|opens| {
                Choice::new(
                    keys::tools_open(opens),
                    opens.label(),
                    s.settings.preset_tools == opens,
                    move |s| set(s, |settings| settings.preset_tools = opens),
                )
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
        back: None,
    }
}

fn preset_page(s: &State, id: ShelfId) -> Vec<El> {
    let Some(preset) = s.presets.shelf.get(id) else {
        return Vec::new();
    };
    let preset = preset.content;
    let preview = s.session.doc.rec().map(|_| {
        let with_it = Variation::Preset(Some(preset.id.clone()));
        shelf_ui::preview(s, with_it, "The open photo with this preset")
    });
    let holds = info_row(s, keys::HOLDS, "Tools", preset.tools());
    if id.is_built_in() {
        let mut rows = shelf_ui::built_in_name_and_category(s, KIND, id);
        rows.push(holds);
        let about = [section(s, "Built-in preset"), group(s, rows)];
        return preview.into_iter().chain(about).collect();
    }
    let mut rows = shelf_ui::name_and_category_rows(s, KIND, id);
    rows.push(holds);
    let sections = vec![
        section(s, "Preset"),
        group(s, rows),
        section(s, "Remove"),
        group(s, vec![shelf_ui::delete_row(s, KIND)]),
    ];
    preview.into_iter().chain(sections).collect()
}

pub(crate) fn open_the_save_dialog(s: &mut State) {
    let name = s.presets.saving.as_ref().map(|saving| saving.name.clone());
    open_with_field(s, &name.unwrap_or_default(), save_choices);
}

fn save(s: &mut State) {
    let (Some(name), Some(saving)) = (typed_name(s), &mut s.presets.saving) else {
        return;
    };
    saving.name = name;
    presets::save(s);
    crate::settings_ui::close_dialog(s);
}

fn save_choices(s: &State) -> Choices {
    let Some(saving) = &s.presets.saving else {
        return Choices::empty(SAVE_AS_PRESET);
    };
    let pick_a_category: Press = Rc::new(|s: &mut State, _: &mut Tx| {
        let typed = s.lib.settings.field.text.clone();
        if let Some(saving) = &mut s.presets.saving {
            saving.name = typed;
        }
        open_dialog(s, saving_category);
    });
    let category = saving.category.as_deref().unwrap_or(NO_CATEGORY);
    let mut kept = format!(
        "Saves {}. Geometry stays with this photo.",
        saving.tools.join(", ")
    );
    if let Some(left_out) = saving.left_out.needing_their_photo() {
        kept = format!("{kept} {left_out} and won't be saved.");
    }
    Choices {
        title: SAVE_AS_PRESET,
        message: None,
        key: keys::SAVE,
        options: Vec::new(),
        extra: vec![
            name_field(s, "Name", save),
            group(
                s,
                vec![value_row(
                    s,
                    keys::SAVING_CATEGORY,
                    "Category",
                    category,
                    pick_a_category,
                )],
            ),
            note(s, &kept),
        ],
        ok: Some(ok_once_named(s, "Save", save)),
        back: None,
    }
}

fn choose_saving_category(s: &mut State, category: Option<String>) {
    if let Some(saving) = &mut s.presets.saving {
        saving.category = category;
    }
    open_the_save_dialog(s);
}

fn saving_category(s: &State) -> Choices {
    category_picker(
        s,
        CategoryPicker {
            kind: KIND,
            chosen: (s.presets.saving.as_ref()).and_then(|saving| saving.category.clone()),
            choose: choose_saving_category,
            back: Some(open_the_save_dialog),
        },
        |s| {
            let typed = typed_category(s, KIND);
            choose_saving_category(s, typed);
        },
    )
}

pub(crate) const UNNAMED: &str = "Preset";

pub(crate) fn preset_name(preset: &MaskStack) -> &str {
    let named = preset.name.as_deref().map(str::trim);
    named.filter(|n| !n.is_empty()).unwrap_or(UNNAMED)
}

fn preset_strip(s: &State) -> El {
    let on = presets::of_the_photo(s);
    let on_the_shelf = on
        .and_then(MaskStack::preset)
        .and_then(|id| s.presets.on_the_shelf(id))
        .filter(|id| s.offered_on_the_shelf(KIND).find(*id).is_some());
    let none = Tile {
        key: strip::keys::none(KIND),
        name: "None".into(),
        picture: Some(Variation::Preset(None)),
        selected: on.is_none(),
        pick: Rc::new(presets::pick_none),
    };
    let not_on_the_shelf = on.filter(|_| on_the_shelf.is_none()).map(|m| Tile {
        key: strip::keys::not_on_the_shelf(KIND),
        name: preset_name(m).to_string(),
        picture: Some(Variation::TheEditItself),
        selected: true,
        pick: Rc::new(|_| {}),
    });
    let presets: Vec<(ShelfId, PresetId)> = (s.presets.shelf.items())
        .map(|i| (i.id, i.content.id.clone()))
        .collect();
    let of_an_item = move |id: ShelfId, name: &str| Tile {
        key: strip::keys::item(KIND, id),
        name: name.to_string(),
        picture: (presets.iter().find(|(i, _)| *i == id))
            .map(|(_, preset)| Variation::Preset(Some(preset.clone()))),
        selected: on_the_shelf == Some(id),
        pick: Rc::new(move |s| presets::pick(s, id)),
    };
    strip::strip(
        s,
        Tiles {
            kind: KIND,
            none,
            not_on_the_shelf,
            of_an_item: Box::new(of_an_item),
        },
    )
}

pub(crate) fn rows(s: &State) -> Rows {
    Rows::fixed(strip::height(s, KIND)) + Rows::sliders(1)
}

pub(crate) fn body(s: &State, k: &Kit, width: f32, scale: f32) -> El {
    let amount = match presets::of_the_photo(s) {
        Some(m) => Ctl::new(k, m.id(), width, scale, s).slider(ParamSlider {
            path: &Field::Amount,
            label: "Amount",
            value: m.opacity,
            default: FULL_AMOUNT,
            range: (0.0, FULL_AMOUNT),
            step: 0.0,
            format: ValueFormat::WHOLE_PERCENT_OF_ONE,
            pick: None,
        }),
        None => row().w_full().h(widgets::SLIDER_ROW_H).center_y().child(
            text(NOTHING_PICKED)
                .key(keys::NOTHING_PICKED)
                .font(type_::LABEL)
                .color(tok::theme(true).text_secondary)
                .wrap(),
        ),
    };
    col()
        .key(keys::BODY)
        .w_full()
        .child(preset_strip(s))
        .child(amount)
}

pub(crate) fn eye(preset: &MaskStack) -> (UiIcon, &'static str) {
    match preset.enabled {
        true => (UiIcon::On, "Hide this preset"),
        false => (UiIcon::Off, "Show this preset"),
    }
}

pub(crate) fn panel(s: &State, k: &Kit, width: f32, scale: f32) -> PanelParts {
    let on = presets::of_the_photo(s);
    let header = row()
        .key(keys::HEADER)
        .w_full()
        .h(PANEL_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(icon(s, UiIcon::Preset, HEADER_ICON))
        .child(
            text(TITLE)
                .font(type_::TITLE)
                .color(tok::theme(true).text)
                .pl(6.0),
        )
        .child(el().grow(1.0))
        .child(manage_button(s, KIND))
        .children(on.map(|m| {
            let id = m.id();
            let (glyph, help) = eye(m);
            panel_button(s, keys::TOGGLE.into(), glyph, help)
                .on_press(move |s: &mut State| toggle_entry(s, id))
        }));
    PanelParts::new(header, body(s, k, width, scale))
}

pub(crate) mod keys {
    use crate::settings::PresetTools;

    pub(crate) const TOOLS_OPEN: &str = "settings-presets-tools-open";
    pub(crate) const HOLDS: &str = "settings-preset-holds";
    pub(crate) const SAVE: &str = "preset-save";
    pub(crate) const SAVE_AS_PRESET: &str = "save-as-preset";
    pub(crate) const SAVING_CATEGORY: &str = "preset-saving-category";
    pub(crate) const BODY: &str = "presets-body";
    pub(crate) const HEADER: &str = "presets-header";
    pub(crate) const NOTHING_PICKED: &str = "presets-nothing-picked";
    pub(crate) const TOGGLE: &str = "preset-toggle";

    pub(crate) fn tools_open(opens: PresetTools) -> String {
        format!("{TOOLS_OPEN}-{opens:?}")
    }
}
