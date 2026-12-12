use crate::stage::ZoomAnim;
use prism_core::edit::InstanceId;
use crate::session::document::ContentVersion;
use prism_core::params::{ParamValue, Params};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewTransform {
    pub(crate) zoom: f32,
    pub(crate) pan: [f32; 2],
}

impl ViewTransform {
    pub(crate) const FIT: Self = Self { zoom: 1.0, pan: [0.0, 0.0] };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum How {
    GestureStep,
    AnimationFrame,
    SettledWithoutRendering,
    ComesToRestAndRenders,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GestureStepped {
    StartedMoving,
    AsBefore,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PanDrag {
    pub(crate) start_pan: Option<[f32; 2]>,
    pub(crate) moved: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CropFraming {
    pub(crate) framed: Option<(InstanceId, [f32; 4], [f32; 2])>,
    pub(crate) settle: Option<f64>,
    pub(crate) draft: Option<(InstanceId, ParamValue)>,
    pub(crate) draft_orphaned_secs: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CroppingInputs {
    pub(crate) content: ContentVersion,
    pub(crate) instance: InstanceId,
    pub(crate) engine_epoch: Option<crate::state::EngineEpoch>,
}

pub(crate) type CroppingOutcome = Option<Option<Params>>;

#[derive(Clone, Debug, Default)]
pub(crate) struct CroppingOfTheOpenTool {
    worked_out: RefCell<Option<(CroppingInputs, CroppingOutcome)>>,
    #[cfg(test)]
    hook_runs: std::cell::Cell<u32>,
}

impl CroppingOfTheOpenTool {
    pub(crate) fn for_inputs(&self, inputs: CroppingInputs, work_out: impl FnOnce() -> CroppingOutcome) -> CroppingOutcome {
        if let Some((seen, outcome)) = &*self.worked_out.borrow()
            && *seen == inputs
        {
            return outcome.clone();
        }
        #[cfg(test)]
        self.hook_runs.set(self.hook_runs.get() + 1);
        let outcome = work_out();
        self.worked_out.replace(Some((inputs, outcome.clone())));
        outcome
    }

    #[cfg(test)]
    pub(crate) fn hook_runs(&self) -> u32 {
        self.hook_runs.get()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct View {
    transform: ViewTransform,
    laid_out: ViewTransform,
    gesture: bool,
    gesture_moved: bool,
    anim: Option<ZoomAnim>,
    pub(crate) pan_drag: PanDrag,
    pub(crate) crop: CropFraming,
    pub(crate) cropping: CroppingOfTheOpenTool,
}

impl Default for View {
    fn default() -> Self {
        Self {
            transform: ViewTransform::FIT,
            laid_out: ViewTransform::FIT,
            gesture: false,
            gesture_moved: false,
            anim: None,
            pan_drag: PanDrag::default(),
            crop: CropFraming::default(),
            cropping: CroppingOfTheOpenTool::default(),
        }
    }
}

impl View {
    pub(crate) fn transform(&self) -> ViewTransform {
        self.transform
    }

    pub(crate) fn laid_out(&self) -> ViewTransform {
        self.laid_out
    }

    pub(crate) fn is_live(&self) -> bool {
        self.gesture || self.anim.is_some()
    }

    pub(crate) fn gesture_running(&self) -> bool {
        self.gesture
    }

    pub(crate) fn animation(&self) -> Option<ZoomAnim> {
        self.anim
    }

    pub(crate) fn set(&mut self, transform: ViewTransform, how: How) -> GestureStepped {
        let mut stepped = GestureStepped::AsBefore;
        match how {
            How::GestureStep => {
                if transform != self.transform && !self.gesture_moved {
                    self.gesture_moved = true;
                    stepped = GestureStepped::StartedMoving;
                }
                self.gesture = true;
                self.anim = None;
            }
            How::AnimationFrame => assert!(self.anim.is_some(), "an animation frame with no animation running"),
            How::SettledWithoutRendering | How::ComesToRestAndRenders => {
                self.gesture = false;
                self.gesture_moved = false;
                self.anim = None;
            }
        }
        self.transform = transform;
        self.lay_out_once_settled();
        stepped
    }

    pub(crate) fn begin_gesture(&mut self) {
        self.gesture = true;
    }

    pub(crate) fn end_gesture(&mut self) {
        self.gesture = false;
        self.gesture_moved = false;
        self.lay_out_once_settled();
    }

    pub(crate) fn animate(&mut self, anim: ZoomAnim) {
        self.anim = Some(anim);
    }

    pub(crate) fn end_animation(&mut self) {
        self.anim = None;
        self.lay_out_once_settled();
    }

    fn lay_out_once_settled(&mut self) {
        if !self.is_live() {
            self.laid_out = self.transform;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZOOMED: ViewTransform = ViewTransform { zoom: 3.0, pan: [10.0, -4.0] };

    #[test]
    fn a_settled_transform_is_laid_out_at_once() {
        let mut v = View::default();
        v.set(ZOOMED, How::SettledWithoutRendering);
        assert_eq!((v.transform(), v.laid_out()), (ZOOMED, ZOOMED));
        assert!(!v.is_live());
    }

    #[test]
    fn a_gesture_keeps_the_layout_it_started_from_until_it_ends() {
        let mut v = View::default();
        v.set(ZOOMED, How::GestureStep);
        assert!(v.is_live() && v.gesture_running());
        assert_eq!(v.laid_out(), ViewTransform::FIT, "the gesture moves the live transform only");
        v.end_gesture();
        assert_eq!(v.laid_out(), ZOOMED, "ending it lays the photo out where it stopped");
    }

    #[test]
    fn an_animation_is_live_until_it_ends_or_a_settled_transform_replaces_it() {
        let anim = ZoomAnim {
            start_clock: 0.0,
            duration: 1.0,
            from_zoom: 1.0,
            to_zoom: 3.0,
            from_pan: [0.0; 2],
            to_pan: [0.0; 2],
            to_fit: false,
            free: false,
            anchor: None,
        };
        let mut v = View::default();
        v.animate(anim);
        v.set(ZOOMED, How::AnimationFrame);
        assert_eq!(v.laid_out(), ViewTransform::FIT);
        v.set(ZOOMED, How::SettledWithoutRendering);
        assert!(v.animation().is_none() && !v.is_live());
        assert_eq!(v.laid_out(), ZOOMED);
    }

    #[test]
    #[should_panic(expected = "no animation running")]
    fn an_animation_frame_needs_an_animation() {
        View::default().set(ZOOMED, How::AnimationFrame);
    }
}
