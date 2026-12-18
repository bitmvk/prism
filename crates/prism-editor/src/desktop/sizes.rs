use crate::State;

#[derive(Debug)]
pub(crate) struct Sizes {
    pub(crate) bar_h: f32,
    pub(super) bar_button: f32,
    pub(super) bar_icon: f32,
    pub(super) resizer_w: f32,
    pub(super) section_h: f32,
    pub(super) row_h: f32,
    pub(super) row_icon: f32,
    pub(super) row_button: f32,
    pub(super) row_button_icon: f32,
    pub(super) row_button_opacity_at_rest: f32,
    pub(super) tab_h: f32,
    pub(super) tab_icon: f32,
    pub(super) preset_h: f32,
    pub(super) preset_pad_x: f32,
    pub(super) scope_control_h: f32,
    pub(super) scope_mode_pad_x: f32,
    pub(super) scope_channel_w: f32,
    pub(super) clipping_hit: f32,
}

pub(super) const POINTER: Sizes = Sizes {
    bar_h: 40.0,
    bar_button: 32.0,
    bar_icon: 18.0,
    resizer_w: 5.0,
    section_h: 30.0,
    row_h: 26.0,
    row_icon: 15.0,
    row_button: 22.0,
    row_button_icon: 14.0,
    row_button_opacity_at_rest: 0.0,
    tab_h: 34.0,
    tab_icon: 17.0,
    preset_h: 20.0,
    preset_pad_x: 7.0,
    scope_control_h: 22.0,
    scope_mode_pad_x: 7.0,
    scope_channel_w: 20.0,
    clipping_hit: 17.0,
};

const FINGER: Sizes = Sizes {
    bar_h: 52.0,
    bar_button: 44.0,
    bar_icon: 21.0,
    resizer_w: 12.0,
    section_h: 40.0,
    row_h: 42.0,
    row_icon: 19.0,
    row_button: 36.0,
    row_button_icon: 17.0,
    row_button_opacity_at_rest: 0.5,
    tab_h: 48.0,
    tab_icon: 21.0,
    preset_h: 34.0,
    preset_pad_x: 12.0,
    scope_control_h: 36.0,
    scope_mode_pad_x: 6.0,
    scope_channel_w: 21.0,
    clipping_hit: 36.0,
};

impl Sizes {
    pub(crate) fn of(s: &State) -> &'static Self {
        match s.fingers_press_it() {
            true => &FINGER,
            false => &POINTER,
        }
    }
}
