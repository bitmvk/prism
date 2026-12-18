use super::*;

pub(crate) type Avoid = [f32; 2];

pub(crate) fn keyboard_inset(cx: &Cx<State>) -> f32 {
    let keyboard = cx.keyboard_inset();
    if keyboard.is_finite() {
        keyboard.max(0.0)
    } else {
        0.0
    }
}

pub(crate) fn avoiding_the_keyboard(cx: &Cx<State>) -> Avoid {
    let [top, _, bottom, _] = cx.safe_area();
    [top, bottom.max(keyboard_inset(cx))]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shells {
    Both,
    PhoneOnly,
    WithSidePanelsOnly,
}

impl Shells {
    fn include(self, s: &State) -> bool {
        match self {
            Shells::Both => true,
            Shells::PhoneOnly => s.phone(),
            Shells::WithSidePanelsOnly => !s.phone(),
        }
    }
}

pub(crate) struct Layer {
    view: fn(&State, Avoid) -> Vec<El>,
    close: fn(&mut State, &mut Tx) -> bool,
    shells: Shells,
}

fn els(layer: Option<[El; 2]>) -> Vec<El> {
    layer.map_or_else(Vec::new, Vec::from)
}

const EDITOR_LAYERS_BOTTOM_TO_TOP: &[Layer] = &[
    Layer {
        view: |s, _| els(masks::menu(s)),
        close: |s, _| masks::close_menu(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, _| els(masks::picker_dialog(s)),
        close: |s, _| masks::close_picker(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, avoid| els(ai_masks::popup(s, avoid)),
        close: |s, _| ai_masks::close_dialog(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, avoid| els(instance_menu(s, avoid)),
        close: |s, _| std::mem::take(&mut s.instance_menu),
        shells: Shells::Both,
    },
    Layer {
        view: |s, avoid| els(framing::menu(s, avoid)),
        close: |s, _| framing::close_menu(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, avoid| els(value_entry::layer(s, avoid)),
        close: |s, _| value_entry::cancel(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, avoid| els(rename::layer(s, avoid)),
        close: |s, _| rename::cancel(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, avoid| els(export_ui::panel(s, avoid)),
        close: |s, _| export_ui::close(s),
        shells: Shells::PhoneOnly,
    },
    Layer {
        view: |s, avoid| els(masks::first_layer_dialog(s, avoid)),
        close: |s, _| masks::cancel_first_layer_dialog(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, avoid| els(pending_guides::dialog(s, avoid)),
        close: |s, _| pending_guides::cancel_dialog(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, avoid| els(ai_masks::run_dialog(s, avoid)),
        close: |s, _| ai_masks::cancel_run(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, avoid| els(tool_sources_ui::missing_dialog(s, avoid)),
        close: |s, _| tool_sources_ui::close_missing(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, _| desktop::popup_menu(s),
        close: desktop::dismiss_popup_menu,
        shells: Shells::WithSidePanelsOnly,
    },
];

struct EscapeUnderTheLayers {
    end: fn(&mut State) -> bool,
    shells: Shells,
}

const EDITOR_ESCAPES_UNDER_THE_LAYERS_IN_ORDER: &[EscapeUnderTheLayers] = &[
    EscapeUnderTheLayers {
        end: export_ui::close,
        shells: Shells::WithSidePanelsOnly,
    },
    EscapeUnderTheLayers {
        end: |s| std::mem::take(&mut s.session.stage.chrome_hidden),
        shells: Shells::Both,
    },
    EscapeUnderTheLayers {
        end: eyedropper::disarm,
        shells: Shells::Both,
    },
    EscapeUnderTheLayers {
        end: |s| s.session.guides.disarm(),
        shells: Shells::Both,
    },
    EscapeUnderTheLayers {
        end: back_from_guided,
        shells: Shells::Both,
    },
    EscapeUnderTheLayers {
        end: desktop::end_the_original_its_shortcut_shows,
        shells: Shells::WithSidePanelsOnly,
    },
    EscapeUnderTheLayers {
        end: State::step_back_from_the_panels,
        shells: Shells::Both,
    },
];

fn layers_shown_in(s: &State) -> Vec<&'static Layer> {
    EDITOR_LAYERS_BOTTOM_TO_TOP
        .iter()
        .filter(|l| l.shells.include(s))
        .collect()
}

pub(crate) fn editor_layers(s: &State, avoid: Avoid) -> impl Iterator<Item = El> + '_ {
    layers_shown_in(s)
        .into_iter()
        .flat_map(move |l| (l.view)(s, avoid))
}

pub(crate) fn escape_in_the_editor(s: &mut State, tx: &mut Tx) -> bool {
    layers_shown_in(s)
        .into_iter()
        .rev()
        .any(|l| (l.close)(s, tx))
        || EDITOR_ESCAPES_UNDER_THE_LAYERS_IN_ORDER
            .iter()
            .any(|e| e.shells.include(s) && (e.end)(s))
}
