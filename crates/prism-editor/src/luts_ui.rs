use crate::luts::{self, OutputSpace, StoredLut};
use crate::settings_ui::{
    Choice, Choices, Press, Tone, action_row, choice_row, group, info_row, note, open_dialog,
    section, value_row,
};
use crate::shelf::{ShelfId, ShelfKind};
use crate::shelf_ui::{self, CategoryPicker, NO_CATEGORY, category_picker, typed_category};
use crate::strip::{self, Tile, Tiles};
use crate::value_entry::dialog_button;
use crate::variations::Variation;
use crate::{DialogTone, Look, State};
use prism_core::edit::InstanceId;
use prism_core::lut::LutSpace;
use prism_core::params::ParamPath;
use rune::{El, Tx};
use std::rc::Rc;

pub(crate) const SETTINGS_PAGE: &str = "luts";
const KIND: ShelfKind = ShelfKind::Luts;
const ABOUT_SPACES: &str = "Input is the color space the LUT expects, output the one it gives back. Changing them doesn't change photos that already use the LUT until you pick it again.";
const ABOUT_LUTS: &str = "LUTs you add here show up in the LUT tool.";

pub(crate) fn settings_summary(s: &State) -> String {
    shelf_ui::count_summary(s, KIND)
}

pub(crate) fn page_title(s: &State) -> Option<String> {
    shelf_ui::page_title(s, KIND)
}

pub(crate) fn settings_page(s: &State) -> Vec<El> {
    match shelf_ui::open_item(s, KIND) {
        Some(id) => lut_page(s, id),
        None => list_page(s),
    }
}

fn list_page(s: &State) -> Vec<El> {
    let importing = s.luts.importing();
    let add: Option<Press> = (!importing).then(|| Rc::new(luts::pick_files) as Press);
    let mut out = shelf_ui::sections(s, KIND, |id| {
        s.luts
            .shelf
            .get(id)
            .map_or_else(String::new, |lut| lut.content.spaces())
    });
    let added_nothing = out.is_empty();
    out.push(section(s, "Add"));
    out.push(group(
        s,
        vec![action_row(
            s,
            keys::ADD,
            if importing { "Reading…" } else { "Add LUTs" },
            Some(".cube files, one or several at once".into()),
            Tone::Plain,
            add,
        )],
    ));
    if added_nothing {
        out.push(note(s, ABOUT_LUTS));
    }
    out.extend(shelf_ui::built_in_section(s, KIND, |id| {
        let lut = s.shelf(KIND).listed().find(id);
        lut.and_then(|lut| lut.category).unwrap_or_default().into()
    }));
    out.push(note(s, luts::built_in::CREDIT));
    out
}

fn lut_page(s: &State, id: ShelfId) -> Vec<El> {
    let Some(lut) = s.luts.shelf.get(id) else {
        return Vec::new();
    };
    let lut = lut.content;
    let preview = s.session.doc.rec().map(|_| {
        let with_it = Variation::WithALutOnTop(lut.as_a_photo_holds_it());
        shelf_ui::preview(s, with_it, "The open photo with this LUT")
    });
    let size = info_row(s, keys::SIZE, "Size", format!("{} points", lut.points));
    if id.is_built_in() {
        let mut rows = shelf_ui::built_in_name_and_category(s, KIND, id);
        rows.push(info_row(s, keys::INPUT, "Color space", lut.input.label()));
        rows.push(size);
        let about = [
            section(s, "Built-in LUT"),
            group(s, rows),
            note(s, luts::built_in::CREDIT),
        ];
        return preview.into_iter().chain(about).collect();
    }
    let sections = vec![
        section(s, "Color spaces"),
        group(
            s,
            vec![
                choice_row(s, keys::INPUT, "Input", lut.input.label(), |s| {
                    input_choices(s, open_lut(s).map(|l| l.input), change_input, None)
                }),
                choice_row(s, keys::OUTPUT, "Output", lut.output.label(), |s| {
                    output_choices(s, open_lut(s).map(|l| l.output), change_output, None)
                }),
            ],
        ),
        note(s, ABOUT_SPACES),
        section(s, "LUT"),
        group(
            s,
            shelf_ui::name_and_category_rows(s, KIND, id)
                .into_iter()
                .chain([size])
                .collect(),
        ),
        section(s, "Remove"),
        group(s, vec![shelf_ui::delete_row(s, KIND)]),
    ];
    preview.into_iter().chain(sections).collect()
}

fn open_lut(s: &State) -> Option<&StoredLut> {
    let id = shelf_ui::open_item(s, KIND)?;
    Some(s.luts.shelf.get(id)?.content)
}

