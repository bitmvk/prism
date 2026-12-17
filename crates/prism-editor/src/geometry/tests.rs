use super::*;

#[test]
fn a_stage_size_is_empty_unless_both_sides_are_greater_than_zero() {
    assert!(!StageSize::new(1.0, 1.0).is_empty());
    assert!(StageSize::new(0.0, 1.0).is_empty());
    assert!(StageSize::new(1.0, -1.0).is_empty());
    assert!(
        StageSize::new(f32::NAN, 1.0).is_empty(),
        "a NaN width is empty"
    );
    assert!(
        StageSize::new(1.0, f32::NAN).is_empty(),
        "a NaN height is empty"
    );
}

#[test]
fn sync_layout_keeps_the_last_stage_when_given_one_with_a_nan_side() {
    let mut geometry = crate::stage::StageGeometry::default();
    let before = geometry.stage_size();
    geometry.sync_layout(StageSize::new(f32::NAN, 400.0), 2.0, StageInsets::NONE);
    assert_eq!(geometry.stage_size(), before);
}

#[test]
fn a_convex_quad_projects_the_unit_square_onto_its_corners_and_keeps_lines_straight() {
    let corners = [[0.2, 0.1], [0.9, 0.2], [0.8, 0.9], [0.1, 0.7]].map(|[u, v]| UvPt::new(u, v));
    let quad = ConvexUvQuad::of_corners(corners);
    let off_the_line =
        |a: UvPt, b: UvPt, p: UvPt| ((b.u - a.u) * (p.v - a.v) - (b.v - a.v) * (p.u - a.u)).abs();
    let unit = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]].map(|[u, v]| UvPt::new(u, v));
    for (at, corner) in unit.into_iter().zip(corners) {
        let got = quad.projected(at);
        assert!((got.u - corner.u).abs() < 1e-5 && (got.v - corner.v).abs() < 1e-5);
        assert_eq!(ConvexUvQuad::WHOLE.projected(at), at);
    }
    let centre = quad.projected(UvPt::new(0.5, 0.5));
    assert!(off_the_line(corners[0], corners[2], centre) < 1e-5);
    assert!(off_the_line(corners[1], corners[3], centre) < 1e-5);
}
