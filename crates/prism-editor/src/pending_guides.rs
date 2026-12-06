//! Guided Upright's unapplied guides. Adding a guide or moving one in the Guided panel
//! changes only a list kept here, in UI state: the record keeps the guides as they were at
//! the last Apply, so the photo keeps that alignment and nothing half-applied reaches it.
//! New guides are drawn and mapped through that applied transform (guides live in the input
//! frame). Apply writes the list as one edit (one undo step); deleting, hiding or showing a
//! guide writes at once, together with whatever was pending.
//!
//! Leaving the panel with unapplied guides (Back, a swipe or tap that closes it, the tool
//! row, Export, the Library) asks Apply, Discard or Cancel ([`dialog`]), unless the
//! "Unapplied guides when leaving" setting ([`UnappliedGuides`]) already answers. A teardown
//! with no one to ask (the app paused, the GPU lost) settles them by the setting, applying
//! at Ask ([`settle`]); any other way the panel closes does the same ([`poll`]).
//!
//! Unapplied guides are always the newest change: any other value change applies them
//! first, as their own undo step (`write_param`; in the panel that is Constrain crop, and
//! every way out settles them). So Undo drops them, and Redo waits while there are any, as
//! after any new change.

use std::rc::Rc;

use prism_core::edit::{Instance, InstanceId};
use rune::*;

use crate::settings::UnappliedGuides;
use crate::{Guide, Quality, State, icon, instance_guides, modal_layers, tok, type_, value_entry};

/// Guides of `instance` changed since the last Apply.
pub(crate) struct Pending {
    pub(crate) instance: InstanceId,
    pub(crate) guides: Vec<Guide>,
}

/// The leave dialog: what waits for the answer, and its "Remember my choice" switch.
pub(crate) struct LeaveDialog {
    then: Rc<dyn Fn(&mut State)>,
    remember: bool,
}

/// The guides the Guided panel shows for `inst`: the pending list, else the applied one.
pub(crate) fn shown(s: &State, inst: &Instance) -> Vec<Guide> {
    match &s.guides_pending {
        Some(p) if p.instance == inst.id => p.guides.clone(),
        _ => instance_guides(inst),
    }
}

/// Whether instance `id` has unapplied guides.
pub(crate) fn pending(s: &State, id: InstanceId) -> bool {
    s.guides_pending.as_ref().is_some_and(|p| p.instance == id)
}

/// Keeps `guides` as instance `id`'s unapplied list (none when it equals the applied one).
pub(crate) fn stage(s: &mut State, id: InstanceId, guides: Vec<Guide>) {
    let applied = s.find_instance(id).map(instance_guides);
    s.guides_pending = (applied.as_ref() != Some(&guides)).then_some(Pending {
        instance: id,
        guides,
    });
}

/// Writes `guides` as instance `id`'s list (solving and aligning), dropping what was pending.
pub(crate) fn apply(s: &mut State, id: InstanceId, guides: &[Guide]) {
    s.guides_pending = None;
    if s.find_instance(id).is_some_and(|i| instance_guides(i) != guides) {
        crate::write_guides(s, id, guides, Quality::Final);
    }
}

/// Apply: applies the pending guides.
pub(crate) fn done(s: &mut State) {
    if let Some(p) = s.guides_pending.take() {
        apply(s, p.instance, &p.guides);
    }
}

/// Drops the pending guides: the panel shows the guides as they were at the last Apply.
pub(crate) fn discard(s: &mut State) -> bool {
    s.guides_pending.take().is_some()
}

/// Settles pending guides before leaving the Guided panel. With the setting at Apply or
/// Discard it does that and returns false: the caller goes on. At Ask it opens the dialog,
/// which runs `then` once answered Apply or Discard, and returns true: the caller stops.
/// False when nothing is pending.
pub(crate) fn hold(s: &mut State, then: impl Fn(&mut State) + 'static) -> bool {
    if s.guides_leave.is_some() {
        return true;
    }
    if !s.guided_open.is_some_and(|id| pending(s, id)) {
        return false;
    }
    match s.settings.unapplied_guides {
        UnappliedGuides::Apply => done(s),
        UnappliedGuides::Discard => {
            discard(s);
        }
        UnappliedGuides::Ask => {
            s.guides_leave = Some(LeaveDialog {
                then: Rc::new(then),
                remember: false,
            });
            return true;
        }
    }
    false
}

/// Runs `f` once pending guides are settled ([`hold`]): now, or after the dialog.
pub(crate) fn then(s: &mut State, f: impl Fn(&mut State) + 'static) {
    let f = Rc::new(f);
    let later = f.clone();
    if !hold(s, move |s| later(s)) {
        f(s);
    }
}

/// Answers the leave dialog: applies or discards, keeps the answer as the setting when
/// "Remember my choice" is on, then does what waited.
fn answer(s: &mut State, apply_them: bool) {
    let Some(d) = s.guides_leave.take() else {
        return;
    };
    if d.remember {
        s.settings.unapplied_guides = if apply_them {
            UnappliedGuides::Apply
        } else {
            UnappliedGuides::Discard
        };
        crate::settings::save(s);
    }
    if apply_them {
        done(s);
    } else {
        discard(s);
    }
    (d.then)(s);
}

