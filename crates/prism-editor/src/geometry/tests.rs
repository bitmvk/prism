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
