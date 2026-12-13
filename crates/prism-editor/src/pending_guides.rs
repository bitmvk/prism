use crate::UiIcon;
use crate::document::Progress;
use crate::{ButtonFeel, IntoButton};
use std::rc::Rc;

use prism_core::edit::{Instance, InstanceId};
use rune::*;

use crate::settings::UnappliedGuides;
use crate::{Guide, State, icon, instance_guides, modal_layers, tok, type_, value_entry};

pub(crate) struct Pending {
    pub(crate) instance: InstanceId,
    pub(crate) guides: Vec<Guide>,
}

pub(crate) struct LeaveDialog {
    after_answer: Rc<dyn Fn(&mut State)>,
    remember: bool,
}

#[derive(Default)]
pub(crate) struct GuideEdits {
    pending: Option<Pending>,
    leave: Option<LeaveDialog>,
}

impl GuideEdits {
    pub(crate) fn pending(&self) -> Option<&Pending> {
        self.pending.as_ref()
    }

    pub(crate) fn take_pending(&mut self) -> Option<Pending> {
        self.pending.take()
    }
}

pub(crate) fn shown(s: &State, inst: &Instance) -> Vec<Guide> {
    match &s.session.guides.edits.pending {
        Some(p) if p.instance == inst.id() => p.guides.clone(),
        _ => instance_guides(s, inst),
    }
}

pub(crate) fn pending(s: &State, id: InstanceId) -> bool {
    s.session
        .guides
        .edits
        .pending
        .as_ref()
        .is_some_and(|p| p.instance == id)
}

pub(crate) fn stage(s: &mut State, id: InstanceId, guides: Vec<Guide>) {
    let applied = s.find_instance(id).map(|i| instance_guides(s, i));
    s.session.guides.edits.pending = (applied.as_ref() != Some(&guides)).then_some(Pending {
        instance: id,
        guides,
    });
}

pub(crate) fn apply(s: &mut State, id: InstanceId, guides: &[Guide]) {
    s.session.guides.edits.pending = None;
    if s.find_instance(id)
        .is_some_and(|i| instance_guides(s, i) != guides)
    {
        crate::write_guides(s, id, guides, Progress::Completed);
    }
}

pub(crate) fn apply_pending(s: &mut State) {
    if let Some(p) = s.session.guides.edits.pending.take() {
        apply(s, p.instance, &p.guides);
    }
}

pub(crate) fn discard(s: &mut State) -> bool {
    s.session.guides.edits.pending.take().is_some()
}

pub(crate) fn defer_until_settled(s: &mut State, then: impl Fn(&mut State) + 'static) -> bool {
    if s.session.guides.edits.leave.is_some() {
        return true;
    }
    if !s
        .session
        .guides
        .open_instance()
        .is_some_and(|id| pending(s, id))
    {
        return false;
    }
    match s.settings.unapplied_guides {
        UnappliedGuides::Apply => apply_pending(s),
        UnappliedGuides::Discard => {
            discard(s);
        }
        UnappliedGuides::Ask => {
            s.session.guides.edits.leave = Some(LeaveDialog {
                after_answer: Rc::new(then),
                remember: false,
            });
            return true;
        }
    }
    false
}

pub(crate) fn after_settled(s: &mut State, f: impl Fn(&mut State) + 'static) {
    let f = Rc::new(f);
    let later = f.clone();
    if !defer_until_settled(s, move |s| later(s)) {
        f(s);
    }
}

fn answer(s: &mut State, apply_them: bool) {
    let Some(d) = s.session.guides.edits.leave.take() else {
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
        apply_pending(s);
    } else {
        discard(s);
    }
    (d.after_answer)(s);
}

pub(crate) fn cancel_dialog(s: &mut State) -> bool {
    s.session.guides.edits.leave.take().is_some()
}

pub(crate) fn poll(s: &mut State) -> crate::needs::Needs {
    let Some(id) = s.session.guides.edits.pending.as_ref().map(|p| p.instance) else {
        return crate::needs::Needs::NOTHING;
    };
    crate::needs::Needs::rebuild_if(
        s.session.guides.edits.leave.is_none()
            && s.session.guides.open_instance() != Some(id)
            && settle(s),
    )
}

pub(crate) fn settle(s: &mut State) -> bool {
    s.session.guides.edits.leave = None;
    let Some(id) = s.session.guides.edits.pending.as_ref().map(|p| p.instance) else {
        return false;
    };
    if s.find_instance(id).is_none() || s.settings.unapplied_guides == UnappliedGuides::Discard {
        discard(s);
    } else {
        apply_pending(s);
    }
    true
}

pub(crate) fn footer_height(s: &State, id: InstanceId) -> f32 {
    if s.session.guides.open_instance() == Some(id) && pending(s, id) {
        DONE_H + crate::PANEL_PAD_B
    } else {
        0.0
    }
}

const DONE_H: f32 = 48.0;

pub(crate) fn done_button(s: &State, id: InstanceId) -> Option<El> {
    if !pending(s, id) {
        return None;
    }
    let t = tok::theme(true);
    Some(
        row()
            .w_full()
            .h(DONE_H)
            .center()
            .radius(12.0)
            .fill(tok::accent(0, true))
            .press(t.press)
            .press_scale(0.98)
            .into_button(
                crate::guided::keys::guides_done(id),
                "Apply, align the photo to the guides",
                ButtonFeel::Plain,
            )
            .el()
            .child(
                text("Apply")
                    .font(type_::TITLE)
                    .color(Color::WHITE)
                    .a11y_hidden(),
            )
            .on_press(apply_pending),
    )
}

pub(crate) fn dialog(s: &State) -> Option<[El; 2]> {
    let d = s.session.guides.edits.leave.as_ref()?;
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
        .children(d.remember.then(|| icon(s, UiIcon::Check, 16.0)))
        .a11y_hidden();
    let remember = row()
        .key(crate::pending_guides::keys::GUIDES_LEAVE_REMEMBER)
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
            if let Some(d) = &mut s.session.guides.edits.leave {
                d.remember = !d.remember;
            }
        });
    let card = col()
        .key(crate::pending_guides::keys::GUIDES_LEAVE_DIALOG)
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
                    value_entry::dialog_button(
                        crate::Look::of(s),
                        "guides-leave-cancel",
                        "Cancel",
                        false,
                    )
                    .on_press(|s: &mut State| {
                        cancel_dialog(s);
                    }),
                )
                .child(
                    value_entry::dialog_button(
                        crate::Look::of(s),
                        "guides-leave-discard",
                        "Discard",
                        false,
                    )
                    .on_press(|s: &mut State| answer(s, false)),
                )
                .child(
                    value_entry::dialog_button(
                        crate::Look::of(s),
                        "guides-leave-apply",
                        "Apply",
                        true,
                    )
                    .default_button()
                    .on_press(|s: &mut State| answer(s, true)),
                ),
        );
    Some(modal_layers(
        crate::Look::of(s),
        "guides-leave",
        crate::Scrim::Dialog,
        card,
        [0.0; 2],
    ))
}

pub(crate) mod keys {
    pub(crate) const GUIDES_LEAVE_DIALOG: &str = "guides-leave-dialog";
    pub(crate) const GUIDES_LEAVE_REMEMBER: &str = "guides-leave-remember";
}
