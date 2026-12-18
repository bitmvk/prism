use super::*;
use crate::geometry::UvPt;
use crate::geometry::UvRect;
use crate::{ButtonFeel, IntoButton};

const MAX_H: f32 = 170.0;
const VIEWPORT_BORDER: f32 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Preset {
    Fit,
    OneToOne,
    Double,
}

impl Preset {
    const ALL: [Preset; 3] = [Preset::Fit, Preset::OneToOne, Preset::Double];

    fn title(self) -> &'static str {
        match self {
            Preset::Fit => "Fit",
            Preset::OneToOne => "100%",
            Preset::Double => "200%",
        }
    }

    fn zoom(self, s: &State) -> f32 {
        let one = s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        match self {
            Preset::Fit => 1.0,
            Preset::OneToOne => one,
            Preset::Double => one * 2.0,
        }
    }

    fn apply(self, s: &mut State, tx: &mut Tx) {
        if self == Preset::Fit {
            if s.zoom().is_zoomed() {
                s.animate_reset_zoom(tx);
            }
            return;
        }
        let stage = s.zoom().stage_size();
        let aspect = s.preview_aspect();
        let target = self.zoom(s);
        s.animate_zoom_to(target, stage.centre(), aspect, tx);
    }
}

pub(super) fn view(s: &State, width: f32) -> El {
    section(s, SectionId::Navigator, "Navigator", || body(s, width))
}

fn body(s: &State, width: f32) -> El {
    let t = tok::theme(true);
    let aspect = crate::geometry::Aspect::of_ratio(s.preview_aspect().ratio().max(0.05));
    let (w, h) = if aspect.height_at_width(width) > MAX_H {
        (aspect.width_at_height(MAX_H), MAX_H)
    } else {
        (width, aspect.height_at_width(width))
    };
    let percent = s.zoom().display_percent(s.session.shown.frame_px);
    let presets = Preset::ALL.into_iter().fold(
        row()
            .w_full()
            .h(Sizes::of(s).preset_h)
            .gap(4.0)
            .center_y()
            .mb(6.0),
        |r, p| {
            let on = match p {
                Preset::Fit => !s.zoom().is_zoomed(),
                _ => s.zoom().is_zoomed() && (s.zoom().zoom - p.zoom(s)).abs() < 0.01,
            };
            r.child(
                el().h_full()
                    .px(Sizes::of(s).preset_pad_x)
                    .center()
                    .radius(4.0)
                    .fill(if on { selected_fill() } else { press_fill() })
                    .into_button(
                        format!("desk-nav-{}", p.title().trim_end_matches('%')),
                        format!("Zoom to {}", p.title()),
                        ButtonFeel::Row,
                    )
                    .selected(on)
                    .el()
                    .child(
                        text(p.title())
                            .font(SECTION_FONT)
                            .color(if on { t.text } else { t.text_secondary })
                            .a11y_hidden(),
                    )
                    .on_press(move |s: &mut State, tx: &mut Tx| p.apply(s, tx)),
            )
        },
    );
    let presets = presets.child(el().grow(1.0)).child(
        text(format!("{percent}%"))
            .key("desk-nav-percent")
            .font(SECTION_FONT)
            .color(t.text_secondary),
    );
    let mut frame = el()
        .key(crate::desktop::keys::DESK_NAVIGATOR_FRAME)
        .size(w, h)
        .radius(3.0)
        .clip_rounded(3.0)
        .fill(Color::BLACK.alpha(0.3))
        .role("img")
        .label("Navigator")
        .help("Click or drag to move the view")
        .cursor(Cursor::Pointer);
    if s.has_preview && s.preview.mark().is_some() {
        frame = frame.child(
            s.preview.paint_fit(
                el().key(crate::desktop::keys::DESK_NAVIGATOR_PHOTO)
                    .size(w, h)
                    .absolute(0.0, 0.0)
                    .a11y_hidden(),
            ),
        );
    }
    if s.zoom().is_zoomed() {
        let UvRect { u0, v0, u1, v1 } = s.zoom().visible_uv(aspect);
        let (x0, y0, x1, y1) = (u0 * w, v0 * h, u1 * w, v1 * h);
        let shade = Color::BLACK.alpha(0.45);
        frame = frame
            .child(el().absolute(0.0, 0.0).size(w, y0).fill(shade))
            .child(el().absolute(0.0, y1).size(w, h - y1).fill(shade))
            .child(el().absolute(0.0, y0).size(x0, y1 - y0).fill(shade))
            .child(el().absolute(x1, y0).size(w - x1, y1 - y0).fill(shade))
            .child(
                el().key(crate::desktop::keys::DESK_NAV_VIEWPORT)
                    .absolute(x0, y0)
                    .size(x1 - x0, y1 - y0)
                    .border(VIEWPORT_BORDER, Color::WHITE)
                    .a11y_hidden(),
            );
    }
    let frame = frame.on_drag(move |s: &mut State, d: &mut Drag, tx| {
        if !s.zoom().is_zoomed() {
            return;
        }
        let uv = UvPt::new(
            (d.x / d.w.max(1.0)).clamp(0.0, 1.0),
            (d.y / d.h.max(1.0)).clamp(0.0, 1.0),
        );
        let aspect = s.preview_aspect();
        let how = if d.phase == Phase::Up {
            crate::session::view::How::ComesToRestAndRenders
        } else {
            s.view_how_now()
        };
        s.change_view(how, |z| z.center_on(uv, aspect));
        tx.instant();
    });
    col()
        .key("desk-navigator")
        .w_full()
        .child(presets)
        .child(row().w_full().justify_center().child(frame))
}
