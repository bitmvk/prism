use super::optics::{Prism, fading_ribbon, offset, opposite};
use rune::ShapeGradient as Gradient;
use rune::color::oklch;
use rune::{Color, LineCap, Shape};

const TINT_OPACITY_LIT_TO_SHADED: (f32, f32) = (0.17, 0.035);
const EDGE_OPACITY: f32 = 0.13;
const LIT_FACE_GLEAM_OPACITY: f32 = 0.22;
const INNER_STREAK_OPACITY: f32 = 0.1;
const INNER_STREAK_ALONG_FACE: (f32, f32) = (0.2, 0.78);
const INNER_STREAK_INSET_IN_EDGE_WIDTHS: f32 = 3.2;

fn cool_white() -> Color {
    oklch(0.97, 0.02, 240.0)
}

fn fading_in_then_out(peak_opacity: f32) -> [(f32, Color); 3] {
    [
        (0.0, Color::WHITE.alpha(0.0)),
        (0.5, Color::WHITE.alpha(peak_opacity)),
        (1.0, Color::WHITE.alpha(0.0)),
    ]
}

pub(crate) fn prism_body(prism: &Prism, edge_width: f32) -> Shape {
    let lit_face = prism.left_face();
    let tint = Gradient::linear(
        lit_face.at(0.5),
        prism.base_right,
        [
            (0.0, cool_white().alpha(TINT_OPACITY_LIT_TO_SHADED.0)),
            (1.0, cool_white().alpha(TINT_OPACITY_LIT_TO_SHADED.1)),
        ],
    );
    let inward = opposite(lit_face.outward_normal());
    let inset = edge_width * INNER_STREAK_INSET_IN_EDGE_WIDTHS;
    fading_ribbon(
        Shape::new().fill_gradient(prism.outline(), tint),
        offset(lit_face.at(INNER_STREAK_ALONG_FACE.0), inward, inset),
        offset(lit_face.at(INNER_STREAK_ALONG_FACE.1), inward, inset),
        edge_width * 0.5,
        &fading_in_then_out(INNER_STREAK_OPACITY),
    )
}

pub(crate) fn prism_edges(prism: &Prism, edge_width: f32) -> Shape {
    let lit_face = prism.left_face();
    let edges = Shape::new().stroke_with(
        prism.outline(),
        true,
        edge_width,
        LineCap::Round,
        Color::WHITE.alpha(EDGE_OPACITY),
    );
    fading_ribbon(
        edges,
        lit_face.from,
        lit_face.to,
        edge_width * 0.5,
        &fading_in_then_out(LIT_FACE_GLEAM_OPACITY),
    )
}
