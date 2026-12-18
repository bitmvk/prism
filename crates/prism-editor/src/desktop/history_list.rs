use super::*;
use crate::{ButtonFeel, IntoButton};

pub(super) fn list(s: &State) -> El {
    let t = tok::theme(true);
    let labels = history::labels(s);
    let (done, undone) = (&labels.done, &labels.undone);
    let jumps = !history::gesture_live(s)
        && !s.session.doc.history().in_gesture()
        && s.session.guides.edits.pending().is_none();
    let current = done.len();
    let item = |key: String, label: &str, at: usize, step: Option<(Dir, usize)>| {
        let is_current = at == current;
        let mut r = row()
            .w_full()
            .h(Sizes::of(s).row_h)
            .px(8.0)
            .center_y()
            .radius(5.0)
            .fill(if is_current {
                selected_fill()
            } else {
                Color::TRANSPARENT
            })
            .into_button(key, label.to_string(), ButtonFeel::Plain)
            .el()
            .child(
                text(label)
                    .font(ROW_FONT)
                    .color(if at > current {
                        t.text_secondary.alpha(0.6)
                    } else {
                        t.text
                    })
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .a11y_hidden(),
            );
        if let Some((dir, steps)) = step.filter(|&(_, n)| jumps && n > 0) {
            r = r
                .hover(hover_fill())
                .on_press(move |s: &mut State, tx: &mut Tx| history::jump(s, dir, steps, tx));
        }
        r
    };
    let undo_to = |at: usize| Some((Dir::Undo, current - at));
    let mut c = col()
        .key(crate::desktop::keys::DESK_HISTORY_LIST)
        .w_full()
        .gap(1.0)
        .child(item(
            crate::desktop::keys::desk_history(0),
            "Opened",
            0,
            undo_to(0),
        ));
    for (i, label) in done.iter().enumerate() {
        let at = i + 1;
        c = c.child(item(
            crate::desktop::keys::desk_history(at),
            label,
            at,
            undo_to(at),
        ));
    }
    for (j, label) in undone.iter().enumerate() {
        let at = current + j + 1;
        c = c.child(item(
            crate::desktop::keys::desk_history(at),
            label,
            at,
            Some((Dir::Redo, j + 1)),
        ));
    }
    c
}