fn change_input(s: &mut State, input: LutSpace) {
    if let Some(id) = shelf_ui::open_item(s, KIND) {
        luts::change(s, id, |lut| lut.input = input);
    }
}

fn change_output(s: &mut State, output: OutputSpace) {
    if let Some(id) = shelf_ui::open_item(s, KIND) {
        luts::change(s, id, |lut| lut.output = output);
    }
}

fn group_of(space: LutSpace) -> &'static str {
    match space {
        LutSpace::Srgb
        | LutSpace::Rec709Gamma24
        | LutSpace::Rec709Gamma22
        | LutSpace::DisplayP3
        | LutSpace::Rec2020Gamma24 => "Display",
        LutSpace::LinearRec709 | LutSpace::AcesCct | LutSpace::DavinciIntermediate => "Scene",
        LutSpace::SonySLog3Cine
        | LutSpace::SonySLog3
        | LutSpace::PanasonicVLog
        | LutSpace::ArriLogC3
        | LutSpace::ArriLogC4
        | LutSpace::CanonLog3
        | LutSpace::FujifilmFLog
        | LutSpace::FujifilmFLog2
        | LutSpace::NikonNLog => "Camera log",
    }
}

fn space_options(
    key: &'static str,
    chosen: Option<LutSpace>,
    stays: bool,
    pick: impl Fn(&mut State, LutSpace) + Clone + 'static,
) -> Vec<Choice> {
    let mut last_group = None;
    LutSpace::ALL
        .into_iter()
        .map(|space| {
            let pick = pick.clone();
            let mut choice = Choice::new(
                keys::space(key, space),
                space.label(),
                chosen == Some(space),
                move |s: &mut State| pick(s, space),
            );
            choice.stays = stays;
            let group = group_of(space);
            choice.heading = (last_group.replace(group) != Some(group)).then_some(group);
            choice
        })
        .collect()
}

fn input_choices(
    _: &State,
    chosen: Option<LutSpace>,
    pick: fn(&mut State, LutSpace),
    back: Option<fn(&mut State)>,
) -> Choices {
    Choices {
        title: "Input",
        message: None,
        key: keys::INPUT,
        options: space_options(keys::INPUT, chosen, back.is_some(), pick),
        extra: Vec::new(),
        ok: None,
        back,
    }
}

fn output_choices(
    _: &State,
    chosen: Option<OutputSpace>,
    pick: fn(&mut State, OutputSpace),
    back: Option<fn(&mut State)>,
) -> Choices {
    let mut same = Choice::new(
        keys::SAME_AS_INPUT.to_string(),
        OutputSpace::SameAsInput.label(),
        chosen == Some(OutputSpace::SameAsInput),
        move |s: &mut State| pick(s, OutputSpace::SameAsInput),
    );
    same.stays = back.is_some();
    let chosen_space = match chosen {
        Some(OutputSpace::Space(space)) => Some(space),
        _ => None,
    };
    let spaces = space_options(
        keys::OUTPUT,
        chosen_space,
        back.is_some(),
        move |s, space| pick(s, OutputSpace::Space(space)),
    );
    Choices {
        title: "Output",
        message: None,
        key: keys::OUTPUT,
        options: std::iter::once(same).chain(spaces).collect(),
        extra: Vec::new(),
        ok: None,
        back,
    }
}

pub(crate) fn add_choices(s: &State) -> Choices {
    let Some(adding) = &s.luts.adding else {
        return Choices::empty("Add LUTs");
    };
    let count = adding.count();
    let opens = |dialog: fn(&State) -> Choices| -> Press {
        Rc::new(move |s: &mut State, _: &mut Tx| open_dialog(s, dialog))
    };
    let category = adding.category.as_deref().unwrap_or(NO_CATEGORY);
    let mut extra = vec![group(
        s,
        vec![
            value_row(
                s,
                keys::ADDING_CATEGORY,
                "Category",
                category,
                opens(adding_category),
            ),
            value_row(
                s,
                keys::ADDING_INPUT,
                "Input",
                adding.input.label(),
                opens(adding_input),
            ),
            value_row(
                s,
                keys::ADDING_OUTPUT,
                "Output",
                adding.output.label(),
                opens(adding_output),
            ),
        ],
    )];
    if count > 1 {
        extra.push(note(
            s,
            &format!("These apply to all {count} files. You can change each LUT later."),
        ));
    }
    extra.extend(
        adding
            .refused
            .iter()
            .map(|why| note(s, &format!("Left out {why}"))),
    );
    Choices {
        title: "Add LUTs",
        message: Some(match count {
            1 => "1 file".to_string(),
            n => format!("{n} files"),
        }),
        key: keys::ADD,
        options: Vec::new(),
        extra,
        ok: Some(
            dialog_button(Look::of(s), keys::ADD_OK, "Add", DialogTone::Primary)
                .default_button()
                .on_press(|s: &mut State| {
                    luts::add_to_the_shelf(s);
                    crate::settings_ui::close_dialog(s);
                }),
        ),
        back: None,
    }
}

