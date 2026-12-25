use super::*;
use crate::library::TagsBefore;

const STEPS_KEPT: usize = 100;

pub(crate) enum UndoStep {
    Tags(TagsBefore),
    Removal(Vec<PhotoId>),
}

#[derive(Default)]
pub(crate) struct UndoSteps(VecDeque<UndoStep>);

impl UndoSteps {
    pub(crate) fn push(&mut self, step: UndoStep) {
        if self.0.len() == STEPS_KEPT {
            self.0.pop_front();
        }
        self.0.push_back(step);
    }

    pub(super) fn last_changed_tags(&self) -> bool {
        matches!(self.0.back(), Some(UndoStep::Tags(_)))
    }
}

pub(super) fn undo(s: &mut State) {
    let said = match s.lib.desk.undo_steps.0.pop_back() {
        None => "Nothing to undo in the library".to_string(),
        Some(UndoStep::Tags(before)) => {
            s.lib.library.put_the_tags_back(before);
            s.lib.desk.tag_filter.forget_deleted_tags(&s.lib.library);
            fade_out_the_tiles_that_left(s);
            "Undid the last tag change".to_string()
        }
        Some(UndoStep::Removal(ids)) => {
            let back = s.lib.restore(|lib| lib.restore(&ids));
            s.lib.selection.set_all(back.iter().copied());
            s.lib.desk.focus = back.first().copied();
            let n = back.len();
            format!("Put {n} photo{} back in the library", plural(n))
        }
    };
    s.toast_what_happened(said, ToastKind::Info);
}
