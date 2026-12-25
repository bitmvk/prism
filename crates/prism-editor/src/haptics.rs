use crate::chrome::EditorPanel;
use crate::history::StepsVersion;
use crate::library_ui::SelectionVersion;
use crate::masks;
use crate::session::SessionId;
use crate::settings::Settings;
use crate::stack_move::Cross;
use crate::tool_panel::ToolPicks;
use crate::tool_row::Over;
use crate::{State, eyedropper};
use prism_core::edit::InstanceId;
use prism_core::params::{ParamKind, ParamValue};
use rune::{Haptic, HapticOutcome, ImpactStrength, Tx};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Feel {
    Landmark,
    NextSlot,
    Choice,
    PickedUp,
    Done,
    Failed,
}

impl Feel {
    fn haptic(self) -> Haptic {
        match self {
            Feel::Landmark | Feel::NextSlot => Haptic::Selection,
            Feel::Choice => Haptic::Impact(ImpactStrength::Light),
            Feel::PickedUp => Haptic::Impact(ImpactStrength::Heavy),
            Feel::Done => Haptic::Notify(HapticOutcome::Success),
            Feel::Failed => Haptic::Notify(HapticOutcome::Error),
        }
    }
}

#[derive(Default)]
pub(crate) struct Haptics {
    owed: Option<Feel>,
    seen: Option<Seen>,
}

impl State {
    pub(crate) fn feel(&mut self, feel: Feel) {
        self.haptics.owed = self.haptics.owed.max(Some(feel));
    }
}

#[derive(Clone, PartialEq)]
struct Choices {
    tool: Option<InstanceId>,
    panel: EditorPanel,
    picks: Rc<ToolPicks>,
    masks: masks::Choices,
    eyedropper_is_armed: bool,
    shows_the_original: bool,
}

#[derive(Clone, PartialEq)]
struct Carried {
    stack_row: Option<(usize, Option<Cross>)>,
    pinned_tool: Option<Over>,
}

impl Carried {
    fn anything(&self) -> bool {
        self.stack_row.is_some() || self.pinned_tool.is_some()
    }
}

#[derive(Clone, PartialEq)]
struct Seen {
    session: SessionId,
    settings: Rc<Settings>,
    selected_photos: SelectionVersion,
    choices: Choices,
    steps: StepsVersion,
    in_gesture: bool,
    holds_a_handle: bool,
    carried: Carried,
}

fn shared_while_unchanged<T: Clone + PartialEq>(before: Option<&Rc<T>>, now: &T) -> Rc<T> {
    match before {
        Some(before) if **before == *now => before.clone(),
        _ => Rc::new(now.clone()),
    }
}

impl Seen {
    fn now(s: &State) -> Self {
        let before = s.haptics.seen.as_ref();
        let history = s.session.doc.history();
        Self {
            session: s.session.id(),
            settings: shared_while_unchanged(before.map(|b| &b.settings), &s.settings),
            selected_photos: s.lib.selection.version(),
            choices: Choices {
                tool: s.open_tool_id(),
                panel: s.panel(),
                picks: shared_while_unchanged(before.map(|b| &b.choices.picks), &s.session.picks),
                masks: masks::Choices::of(s),
                eyedropper_is_armed: eyedropper::any_armed(s),
                shows_the_original: s.session.original.holding(),
            },
            steps: history.steps_version(),
            in_gesture: history.in_gesture(),
            holds_a_handle: s.wheel_drag.is_some()
                || s.curve_drag.is_some()
                || s.canvas_drag.is_some(),
            carried: Carried {
                stack_row: (s.session.drags.stack.as_ref()).map(|d| (d.to_display, d.cross)),
                pinned_tool: s.pins.carried_over(),
            },
        }
    }

    fn feel_since(&self, before: &Self) -> Option<Feel> {
        if self.carried != before.carried {
            return Some(match (before.carried.anything(), self.carried.anything()) {
                (false, _) => Feel::PickedUp,
                (true, true) => Feel::NextSlot,
                (true, false) => Feel::Choice,
            });
        }
        let edited_at_once = self.steps != before.steps && !self.in_gesture && !before.in_gesture;
        let same_photo = self.session == before.session;
        let chose = self.settings != before.settings
            || self.selected_photos != before.selected_photos
            || (same_photo && (self.choices != before.choices || edited_at_once))
            || (self.holds_a_handle && !before.holds_a_handle);
        chose.then_some(Feel::Choice)
    }
}

pub(crate) fn poll(s: &mut State, tx: &mut Tx) {
    let now = Seen::now(s);
    let changed = (s.haptics.seen.as_ref()).and_then(|before| now.feel_since(before));
    s.haptics.seen = Some(now);
    if let Some(feel) = s.haptics.owed.take().max(changed) {
        tx.haptic(feel.haptic());
    }
}

fn moved_past_one(before: f32, after: f32, landmarks: &[f32]) -> bool {
    let passes = |at: f32| before != at && (after == at || (before < at) != (after < at));
    landmarks.iter().any(|at| passes(*at))
}

pub(crate) fn drag_passes_a_landmark(
    kind: &ParamKind,
    before: &ParamValue,
    after: &ParamValue,
) -> bool {
    use ParamKind as K;
    use ParamValue as V;
    match (kind, before, after) {
        (
            K::Float {
                default, min, max, ..
            },
            V::Float(before),
            V::Float(after),
        ) => moved_past_one(*before, *after, &[*default, *min, *max]),
        (K::Int { default, min, max }, V::Int(before), V::Int(after)) => {
            let landmarks = [*default, *min, *max].map(|at| at as f32);
            moved_past_one(*before as f32, *after as f32, &landmarks)
        }
        (K::Range { max, .. }, V::Range(before), V::Range(after)) => {
            moved_past_one(before.lo, after.lo, &[0.0])
                || moved_past_one(before.hi, after.hi, &[*max])
        }
        (K::Wheel { .. }, V::Wheel(before), V::Wheel(after)) => {
            moved_past_one(before.sat, after.sat, &[0.0, 1.0])
                || moved_past_one(before.lum, after.lum, &[-1.0, 0.0, 1.0])
        }
        _ => false,
    }
}

pub(crate) fn share_passes_a_landmark(before: f32, after: f32) -> bool {
    moved_past_one(before, after, &[0.0, 1.0])
}

#[cfg(test)]
mod tests;