fn back_to_adding(s: &mut State) {
    open_dialog(s, add_choices);
}

fn adding_input(s: &State) -> Choices {
    let chosen = s.luts.adding.as_ref().map(|a| a.input);
    let pick = |s: &mut State, input| {
        if let Some(adding) = &mut s.luts.adding {
            adding.input = input;
        }
        back_to_adding(s);
    };
    input_choices(s, chosen, pick, Some(back_to_adding))
}

fn adding_output(s: &State) -> Choices {
    let chosen = s.luts.adding.as_ref().map(|a| a.output);
    let pick = |s: &mut State, output| {
        if let Some(adding) = &mut s.luts.adding {
            adding.output = output;
        }
        back_to_adding(s);
    };
    output_choices(s, chosen, pick, Some(back_to_adding))
}

fn choose_adding_category(s: &mut State, category: Option<String>) {
    if let Some(adding) = &mut s.luts.adding {
        adding.category = category;
    }
    back_to_adding(s);
}

fn adding_category(s: &State) -> Choices {
    category_picker(
        s,
        CategoryPicker {
            kind: KIND,
            chosen: s.luts.adding.as_ref().and_then(|a| a.category.clone()),
            choose: choose_adding_category,
            back: Some(back_to_adding),
        },
        |s| {
            let typed = typed_category(s, KIND);
            choose_adding_category(s, typed);
        },
    )
}

pub(crate) fn lut_strip(s: &State, instance: InstanceId, path: &ParamPath) -> El {
    let chosen = luts::chosen(s, instance, path);
    let offered = s.offered_on_the_shelf(KIND);
    let on_the_shelf = (chosen.as_ref())
        .and_then(|lut| s.luts.on_the_shelf(lut))
        .filter(|id| offered.find(*id).is_some());
    let picture = |lut| Variation::Lut {
        instance,
        path: path.clone(),
        lut,
    };
    let none_path = path.clone();
    let none = Tile {
        key: strip::keys::none(KIND),
        name: "None".into(),
        picture: Some(picture(None)),
        selected: chosen.is_none(),
        pick: Rc::new(move |s| luts::pick_none(s, instance, none_path.clone())),
    };
    let not_on_the_shelf = (chosen.is_some() && on_the_shelf.is_none()).then(|| Tile {
        key: strip::keys::not_on_the_shelf(KIND),
        name: "This photo's".into(),
        picture: Some(picture(chosen.clone())),
        selected: true,
        pick: Rc::new(|_| {}),
    });
    let luts: Vec<_> = (s.luts.shelf.items())
        .map(|i| (i.id, i.content.as_a_photo_holds_it()))
        .collect();
    let at = path.clone();
    let of_an_item = move |id: ShelfId, name: &str| {
        let lut = luts.iter().find(|(i, _)| *i == id).map(|(_, l)| l.clone());
        let picked = at.clone();
        Tile {
            key: strip::keys::item(KIND, id),
            name: name.to_string(),
            picture: Some(Variation::Lut {
                instance,
                path: at.clone(),
                lut,
            }),
            selected: on_the_shelf == Some(id),
            pick: Rc::new(move |s| luts::pick(s, instance, picked.clone(), id)),
        }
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

pub(crate) mod keys {
    use prism_core::lut::LutSpace;

    pub(crate) const ADD: &str = "settings-luts-add";
    pub(crate) const ADD_OK: &str = "settings-luts-add-ok";
    pub(crate) const ADDING_CATEGORY: &str = "settings-luts-adding-category";
    pub(crate) const ADDING_INPUT: &str = "settings-luts-adding-input";
    pub(crate) const ADDING_OUTPUT: &str = "settings-luts-adding-output";
    pub(crate) const INPUT: &str = "settings-lut-input";
    pub(crate) const OUTPUT: &str = "settings-lut-output";
    pub(crate) const SAME_AS_INPUT: &str = "settings-lut-output-same";
    pub(crate) const SIZE: &str = "settings-lut-size";

    pub(crate) fn space(of: &str, space: LutSpace) -> String {
        format!("{of}-{space:?}")
    }
}
