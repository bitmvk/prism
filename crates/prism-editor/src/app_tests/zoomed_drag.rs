use super::*;
use crate::drag_detail::DETAILS_SHARPEST_FIRST;
use crate::geometry::ImageSize;
use crate::gpu_image::tests::ScreenOfPhotos;

const WINDOW: (u32, u32) = (1440, 900);
const PHOTO: ImageSize = ImageSize::new(3601, 2402);
const DOT_SPACING_PX: u32 = 240;
const DOT_SIGMA_PX: f32 = 16.0;
const A_SLOW_RENDER_MS: u64 = 60;

fn dots(x: u32, y: u32) -> u8 {
    let sigmas = |px: u32| {
        let from_the_dot = (px % DOT_SPACING_PX) as f32 - DOT_SPACING_PX as f32 * 0.5;
        from_the_dot / DOT_SIGMA_PX
    };
    let (dx, dy) = (sigmas(x), sigmas(y));
    (200.0 * (-0.5 * (dx * dx + dy * dy)).exp()).round() as u8
}

fn a_checkerboard_of_single_pixels(x: u32, y: u32) -> u8 {
    if (x + y).is_multiple_of(2) { 60 } else { 200 }
}

fn desktop_showing(photo: fn(u32, u32) -> u8) -> Runtime<State> {
    let img = image::RgbImage::from_fn(PHOTO.width, PHOTO.height, |x, y| {
        image::Rgb([photo(x, y); 3])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.set_viewport((WINDOW.0 as f32, WINDOW.1 as f32), 1.0);
    open_via(&mut rt, "photo.png", png.into_inner());
    settle(&mut rt, "the photo", |s| s.has_preview && idle(s));
    rt
}

fn zoom_to(rt: &mut Runtime<State>, screen_px_per_photo_px: f32) {
    rt.update(|s, _| {
        let frame_px = s.session.shown.frame_px;
        let mut by_hand = s.zoom();
        let zoom = by_hand.one_to_one_zoom(frame_px) * screen_px_per_photo_px;
        let centre = by_hand.stage_size().centre();
        by_hand.zoom_at(zoom, centre, s.preview_aspect(), frame_px);
        s.set_view(by_hand.transform(), s.view_how_now());
        s.render(Quality::Final);
    });
    settle_tiles(rt);
}

fn settle_tiles(rt: &mut Runtime<State>) {
    settle(rt, "the visible tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    rt.frame(1.0);
}

fn settle_on_the_tiles_of_the_drag(rt: &mut Runtime<State>) -> u8 {
    let dragged = rt.state.session.doc.drawn_version();
    let level_landed = || {
        crate::test_seam::tiles_applied()
            .into_iter()
            .find(|&(version, _, quality, _)| version == dragged && quality == Quality::Interactive)
            .map(|(_, level, ..)| level)
    };
    settle_still(rt, "the drag's tiles", |_| level_landed().is_some());
    level_landed().expect("settled on them")
}

fn on_screen(rt: &Runtime<State>) -> ScreenOfPhotos {
    ScreenOfPhotos::drawn_by(rt, WINDOW)
}

fn centre_of_light(screen: &ScreenOfPhotos, [x, y]: [f32; 2], reach: f32) -> [f32; 2] {
    let (mut total, mut moment) = (0.0, [0.0, 0.0]);
    for py in (y - reach) as u32..=(y + reach) as u32 {
        for px in (x - reach) as u32..=(x + reach) as u32 {
            let light = screen.green_at(px, py);
            total += light;
            moment[0] += light * (px as f32 + 0.5);
            moment[1] += light * (py as f32 + 0.5);
        }
    }
    moment.map(|m| m / total)
}

fn dots_wholly_on_screen(rt: &Runtime<State>, screen_px_per_photo_px: f32) -> Vec<[f32; 2]> {
    let stage = element_rect(rt, crate::stage::keys::PREVIEW);
    let photo = element_rect(rt, crate::stage::keys::PREVIEW_FIT);
    let spacing = DOT_SPACING_PX as f32 * screen_px_per_photo_px;
    let along = |axis: usize| {
        let window = [WINDOW.0, WINDOW.1][axis] as f32;
        let from = stage[axis].max(0.0) + spacing * 0.5;
        let to = (stage[axis] + stage[axis + 2]).min(window) - spacing * 0.5;
        (0..PHOTO.width / DOT_SPACING_PX)
            .map(|n| photo[axis] + (n as f32 + 0.5) * spacing)
            .filter(|at| (from..to).contains(at))
            .collect::<Vec<f32>>()
    };
    let (across, down) = (along(0), along(1));
    let whole = |[x, y]: &[f32; 2]| {
        *x + spacing * 0.5 < photo[0] + photo[2] && *y + spacing * 0.5 < photo[1] + photo[3]
    };
    (down.iter())
        .flat_map(|&y| across.iter().map(move |&x| [x, y]))
        .filter(whole)
        .collect()
}

#[test]
fn a_zoomed_drag_shows_every_part_of_the_photo_exactly_where_its_release_does() {
    const TOO_LITTLE_TO_SEE_PX: f32 = 0.1;
    let mut rt = desktop_showing(dots);
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "a tone to drag", idle);
    let tone = rt.state.open_committed_tool().expect("the added tone");
    let mut exposure = 0.0;
    for screen_px_per_photo_px in [0.613, 0.87] {
        zoom_to(&mut rt, screen_px_per_photo_px);
        let dots = dots_wholly_on_screen(&rt, screen_px_per_photo_px);
        assert!(dots.len() >= 6, "enough of the photo to compare: {dots:?}");
        let reach = DOT_SPACING_PX as f32 * screen_px_per_photo_px * 0.4;
        let places = |rt: &Runtime<State>| -> Vec<[f32; 2]> {
            let screen = on_screen(rt);
            (dots.iter())
                .map(|&dot| centre_of_light(&screen, dot, reach))
                .collect()
        };
        let mut levels = std::collections::BTreeSet::new();
        for (slow_renders, detail) in DETAILS_SHARPEST_FIRST.iter().enumerate() {
            exposure += 0.02;
            let set_exposure = |rt: &mut Runtime<State>, progress: Progress| {
                rt.update(|s, _| {
                    s.session.rendered.drag_detail = Default::default();
                    for _ in 0..slow_renders {
                        s.an_interactive_render_took(A_SLOW_RENDER_MS);
                    }
                    let path = param_path!("tone.exposure");
                    set_param(s, tone, path, exposure, progress);
                });
            };
            set_exposure(&mut rt, Progress::GestureStep);
            levels.insert(settle_on_the_tiles_of_the_drag(&mut rt));
            let dragging = places(&rt);
            set_exposure(&mut rt, Progress::Completed);
            settle_tiles(&mut rt);
            let released = places(&rt);
            for (while_dragging, once_released) in dragging.iter().zip(&released) {
                let moved = [0, 1].map(|i| while_dragging[i] - once_released[i]);
                assert!(
                    moved.iter().all(|px| px.abs() < TOO_LITTLE_TO_SEE_PX),
                    "{detail:?} at {screen_px_per_photo_px}: {once_released:?} jumps by {moved:?}"
                );
            }
        }
        assert!(
            levels.len() > 1,
            "a slow drag drew lighter tiles than a fast one: {levels:?}"
        );
    }
}

#[test]
fn a_photo_at_full_size_shows_each_of_its_pixels_on_one_of_the_screen() {
    let mut rt = desktop_showing(a_checkerboard_of_single_pixels);
    zoom_to(&mut rt, 1.0);
    let screen = on_screen(&rt);
    let [x, y, w, h] = element_rect(&rt, crate::stage::keys::PREVIEW).map(|v| v as u32);
    for py in y + 1..y + h - 1 {
        for px in x + 1..x + w - 1 {
            let here = screen.green_at(px, py);
            assert!(
                here != screen.green_at(px + 1, py) && here != screen.green_at(px, py + 1),
                "the pixel at {px},{py} is drawn over its neighbour"
            );
        }
    }
}
