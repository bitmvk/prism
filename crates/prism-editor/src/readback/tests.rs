use super::*;

fn pixels_of(edit_rev: DrawnVersion, crop_view: Option<CropView>, long_edge: u32) -> PreviewPixels {
    let height = long_edge / 2;
    PreviewPixels {
        edit_rev,
        crop_view,
        width: long_edge,
        height,
        rgba: vec![128; (long_edge * height * 4) as usize],
    }
}

fn readbacks_of(pixels: PreviewPixels) -> Readbacks {
    let look = PreviewLook::sampled_from(&pixels);
    Readbacks {
        look,
        pixels: None,
        built: None,
    }
}

const FINE: u32 = 1024;
const COARSE: u32 = LOOK_LONG_EDGE_PX;

#[test]
fn a_look_of_an_older_drawn_version_does_not_replace_a_newer_one() {
    let (older, newer) = (DrawnVersion::next(), DrawnVersion::next());
    let mut published = Published::default();
    assert!(published.publish(readbacks_of(pixels_of(newer, None, FINE)), None));
    assert!(
        !published.publish(readbacks_of(pixels_of(older, None, COARSE)), None),
        "a slow zoomed look lands after a newer fit"
    );
    assert_eq!(published.look.as_ref().unwrap().edit_rev, newer);
}

#[test]
fn a_look_of_another_crop_view_than_the_one_shown_is_not_published() {
    let drawn = DrawnVersion::next();
    let mut published = Published::default();
    assert!(published.publish(readbacks_of(pixels_of(drawn, None, FINE)), None));
    let cropping = Some(CropView::Crop(prism_core::edit::InstanceId::for_test(1)));
    assert!(
        !published.publish(readbacks_of(pixels_of(drawn, None, FINE)), cropping),
        "the crop view changed since it was asked"
    );
    assert!(
        published.publish(readbacks_of(pixels_of(drawn, cropping, COARSE)), cropping),
        "the shown crop view's first look"
    );
}

#[test]
fn a_coarser_look_of_the_same_drawn_version_does_not_replace_a_finer_one() {
    let drawn = DrawnVersion::next();
    let mut published = Published::default();
    assert!(published.publish(readbacks_of(pixels_of(drawn, None, FINE)), None));
    assert!(
        !published.publish(readbacks_of(pixels_of(drawn, None, COARSE)), None),
        "the zoomed photo's small look after the Final fit"
    );
    assert_eq!(
        published.look.as_ref().unwrap().sampled_from_long_edge,
        FINE
    );
    assert!(
        published.publish(readbacks_of(pixels_of(drawn, None, FINE)), None),
        "as fine is no worse"
    );
}