/// Answers the leave dialog with Cancel, when it is open: the guides stay pending.
pub(crate) fn cancel_dialog(s: &mut State) -> bool {
    s.guides_leave.take().is_some()
}

/// Pending guides whose panel closed some other way (a path that does not [`hold`]) are
/// settled ([`settle`]), so they never linger unseen.
pub(crate) fn poll(s: &mut State) {
    let Some(id) = s.guides_pending.as_ref().map(|p| p.instance) else {
        return;
    };
    if s.guides_leave.is_none() && s.guided_open != Some(id) {
        settle(s);
    }
}

/// Settles pending guides with no one to ask: discards them when the setting is Discard
/// (or their instance is gone), else applies them. An open leave dialog is dropped. Returns
/// whether anything was pending.
pub(crate) fn settle(s: &mut State) -> bool {
    s.guides_leave = None;
    let Some(id) = s.guides_pending.as_ref().map(|p| p.instance) else {
        return false;
    };
    if s.find_instance(id).is_none() || s.settings.unapplied_guides == UnappliedGuides::Discard {
        discard(s);
    } else {
        done(s);
    }
    true
}

/// The app went to the background (Android's pause or stop arrives as the window losing
/// focus): settle pending guides and keep the edits, since the process may not come back.
pub(crate) fn on_window_focus(s: &mut State, focused: bool, _: &mut Tx) {
    if !focused && settle(s) {
        crate::library_ui::save_now(s);
    }
}

/// The Apply footer's height (its button and bottom padding) while instance `id` shows it.
pub(crate) fn footer_height(s: &State, id: InstanceId) -> f32 {
    if s.guided_open == Some(id) && pending(s, id) {
        DONE_H + crate::PANEL_PAD_B
    } else {
        0.0
    }
}

const DONE_H: f32 = 48.0;

/// The Guided panel's full-width Apply button, while instance `id` has unapplied guides.
pub(crate) fn done_button(s: &State, id: InstanceId) -> Option<El> {
    if !pending(s, id) {
        return None;
    }
    let t = tok::theme(true);
    Some(
        row()
            .key(format!("guides-done-{}", id.0))
            .w_full()
            .h(DONE_H)
            .center()
            .radius(12.0)
            .fill(tok::accent(0, true))
            .press(t.press)
            .press_scale(0.98)
            .role("button")
            .label("Apply, align the photo to the guides")
            .child(
                text("Apply")
                    .font(type_::TITLE)
                    .color(Color::WHITE)
                    .a11y_hidden(),
            )
            .on_press(done),
    )
}

/// The leave dialog, while it waits: Apply, Discard or Cancel, and "Remember my choice".
pub(crate) fn dialog(s: &State) -> Option<[El; 2]> {
    let d = s.guides_leave.as_ref()?;
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let title = "Apply your guides?";
    let box_ = el()
        .size(22.0, 22.0)
        .radius(6.0)
        .center()
        .fill(if d.remember {
            accent
        } else {
            Color::TRANSPARENT
        })
        .border(2.0, if d.remember { accent } else { t.text_secondary })
        .children(d.remember.then(|| icon(s, "ui:check", 16.0)))
        .a11y_hidden();
    let remember = row()
        .key("guides-leave-remember")
        .h(48.0)
        .px(4.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("checkbox")
        .checked(d.remember)
        .label("Remember my choice")
        .child(box_)
        .child(
            text("Remember my choice")
                .font(type_::BODY)
                .color(t.text)
                .a11y_hidden(),
        )
        .on_press(|s: &mut State| {
            if let Some(d) = &mut s.guides_leave {
                d.remember = !d.remember;
            }
        });
    let card = col()
        .key("guides-leave-dialog")
        .role("dialog")
        .label(title)
        .w_full()
        .max_w(360.0)
        .padding(20.0)
        .gap(12.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, |s: &mut State| {
            cancel_dialog(s);
        })
        .child(text(title).font(type_::TITLE).color(t.text).role("heading"))
        .child(
            text("Some guide changes aren't applied to the photo yet.")
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap(),
        )
        .child(remember)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .flex_wrap()
                .child(
                    value_entry::dialog_button("guides-leave-cancel", "Cancel", false).on_press(
                        |s: &mut State| {
                            cancel_dialog(s);
                        },
                    ),
                )
                .child(
                    value_entry::dialog_button("guides-leave-discard", "Discard", false)
                        .on_press(|s: &mut State| answer(s, false)),
                )
                .child(
                    value_entry::dialog_button("guides-leave-apply", "Apply", true)
                        .default_button()
                        .on_press(|s: &mut State| answer(s, true)),
                ),
        );
    Some(modal_layers("guides-leave", 0.55, card, [0.0; 2]))
}
