use crate::session::document::DrawnVersion;
use crate::state::{EngineAtEpoch, EngineEpoch, State};
use crate::{Look, UiIcon, icon};
use prism_core::edit::InstanceId;
use prism_core::params::{ParamPath, ParamValue, WheelVal};
use prism_core::tool::{Caller, Hook};
use rune::{El, el, tok};
use std::cell::RefCell;
use std::collections::HashMap;

const TOUCH_AREA_PT: [f32; 2] = [48.0, 34.0];
const POINTER_AREA_PT: [f32; 2] = [22.0, 22.0];
const TOUCH_ROOM_IN_THE_ROW_PT: f32 = 20.0;
const ICON_PT: f32 = 15.0;
const UNLOCKED_OPACITY: f32 = 0.55;
const QUARTER_TURN: f32 = 90.0;
const SAME_HUE_WITHIN_DEGREES: f32 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WheelPart {
    Hue,
    Saturation,
}

impl WheelPart {
    fn noun(self) -> &'static str {
        match self {
            Self::Hue => "angle",
            Self::Saturation => "saturation",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Hold {
    #[default]
    Loose,
    LockedByHand,
    SetByTheTool,
}

impl Hold {
    pub(crate) fn holds(self) -> bool {
        self != Self::Loose
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WheelHold {
    pub(crate) hue: Hold,
    pub(crate) saturation: Hold,
}

impl WheelHold {
    pub(crate) fn of(s: &State, id: InstanceId, path: &ParamPath, value: WheelVal) -> Self {
        let by_hand = |part| match s.session.picks.wheel_is_locked(id, path, part) {
            true => Hold::LockedByHand,
            false => Hold::Loose,
        };
        Self {
            hue: match the_tool_holds_the_hue(s, id, path, value) {
                true => Hold::SetByTheTool,
                false => by_hand(WheelPart::Hue),
            },
            saturation: by_hand(WheelPart::Saturation),
        }
    }
}

type AskedAt = (DrawnVersion, EngineEpoch);

#[derive(Default)]
pub(crate) struct HuesTheToolHolds(RefCell<HashMap<(InstanceId, ParamPath), (AskedAt, bool)>>);

impl HuesTheToolHolds {
    fn holds(
        &self,
        wheel: (InstanceId, ParamPath),
        asked_at: AskedAt,
        ask: impl FnOnce() -> bool,
    ) -> bool {
        if let Some((kept_at, held)) = self.0.borrow().get(&wheel)
            && *kept_at == asked_at
        {
            return *held;
        }
        let held = ask();
        self.0.borrow_mut().insert(wheel, (asked_at, held));
        held
    }

    pub(crate) fn forget(&self, id: InstanceId) {
        self.0.borrow_mut().retain(|(wheel, _), _| *wheel != id);
    }
}

fn the_tool_holds_the_hue(s: &State, id: InstanceId, path: &ParamPath, value: WheelVal) -> bool {
    let Some(EngineAtEpoch { epoch, .. }) = s.engine.with_epoch() else {
        return false;
    };
    s.session.hues_the_tool_holds.holds(
        (id, path.clone()),
        (s.session.doc.drawn_version(), epoch),
        || the_tool_turns_the_hue_back(s, id, path, value),
    )
}

fn the_tool_turns_the_hue_back(
    s: &State,
    id: InstanceId,
    path: &ParamPath,
    value: WheelVal,
) -> bool {
    let tried = || {
        let inst = s.find_instance(id)?;
        let def = s.engine.get()?.registry().tool(inst.tool())?;
        if !def.callbacks.defines(Hook::OnChange) {
            return None;
        }
        let ctx = s.tool_ctx_cached(inst)?;
        let mut params = inst.params().clone();
        let turned = ParamValue::Wheel(WheelVal {
            hue: (value.hue + QUARTER_TURN).rem_euclid(360.0),
            ..value
        });
        def.apply_param(Caller::Gesture, &mut params, &ctx, path, turned)
            .ok()?;
        params.at_as::<WheelVal>(path)
    };
    tried().is_some_and(|after| (after.hue - value.hue).abs() < SAME_HUE_WITHIN_DEGREES)
}

pub(crate) fn lock_button(
    s: &State,
    id: InstanceId,
    path: &ParamPath,
    wheel: &str,
    part: WheelPart,
    hold: Hold,
) -> El {
    let t = tok::theme(true);
    let ([w, h], room) = match Look::of(s) {
        Look::Touch => (TOUCH_AREA_PT, [TOUCH_ROOM_IN_THE_ROW_PT; 2]),
        Look::Pointer => (POINTER_AREA_PT, POINTER_AREA_PT),
    };
    let face = icon(
        s,
        if hold.holds() {
            UiIcon::Lock
        } else {
            UiIcon::LockOpen
        },
        ICON_PT,
    )
    .opacity(if hold == Hold::LockedByHand {
        1.0
    } else {
        UNLOCKED_OPACITY
    });
    let button = el()
        .key(keys::lock(id, path, part))
        .size(w, h)
        .mx((room[0] - w) * 0.5)
        .my((room[1] - h) * 0.5)
        .radius(12.0)
        .center()
        .role("switch")
        .checked(hold.holds())
        .child(face);
    if hold == Hold::SetByTheTool {
        let why = format!("{wheel} {} is set by the harmony", part.noun());
        return button.label(why.clone()).help(why).disabled(true);
    }
    let what = format!("Lock {wheel} {} on the wheel", part.noun());
    let path = path.clone();
    button
        .label(what.clone())
        .help(what)
        .hover(t.hover)
        .press(t.press)
        .on_press(move |s: &mut State| s.session.picks.toggle_wheel_lock(id, &path, part))
}

pub(crate) mod keys {
    use super::*;

    pub(crate) fn lock(id: InstanceId, path: &ParamPath, part: WheelPart) -> String {
        format!("wheel-lock-{}-{path}-{}", id.number(), part.noun())
    }
}
