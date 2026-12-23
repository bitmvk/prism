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
    TouchOnly,
    PointerOnly,
}

impl Shells {
    fn include(self, look: Look) -> bool {
        match self {
            Shells::Both => true,
            Shells::TouchOnly => look == Look::Touch,
            Shells::PointerOnly => look == Look::Pointer,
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
        shells: Shells::TouchOnly,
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
        view: |s, _| els(option_dropdown::view(s)),
        close: |s, _| option_dropdown::close(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, _| els(save_menu::view(s)),
        close: |s, _| save_menu::close(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, avoid| els(snapshots_ui::menu(s, avoid)),
        close: |s, _| snapshots::close_menu(s),
        shells: Shells::Both,
    },
    Layer {
        view: settings_ui::dialog_over_the_editor,
        close: |s, _| settings_ui::close_the_dialog_over_the_editor(s),
        shells: Shells::Both,
    },
    Layer {
        view: |s, _| desktop::popup_menu(s),
        close: desktop::dismiss_popup_menu,
        shells: Shells::PointerOnly,
    },
];

struct EscapeUnderTheLayers {
    end: fn(&mut State) -> bool,
    shells: Shells,
}

const EDITOR_ESCAPES_UNDER_THE_LAYERS_IN_ORDER: &[EscapeUnderTheLayers] = &[
    EscapeUnderTheLayers {
        end: export_ui::close,
        shells: Shells::PointerOnly,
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
        end: color_drag::turn_off,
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
        shells: Shells::PointerOnly,
    },
    EscapeUnderTheLayers {
        end: State::step_back_from_the_panels,
        shells: Shells::Both,
    },
];

fn layers_shown_in(look: Look) -> impl DoubleEndedIterator<Item = &'static Layer> {
    EDITOR_LAYERS_BOTTOM_TO_TOP
        .iter()
        .filter(move |l| l.shells.include(look))
}

pub(crate) fn editor_layers(s: &State, avoid: Avoid) -> impl Iterator<Item = El> + '_ {
    layers_shown_in(Look::of(s)).flat_map(move |l| (l.view)(s, avoid))
}

pub(crate) fn escape_in_the_editor(s: &mut State, tx: &mut Tx) -> bool {
    let look = Look::of(s);
    layers_shown_in(look).rev().any(|l| (l.close)(s, tx))
        || EDITOR_ESCAPES_UNDER_THE_LAYERS_IN_ORDER
            .iter()
            .filter(|e| e.shells.include(look))
            .any(|e| (e.end)(s))
}
