use crate::geometry::StagePt;
use crate::session::document::{ContentVersion, DrawnVersion};
use crate::stage::ZoomAnim;
use prism_core::edit::InstanceId;
use prism_core::params::Params;
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewTransform {
    pub(crate) zoom: f32,
    pub(crate) pan: StagePt,
}

impl ViewTransform {
    pub(crate) const FIT: Self = Self {
        zoom: 1.0,
        pan: StagePt::ORIGIN,
    };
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CropSettle {
    Held,
    At(f64),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CropFraming {
    pub(crate) framed: Option<InstanceId>,
    pub(crate) settle: Option<CropSettle>,
    pub(crate) draft: Option<CropDraft>,
}

#[derive(Clone, Debug)]
pub(crate) struct CropDraft {
    pub(crate) instance: InstanceId,
    pub(crate) shape: crate::crop_frame::CropShape,
    pub(crate) orphaned_at_secs: Option<f64>,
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
    pub(crate) fn for_inputs(
        &self,
        inputs: CroppingInputs,
        work_out: impl FnOnce() -> CroppingOutcome,
    ) -> CroppingOutcome {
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
            How::AnimationFrame => assert!(
                self.anim.is_some(),
                "an animation frame with no animation running"
            ),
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

    const ZOOMED: ViewTransform = ViewTransform {
        zoom: 3.0,
        pan: StagePt::new(10.0, -4.0),
    };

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
        assert_eq!(
            v.laid_out(),
            ViewTransform::FIT,
            "the gesture moves the live transform only"
        );
        v.end_gesture();
        assert_eq!(
            v.laid_out(),
            ZOOMED,
            "ending it lays the photo out where it stopped"
        );
    }

    #[test]
    fn an_animation_is_live_until_it_ends_or_a_settled_transform_replaces_it() {
        let anim = ZoomAnim {
            start_clock: 0.0,
            duration: 1.0,
            from_zoom: 1.0,
            to_zoom: 3.0,
            from_pan: StagePt::ORIGIN,
            to_pan: StagePt::ORIGIN,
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

#[derive(Clone, Default)]
pub(crate) struct FitBase {
    rec: Option<std::sync::Arc<prism_core::EditRecord>>,
    crop_view: Option<crate::stage::CropView>,
    asked_crop_view: Option<crate::stage::CropView>,
    healed_for: Option<(DrawnVersion, Option<crate::stage::CropView>)>,
    drawn: DrawnVersion,
    already_asked: (u64, DrawnVersion),
}

impl FitBase {
    pub(crate) fn crop_view(&self) -> Option<crate::stage::CropView> {
        self.crop_view
    }

    pub(crate) fn rec(&self) -> Option<&std::sync::Arc<prism_core::EditRecord>> {
        self.rec.as_ref()
    }

    pub(crate) fn asked_crop_view(&self) -> Option<crate::stage::CropView> {
        self.asked_crop_view
    }

    pub(crate) fn drawn(&self) -> DrawnVersion {
        self.drawn
    }

    pub(crate) fn ask_for(&mut self, crop_view: Option<crate::stage::CropView>) {
        self.asked_crop_view = crop_view;
    }

    pub(crate) fn landed(
        &mut self,
        crop_view: Option<crate::stage::CropView>,
        rec: Option<std::sync::Arc<prism_core::EditRecord>>,
    ) {
        self.crop_view = crop_view;
        self.rec = rec;
    }

    pub(crate) fn cropped_by_the_stage(&mut self) {
        self.landed(None, None);
    }

    pub(crate) fn drew_at_least(&mut self, version: DrawnVersion) {
        self.drawn = self.drawn.max(version);
    }

    pub(crate) fn a_final_landed(&mut self, generation: u64, version: DrawnVersion) {
        self.drew_at_least(version);
        if self.already_asked.0 == generation {
            self.drew_at_least(self.already_asked.1);
        }
    }

    pub(crate) fn shows_the_final_of(&mut self, version: DrawnVersion) {
        self.drawn = version;
    }

    pub(crate) fn already_asked_for(&mut self, generation: u64, version: DrawnVersion) {
        self.already_asked = (generation, version);
    }

    pub(crate) fn heal_once_for(
        &mut self,
        version: DrawnVersion,
        crop_view: Option<crate::stage::CropView>,
    ) -> bool {
        let key = Some((version, crop_view));
        if self.healed_for == key {
            return false;
        }
        self.healed_for = key;
        true
    }

    #[cfg(test)]
    pub(crate) fn healed_for(&self) -> Option<(DrawnVersion, Option<crate::stage::CropView>)> {
        self.healed_for
    }

    #[cfg(test)]
    pub(crate) fn forget_what_it_drew_for_a_test(&mut self) {
        self.drawn = DrawnVersion::default();
    }

    #[cfg(test)]
    pub(crate) fn forget_the_crop_view_and_the_heal_for_a_test(&mut self) {
        self.crop_view = None;
        self.healed_for = None;
    }

    #[cfg(test)]
    pub(crate) fn set_for_a_test(
        &mut self,
        crop_view: Option<crate::stage::CropView>,
        rec: Option<std::sync::Arc<prism_core::EditRecord>>,
    ) {
        self.landed(crop_view, rec);
    }
}
