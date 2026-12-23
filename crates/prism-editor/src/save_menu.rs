use crate::Unavailable;
use crate::masks::menu_item;
use crate::{State, UiIcon, dropdown, presets, presets_ui, snapshots, snapshots_ui, stack};
use rune::{El, Tx, col};

pub(crate) const TITLE: &str = "Save or reset this edit";
pub(crate) const RESET_STACK: &str = "Reset stack";

pub(crate) fn is_offered(s: &State) -> bool {
    s.session.doc.rec().is_some() && !s.masks.open()
}

pub(crate) fn open(s: &mut State) {
    s.save_menu = true;
}

pub(crate) fn close(s: &mut State) -> bool {
    std::mem::take(&mut s.save_menu)
}

pub(crate) fn view(s: &State) -> Option<[El; 2]> {
    if !s.save_menu || !is_offered(s) {
        return None;
    }
    let close_it = |s: &mut State| {
        close(s);
    };
    let item = |key: &str, icon: UiIcon, label: &str, act: fn(&mut State)| {
        menu_item(s, key, icon, label).on_press(move |s: &mut State, _: &mut Tx| {
            close(s);
            act(s);
        })
    };
    let reset = item(keys::RESET_STACK, UiIcon::Reset, RESET_STACK, stack::reset);
    let reset = match stack::is_empty(s) {
        true => reset.unavailable(),
        false => reset,
    };
    let items = col()
        .w_full()
        .gap(2.0)
        .child(item(
            snapshots_ui::keys::SAVE,
            UiIcon::Snapshot,
            snapshots_ui::SAVE,
            snapshots::take,
        ))
        .child(item(
            presets_ui::keys::SAVE_AS_PRESET,
            UiIcon::SaveAsPreset,
            presets_ui::SAVE_AS_PRESET,
            presets::start_saving,
        ))
        .child(dropdown::separator())
        .child(reset);
    let below = dropdown::Anchor::below_end(keys::BUTTON);
    let card = dropdown::card(keys::MENU, TITLE.into(), below, close_it, items);
    Some(dropdown::layer(card))
}

pub(crate) mod keys {
    pub(crate) const BUTTON: &str = "save-menu-button";
    pub(crate) const MENU: &str = "save-menu";
    pub(crate) const RESET_STACK: &str = "reset-stack";
}
