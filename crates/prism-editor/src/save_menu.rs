use crate::masks::menu_item;
use crate::value_entry::popup_card;
use crate::{
    Look, Scrim, State, UiIcon, dropdown, modal_layers, presets, presets_ui, snapshots,
    snapshots_ui,
};
use rune::{El, Tx, col};

pub(crate) const TITLE: &str = "Save this edit";

pub(crate) fn is_offered(s: &State) -> bool {
    s.session.doc.rec().is_some() && !s.masks.open()
}

pub(crate) fn open(s: &mut State) {
    s.save_menu = true;
}

pub(crate) fn close(s: &mut State) -> bool {
    std::mem::take(&mut s.save_menu)
}

pub(crate) fn view(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    if !s.save_menu || !is_offered(s) {
        return None;
    }
    let close_it = |s: &mut State| {
        close(s);
    };
    let item = |key: &str, icon: UiIcon, label: &str, save: fn(&mut State)| {
        menu_item(s, key, icon, label).on_press(move |s: &mut State, _: &mut Tx| {
            close(s);
            save(s);
        })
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
        ));
    if dropdown::opens_anchored(s) {
        let below = dropdown::Anchor::below_end(keys::BUTTON);
        let card = dropdown::card(keys::MENU, TITLE.into(), below, close_it, items);
        return Some(dropdown::layer(card));
    }
    let card = popup_card(s, keys::MENU, TITLE.into(), TITLE.into(), close_it, items);
    Some(modal_layers(
        Look::of(s),
        keys::MENU,
        Scrim::Sheet,
        card.max_w(crate::masks::MENU_W),
        avoid,
    ))
}

pub(crate) mod keys {
    pub(crate) const BUTTON: &str = "save-menu-button";
    pub(crate) const MENU: &str = "save-menu";
}
