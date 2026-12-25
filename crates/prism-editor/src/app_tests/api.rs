use super::*;
use crate::editor as api;
use crate::masks::tests::new_mask;

const EXPOSURE: [&str; 2] = ["tone", "exposure"];

fn exposure() -> ParamPath {
    ParamPath::parse(&EXPOSURE.join(".")).unwrap()
}

#[test]
fn history_steps_are_named_by_what_they_changed() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.tone");
    let id = rt
        .state
        .session
        .doc
        .pending()
        .expect("Tone opens pending")
        .id();
    rt.update(|s, _| set_param(s, id, &exposure(), 1.0, Progress::Completed));
    settle(&mut rt, "Tone added", idle);
    rt.update(|s, _| set_param(s, id, &exposure(), 1.5, Progress::Completed));
    settle(&mut rt, "exposure set", idle);
    rt.update(|s, _| toggle_entry(s, id));
    settle(&mut rt, "Tone hidden", idle);
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    let second = rt
        .state
        .open_committed_tool()
        .expect("the second Tone is open");
    settle(&mut rt, "second Tone", idle);
    let second_name = api::instance_name(&rt.state, second).unwrap();
    assert_ne!(second_name, "Tone", "numbered");
    let mask = new_mask(&mut rt);
    rt.update(|s, _| {
        masks::leave(s);
        assert!(
            move_entry(s, id, Place::Mask(mask), 0),
            "Tone moves into the mask"
        );
    });
    settle(&mut rt, "moved", idle);
    rt.update(|s, _| {
        s.apply(Change::COMPLETED, |rec| {
            let entry = rec.take(second).unwrap();
            let ms = rec
                .mask_stack("", Default::default())
                .with_entries(vec![entry]);
            rec.push(Place::Stack, StackEntry::Masked(ms));
        });
    });
    settle(&mut rt, "moved into a new mask", idle);
    let rec = rt.state.session.doc.rec().unwrap();
    let title = masks::MaskNames::of(rec).title(mask).to_string();
    let new_title = match rec.stack().last() {
        Some(StackEntry::Masked(m)) => masks::MaskNames::of(rec).title(m.id()).to_string(),
        e => panic!("{e:?}"),
    };
    let h = api::history(&rt.state);
    assert_eq!(
        h.done,
        [
            "Add Tone".to_string(),
            "Exposure".into(),
            "Hide Tone".into(),
            format!("Add {second_name}"),
            format!("Add {title}"),
            format!("Move to {title}"),
            format!("Move to {new_title}"),
        ]
    );
    assert!(h.undone.is_empty());

    rt.update(|s, _| set_param(s, id, &exposure(), 1.7, Progress::GestureStep));
    assert_eq!(api::history(&rt.state).done.len(), 7, "the drag runs");
    rt.update(|s, _| set_param(s, id, &exposure(), 1.8, Progress::Completed));
    settle(&mut rt, "drag released", idle);
    assert_eq!(api::history(&rt.state).done.last().unwrap(), "Exposure");

    rt.update(api::undo);
    rt.update(api::undo);
    settle(&mut rt, "undone", idle);
    let h = api::history(&rt.state);
    assert_eq!(h.done.len(), 6);
    assert_eq!(
        h.undone,
        [format!("Move to {new_title}"), "Exposure".into()]
    );
    assert!(api::can_undo(&rt.state) && api::can_redo(&rt.state));
    rt.update(api::redo);
    settle(&mut rt, "redone", idle);
    assert_eq!(api::history(&rt.state).undone, ["Exposure"]);
}

#[test]
fn unapplied_guides_are_the_newest_step() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    let before = api::history(&rt.state).done;
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let done = api::history(&rt.state).done;
    assert_eq!(done[..before.len()], before[..]);
    assert_eq!(done[before.len()..], ["Guides"]);
    rt.update(api::undo);
    settle(&mut rt, "dropped", idle);
    assert_eq!(api::history(&rt.state).done, before);
}

#[test]
fn the_photo_histogram_counts_the_shown_preview_once_per_preview() {
    let h = crate::editor::histogram_of(2, 1, &[255, 0, 0, 255, 0, 0, 0, 255]);
    assert_eq!((h.red[255], h.red[0], h.green[0], h.blue[0]), (1, 1, 2, 2));
    assert_eq!(
        (h.luma[54], h.luma[0]),
        (1, 1),
        "Rec. 709 luma of pure red is 54"
    );

    let mut rt = opened_on_the_desktop();
    let a = api::photo_histogram(&rt.state).expect("a preview");
    assert_eq!(
        rt.state.preview.size(),
        (320, 200),
        "320×200, sampled every 2nd pixel to stay within 256 along the long edge"
    );
    assert_eq!(a.luma.iter().sum::<u32>(), 160 * 100, "a grid of samples");
    let again = api::photo_histogram(&rt.state).unwrap();
    assert!(Arc::ptr_eq(&a, &again), "computed once per preview");

    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    let id = rt.state.open_committed_tool().unwrap();
    rt.update(|s, _| set_param(s, id, &exposure(), 2.0, Progress::Completed));
    settle(&mut rt, "brighter", idle);
    let b = api::photo_histogram(&rt.state).unwrap();
    assert!(!Arc::ptr_eq(&a, &b), "a new preview, a new histogram");
    let mean = |h: &api::Histogram| {
        h.luma
            .iter()
            .enumerate()
            .map(|(i, n)| i as f64 * *n as f64)
            .sum::<f64>()
            / h.luma.iter().sum::<u32>() as f64
    };
    assert!(mean(&b) > mean(&a) + 10.0, "{} vs {}", mean(&b), mean(&a));
}

fn opened_on_the_desktop() -> Runtime<State> {
    opened_then_switched_to((390.0, 844.0), crate::state::Layout::Desktop)
}

#[test]
fn a_photo_opened_on_the_phone_publishes_its_look_once_the_shell_switches_to_the_desktop() {
    let mut rt = opened();
    assert!(
        rt.state.session.published.look.is_none(),
        "nothing on the phone shows the look"
    );
    rt.update(|s, _| crate::editor::set_layout(s, crate::state::Layout::Desktop));
    settle(&mut rt, "the desktop's panels shown", |s| {
        crate::desktop::scopes::scopes(s).is_some() && idle(s)
    });
    let drawn = rt.state.session.doc.drawn_version();
    assert_eq!(
        rt.state.session.published.look.as_ref().unwrap().edit_rev,
        drawn,
        "the look of the photo as drawn"
    );
}

const TOO_FAST_FOR_A_COARSE_PASS_MS: u64 = 0;

fn release_an_exposure_drag_while_zoomed(
    before_the_release: impl FnOnce(&Runtime<State>),
) -> (Runtime<State>, Vec<(u32, u32)>) {
    let mut rt = crate::app_tests::big_opened();
    rt.update(|s, _| crate::editor::set_layout(s, crate::state::Layout::Desktop));
    settle(&mut rt, "on the desktop", idle);
    zoom_to_200_percent(&mut rt);
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    let id = rt.state.open_committed_tool().unwrap();
    settle(&mut rt, "the tool is in", idle);
    hold_a_pointer_down(&mut rt.state);
    rt.update(|s, _| set_param(s, id, &exposure(), 0.5, Progress::GestureStep));
    settle(&mut rt, "the held drag", idle);
    the_published_look_is_of_the_drawn_version(&rt);
    before_the_release(&rt);
    rt.state.session.rendered.last_zoom_final_ms = TOO_FAST_FOR_A_COARSE_PASS_MS;
    let readbacks_before = crate::test_seam::readbacks().len();
    let_the_pointer_go(&mut rt.state);
    rt.update(|s, _| set_param(s, id, &exposure(), 1.0, Progress::Completed));
    settle(&mut rt, "the release settled", idle);
    let readbacks = crate::test_seam::readbacks()[readbacks_before..].to_vec();
    (rt, readbacks)
}

fn read_by_the_look_job((width, height): (u32, u32)) -> bool {
    width.max(height) == crate::readback::LOOK_LONG_EDGE_PX
}

fn the_published_look_is_of_the_drawn_version(rt: &Runtime<State>) {
    assert_eq!(
        rt.state.session.published.look.as_ref().unwrap().edit_rev,
        rt.state.session.doc.drawn_version()
    );
}

#[test]
fn releasing_a_slider_while_zoomed_reads_the_look_back_once() {
    let (rt, readbacks) = release_an_exposure_drag_while_zoomed(|_| {});
    assert!(
        readbacks.len() == 1 && !read_by_the_look_job(readbacks[0]),
        "the fit refresh delivers the look: {readbacks:?}"
    );
    the_published_look_is_of_the_drawn_version(&rt);
}

#[test]
fn a_superseded_fit_refresh_leaves_the_zoomed_look_to_be_asked_for_again() {
    let (rt, readbacks) = release_an_exposure_drag_while_zoomed(|rt| {
        let wanted = rt.state.preview_asks.wanted();
        let once = Arc::new(std::sync::atomic::AtomicBool::new(true));
        crate::test_seam::on(crate::test_seam::At::PreviewRendered, move || {
            if once.swap(false, Ordering::SeqCst) {
                wanted.supersede_from_a_worker();
            }
        });
    });
    assert!(
        readbacks.iter().copied().any(read_by_the_look_job),
        "the look job runs after all: {readbacks:?}"
    );
    the_published_look_is_of_the_drawn_version(&rt);
}

const LOOK_FAILED: &str = "the look can't be read";

fn zoomed_with_a_failed_look() -> Runtime<State> {
    let mut rt = crate::app_tests::big_opened();
    rt.update(|s, _| crate::editor::set_layout(s, crate::state::Layout::Desktop));
    settle(&mut rt, "on the desktop", idle);
    zoom_to_200_percent(&mut rt);
    rt.state.session.published.look = None;
    let wanted = crate::readback::ReadbacksWanted::Look(
        crate::desktop::scopes::preview_consumers(&rt.state).shown,
    );
    let drawn = rt.state.session.doc.drawn_version();
    let look = &mut rt.state.session.jobs.look_while_zoomed;
    look.asked_for = Some((drawn, wanted));
    look.job.request(|| Err(LOOK_FAILED.to_string()));
    settle(&mut rt, "the failed look landed", idle);
    assert!(crate::app_tests::toast_text(&rt.state).ends_with(LOOK_FAILED));
    rt
}

#[test]
fn a_zoomed_look_that_failed_is_not_asked_for_again_while_nothing_changes() {
    let mut rt = zoomed_with_a_failed_look();
    for _ in 0..30 {
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert!(rt.state.session.published.look.is_none());
}

#[test]
fn a_zoomed_look_that_failed_is_asked_for_again_once_the_photo_is_zoomed_into_again() {
    let mut rt = zoomed_with_a_failed_look();
    rt.update(|s, _| s.clear_zoom());
    settle(&mut rt, "the whole photo", idle);
    rt.state.session.published.look = None;
    zoom_to_200_percent(&mut rt);
    the_published_look_is_of_the_drawn_version(&rt);
}

fn readbacks_of_a_settled_edit(rt: &mut Runtime<State>) -> Vec<(u32, u32)> {
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    let id = rt.state.open_committed_tool().unwrap();
    settle(rt, "the tool is in", idle);
    let before = crate::test_seam::readbacks().len();
    let fits_before = crate::test_seam::fits_applied().len();
    rt.update(|s, _| set_param(s, id, &exposure(), 1.0, Progress::Completed));
    settle(rt, "the edit settled", idle);
    let fits = crate::test_seam::fits_applied()[fits_before..].to_vec();
    assert!(
        fits.len() == 1 && fits[0].1 == crate::render::Quality::Final,
        "one Final answers the edit: {fits:?}"
    );
    crate::test_seam::readbacks()[before..].to_vec()
}

#[test]
fn a_settled_preview_on_the_phone_reads_back_nothing() {
    let mut rt = opened();
    let looks = looks_published();
    assert_eq!(
        readbacks_of_a_settled_edit(&mut rt),
        [],
        "nothing on the phone shows the look"
    );
    assert_eq!(looks_published(), looks);
}

#[test]
fn the_photo_histogram_is_there_on_either_layout_once_the_shell_shows_it() {
    let mut rt = opened();
    assert!(
        api::photo_histogram(&rt.state).is_none(),
        "nothing on the phone shows the histogram until the shell says so"
    );
    rt.update(|s, _| api::show_the_photo_histogram(s, true));
    settle(&mut rt, "the shown photo's histogram", |s| {
        api::photo_histogram(s).is_some() && idle(s)
    });
    let drawn = rt.state.session.doc.drawn_version();
    assert_eq!(
        rt.state.session.published.look.as_ref().unwrap().edit_rev,
        drawn,
        "the histogram of the settled preview"
    );
    let rt = opened_on_the_desktop();
    assert!(
        api::photo_histogram(&rt.state).is_some(),
        "the desktop's own panels show the histogram"
    );
}

#[test]
fn a_settled_preview_on_the_desktop_reads_back_its_look_once() {
    let mut rt = opened_on_the_desktop();
    let seen = readbacks_of_a_settled_edit(&mut rt);
    assert_eq!(
        seen.len(),
        1,
        "the scopes' look is the only readback: {seen:?}"
    );
    assert!(
        seen[0].0.max(seen[0].1) <= crate::readback::LOOK_LONG_EDGE_PX,
        "only the small reduction: {seen:?}"
    );
}

#[test]
fn a_settled_preview_under_the_clipping_overlay_reads_back_only_the_small_look() {
    let mut rt = opened_on_the_desktop();
    rt.update(|s, _| crate::desktop::scopes::show_clipping(s, true, true));
    settle(&mut rt, "the overlay shown", idle);
    assert!(
        crate::desktop::scopes::clip_marks_shown(&rt.state).is_some(),
        "the overlay marks the shown preview on the GPU"
    );
    let seen = readbacks_of_a_settled_edit(&mut rt);
    assert!(
        seen.iter()
            .all(|&(w, h)| w.max(h) <= crate::readback::LOOK_LONG_EDGE_PX),
        "no full-size readback for the overlay: {seen:?}"
    );
    let drawn = rt.state.session.doc.drawn_version();
    assert_eq!(
        rt.state.session.published.look.clone().unwrap().edit_rev,
        drawn,
        "the look of the settled edit"
    );
}

#[test]
fn only_what_shows_the_look_is_built_from_it_and_a_new_scope_is_built_without_reading_back_again() {
    use crate::desktop::scopes::{Mode, clip_marks_shown, scopes};
    let mut rt = opened_on_the_desktop();
    let shown = scopes(&rt.state).expect("the desktop shows the look");
    assert!(
        Mode::ALL.iter().all(|&m| shown.graph(m).is_none()),
        "the histogram needs no scope image"
    );
    assert!(
        clip_marks_shown(&rt.state).is_none(),
        "no overlay while clipping is hidden"
    );
    let readbacks = crate::test_seam::readbacks().len();
    let looks = looks_published();
    rt.update(|s, _| s.desk.scope.mode = Mode::Parade);
    settle(&mut rt, "the parade is built", idle);
    let shown = scopes(&rt.state).unwrap();
    assert!(
        shown.graph(Mode::Parade).is_some(),
        "the shown scope is built from the published look"
    );
    assert!(
        shown.graph(Mode::Wave).is_none() && shown.graph(Mode::Vector).is_none(),
        "scopes not shown are not built"
    );
    assert_eq!(
        crate::test_seam::readbacks().len(),
        readbacks,
        "nothing is read back again"
    );
    assert_eq!(looks_published(), looks, "the same look");
}

fn drag_exposure_for(
    rt: &mut Runtime<State>,
    frames: u32,
    mut each_frame: impl FnMut(&mut Runtime<State>, u32),
) {
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    let id = rt.state.open_committed_tool().unwrap();
    rt.update(|s, _| set_param(s, id, &exposure(), 0.5, Progress::Completed));
    settle(rt, "the tool is in", idle);
    hold_a_pointer_down(&mut rt.state);
    for frame in 1..=frames {
        rt.update(|s, _| {
            set_param(
                s,
                id,
                &exposure(),
                0.5 + 0.1 * frame as f32,
                Progress::GestureStep,
            )
        });
        crate::app_tests::frame_and_let_jobs_land(rt, 1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        each_frame(rt, frame);
    }
    let_the_pointer_go(&mut rt.state);
    rt.update(|s, _| set_param(s, id, &exposure(), 2.0, Progress::Completed));
    settle(rt, "the drag settled", idle);
}

fn looks_published() -> usize {
    crate::test_seam::count(crate::test_seam::Seen::PreviewLookPublished)
}

#[test]
fn a_drag_with_the_histogram_shown_publishes_one_per_frame_and_reads_back_only_the_small_reduction()
{
    const DRAG_FRAMES: u32 = 8;
    let mut rt = opened();
    rt.update(|s, _| crate::editor::set_layout(s, crate::state::Layout::Desktop));
    assert!(
        crate::desktop::scopes::look_consumers(&rt.state).any(),
        "the desktop shows the histogram by default"
    );
    let fits = || crate::test_seam::fits_applied().len();
    let (mut looks, mut readbacks, mut fitted) = (0, 0, 0);
    let mut fitted_during_the_drag = 0;
    let mut last = None;
    drag_exposure_for(&mut rt, DRAG_FRAMES, |rt, frame| {
        let seen = crate::test_seam::readbacks();
        let landed = fits() - fitted;
        if frame > 1 {
            fitted_during_the_drag += landed;
            assert_eq!(
                looks_published() - looks,
                landed,
                "frame {frame}: each preview that landed published its histogram"
            );
            let now = api::photo_histogram(&rt.state).expect("a histogram during the drag");
            assert_eq!(
                !Arc::ptr_eq(&now, last.as_ref().unwrap()),
                landed > 0,
                "frame {frame}: the histogram follows the drag"
            );
            for &(w, h) in &seen[readbacks..] {
                assert!(
                    w.max(h) <= crate::readback::LOOK_LONG_EDGE_PX,
                    "frame {frame} reads back only the small reduction, not {w}×{h}"
                );
            }
        }
        (looks, readbacks, fitted) = (looks_published(), seen.len(), fits());
        last = api::photo_histogram(&rt.state);
    });
    assert!(fitted_during_the_drag > 0, "the drag showed previews");
}

#[test]
fn a_zoomed_drag_with_the_histogram_shown_publishes_the_look_of_what_lands_on_screen() {
    const DRAG_FRAMES: u32 = 8;
    let mut rt = crate::app_tests::big_opened();
    rt.update(|s, _| crate::editor::set_layout(s, crate::state::Layout::Desktop));
    settle(&mut rt, "on the desktop", idle);
    assert!(crate::desktop::scopes::look_consumers(&rt.state).any());
    zoom_to_200_percent(&mut rt);
    let zoomed_looks =
        || crate::test_seam::count(crate::test_seam::Seen::LookOfTheZoomedPhotoPublished);
    let before = zoomed_looks();
    drag_exposure_for(&mut rt, DRAG_FRAMES, |rt, frame| {
        assert!(rt.state.zoom().is_zoomed());
        if frame == DRAG_FRAMES {
            settle(
                rt,
                "the look of the zoomed photo while the drag is held",
                |_| zoomed_looks() > before,
            );
        }
    });
    let look = rt
        .state
        .session
        .published
        .look
        .clone()
        .expect("a published look");
    assert_eq!(
        look.edit_rev,
        rt.state.session.doc.drawn_version(),
        "the look follows the photo while zoomed"
    );
    assert!(look.width.max(look.height) <= crate::readback::LOOK_LONG_EDGE_PX);
}

fn zoom_to_200_percent(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        let z200 = 2.0 * s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        let mut zoomed = s.zoom();
        zoomed.zoom_at(z200, stage.centre(), aspect, s.session.shown.frame_px);
        s.set_view(
            zoomed.transform(),
            crate::session::view::How::SettledWithoutRendering,
        );
        s.render(Quality::Final);
    });
    settle(rt, "zoomed in", idle);
    assert!(rt.state.zoom().is_zoomed());
}

#[test]
fn a_settled_zoomed_edit_under_the_clipping_overlay_reads_back_no_full_fit_pixels() {
    let mut rt = crate::app_tests::big_opened();
    rt.update(|s, _| crate::editor::set_layout(s, crate::state::Layout::Desktop));
    rt.update(|s, _| crate::desktop::scopes::show_clipping(s, true, true));
    settle(&mut rt, "the overlay on the desktop", idle);
    zoom_to_200_percent(&mut rt);
    let seen = readbacks_of_a_settled_edit(&mut rt);
    let fit = rt.state.preview.size();
    assert!(
        seen.iter().all(|&size| size != fit),
        "the overlay marks the fit on the GPU, so the fit is not read back: {seen:?}"
    );
    assert!(crate::desktop::scopes::clip_marks_shown(&rt.state).is_some());
    let readbacks = crate::test_seam::readbacks().len();
    for _ in 0..30 {
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert_eq!(
        crate::test_seam::readbacks().len(),
        readbacks,
        "nothing is read back again for the same version"
    );
}

#[test]
fn turning_the_clipping_overlay_on_while_zoomed_and_settled_reads_nothing_back() {
    let mut rt = crate::app_tests::big_opened();
    rt.update(|s, _| crate::editor::set_layout(s, crate::state::Layout::Desktop));
    settle(&mut rt, "on the desktop", idle);
    zoom_to_200_percent(&mut rt);
    let _ = readbacks_of_a_settled_edit(&mut rt);
    let before = crate::test_seam::readbacks().len();
    let asked = rt.state.preview_asks.current();
    rt.update(|s, _| crate::desktop::scopes::show_clipping(s, true, true));
    assert_eq!(
        rt.state.preview_asks.current(),
        asked,
        "a consumer turning on supersedes nothing in flight"
    );
    settle(&mut rt, "the overlay", idle);
    assert_eq!(
        crate::test_seam::readbacks()[before..].to_vec(),
        [],
        "the overlay reads the shown fit on the GPU"
    );
    assert!(crate::desktop::scopes::clip_marks_shown(&rt.state).is_some());
}

#[test]
fn the_shells_histogram_turned_on_while_zoomed_on_the_phone_gets_the_look_of_the_drawn_version() {
    let mut rt = crate::app_tests::big_opened();
    zoom_to_200_percent(&mut rt);
    assert!(
        api::photo_histogram(&rt.state).is_none(),
        "nothing on the phone shows the look yet"
    );
    let asked = rt.state.preview_asks.current();
    rt.update(|s, _| api::show_the_photo_histogram(s, true));
    assert_eq!(
        rt.state.preview_asks.current(),
        asked,
        "a consumer turning on supersedes nothing in flight"
    );
    settle(&mut rt, "the zoomed photo's histogram", |s| {
        api::photo_histogram(s).is_some() && idle(s)
    });
    let look = rt.state.session.published.look.clone().unwrap();
    assert_eq!(look.edit_rev, rt.state.session.doc.drawn_version());
    assert!(
        look.width.max(look.height) <= crate::readback::LOOK_LONG_EDGE_PX,
        "the small look"
    );
}

#[test]
fn a_zoomed_drag_on_the_phone_renders_the_shells_histogram_only_once_its_final_tiles_are_on_screen()
{
    const DRAG_FRAMES: u32 = 8;
    let mut rt = crate::app_tests::big_opened();
    rt.update(|s, _| api::show_the_photo_histogram(s, true));
    zoom_to_200_percent(&mut rt);
    let the_drawn_versions_tiles_are_on_screen =
        |s: &State| s.session.rendered.last_committed_tile.0 == s.session.doc.drawn_version();
    drag_exposure_for(&mut rt, DRAG_FRAMES, |rt, frame| {
        if frame < DRAG_FRAMES {
            return;
        }
        settle(
            rt,
            "the held drag's first tiles",
            the_drawn_versions_tiles_are_on_screen,
        );
        let s = &rt.state;
        let drawn = s.session.doc.drawn_version();
        let asked_of_the_drawn_version = s
            .session
            .jobs
            .look_while_zoomed
            .asked_for
            .is_some_and(|(v, _)| v == drawn);
        assert_eq!(
            asked_of_the_drawn_version,
            s.session.rendered.last_settled_tiles == drawn,
            "the look is asked of the drawn version exactly when its Final tiles are on screen"
        );
    });
    let look = rt
        .state
        .session
        .published
        .look
        .clone()
        .expect("a published look");
    assert_eq!(
        look.edit_rev,
        rt.state.session.doc.drawn_version(),
        "the settled version's look is shown"
    );
}

#[test]
fn clearing_a_gpu_skip_while_zoomed_renders_the_tiles_again() {
    let mut rt = crate::app_tests::big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    let id = rt.state.open_committed_tool().unwrap();
    settle(&mut rt, "the tool is in", idle);
    zoom_to_200_percent(&mut rt);
    let (drawn_before, tiles_before) = (
        rt.state.session.doc.drawn_version(),
        crate::test_seam::tiles_applied().len(),
    );
    rt.update(|s, _| crate::gpu_loss::retry(s, id));
    settle(&mut rt, "redrawn without the skip", idle);
    let drawn = rt.state.session.doc.drawn_version();
    assert_ne!(drawn, drawn_before, "what the engine draws changed");
    let tiles = crate::test_seam::tiles_applied()[tiles_before..].to_vec();
    assert!(
        tiles
            .iter()
            .any(|&(version, _, quality, coarse)| version == drawn
                && quality == Quality::Final
                && !coarse),
        "the zoomed tiles are rendered again: {tiles:?}"
    );
}

#[test]
fn a_drag_with_the_histogram_hidden_publishes_none() {
    const DRAG_FRAMES: u32 = 8;
    let mut rt = opened();
    rt.update(|s, _| {
        crate::editor::set_layout(s, crate::state::Layout::Desktop);
        s.desk.sides.toggle_all();
    });
    assert!(!crate::desktop::scopes::look_consumers(&rt.state).any());
    let mut at_first_frame = None;
    drag_exposure_for(&mut rt, DRAG_FRAMES, |_, frame| {
        let now = (looks_published(), crate::test_seam::readbacks().len());
        match at_first_frame {
            None => at_first_frame = Some(now),
            Some(first) => assert_eq!(
                now, first,
                "frame {frame}: nothing is read back while nothing shows it"
            ),
        }
    });
    assert!(
        api::photo_histogram(&rt.state).is_some(),
        "the settled preview still publishes its histogram"
    );
}

#[test]
fn a_final_superseded_while_it_renders_is_not_read_back() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.tone");
    let id = rt.state.session.doc.pending().unwrap().id();
    settle(&mut rt, "the tool is in", idle);
    let wanted = rt.state.preview_asks.wanted();
    let once = Arc::new(std::sync::atomic::AtomicBool::new(true));
    crate::test_seam::on(crate::test_seam::At::PreviewRendered, move || {
        if once.swap(false, Ordering::SeqCst) {
            wanted.supersede_from_a_worker();
        }
    });
    let readbacks_before = crate::test_seam::readbacks().len();
    let looks_before = looks_published();
    rt.update(|s, _| set_param(s, id, &exposure(), 1.0, Progress::Completed));
    settle(&mut rt, "the superseded final landed", |s| {
        !s.session.jobs.rendered.is_pending()
    });
    assert_eq!(
        crate::test_seam::readbacks().len(),
        readbacks_before,
        "a superseded frame is not read back"
    );
    assert_eq!(
        looks_published(),
        looks_before,
        "a superseded frame publishes no look"
    );
}

#[test]
#[should_panic(expected = "never on the UI thread")]
fn a_blocking_readback_is_refused_on_the_ui_thread() {
    let rt = opened();
    let _ = rt
        .state
        .preview
        .to_rgba(&crate::readback::OffTheUiThread::on_this_worker());
}

#[test]
fn shells_build_panels_and_act_through_the_editor_api() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    assert!(api::record(&rt.state).is_none());
    assert!(api::stack_panel(&rt.state).is_none(), "no photo, no panels");
    rt.update(|s, _| api::open_photo(s, FileHandle::from_bytes("a.png", photo_png())));
    settle(&mut rt, "opened", |s| s.has_preview && idle(s));
    assert!(api::record(&rt.state).is_some());

    assert!(api::stack_panel(&rt.state).is_some());
    assert!(
        api::raw_panel(&rt.state, 330.0, 3.0).is_none(),
        "a PNG has no RAW panel"
    );
    assert!(api::geometry_panel(&rt.state, 330.0, 3.0).is_none());
    rt.update(|s, _| api::select_tool(s, &api::cropping_tool_id(s).expect("a built-in crops")));
    let id = api::open_instance(&rt.state).expect("Geometry opens");
    assert!(api::geometry_panel(&rt.state, 330.0, 3.0).is_some());
    let panel = api::tool_panel(&rt.state, id, 330.0, 3.0).expect("its panel");
    assert!(panel.header.is_some(), "a tool panel has a header");
    rt.update(|s, _| api::close_panel(s));
    assert_eq!(api::open_instance(&rt.state), None);

    rt.update(|s, _| api::select_tool(s, &ToolId::new("bitmvk.tone")));
    let tone = api::open_instance(&rt.state).unwrap();
    rt.update(|s, _| set_param(s, tone, &exposure(), 0.5, Progress::Completed));
    settle(&mut rt, "Tone added", idle);
    assert_eq!(api::instance_name(&rt.state, tone).as_deref(), Some("Tone"));
    rt.update(|s, _| api::close_panel(s));
    rt.update(|s, _| api::select_instance(s, tone));
    assert_eq!(api::open_instance(&rt.state), Some(tone));

    rt.update(|s, _| api::enter_masks(s, None));
    assert!(api::in_mask_mode(&rt.state));
    assert_eq!(api::selected_mask(&rt.state), None);
    rt.update(|s, _| assert!(api::leave_masks(s)));
    assert!(!api::in_mask_mode(&rt.state));

    rt.update(|s, _| api::open_export_panel(s));
    assert!(api::export_panel(&rt.state, [0.0, 0.0]).is_some());
    rt.update(|s, _| {
        crate::export_ui::close(s);
        api::export(s);
    });
    settle(&mut rt, "exported", |s| !s.export_running() && idle(s));
    assert_eq!(exported_files(&rt).len(), 1, "{:?}", toast_text(&rt.state));
}

#[test]
fn each_shell_starts_its_app_in_its_own_layout() {
    for _ in 0..2 {
        let rt = crate::app_hooks(app_spec::<DesktopTest>())
            .headless_runtime((1200.0, 800.0), Env::new(true, 2.0));
        assert_eq!(api::layout(&rt.state), Layout::Desktop);
        let rt = crate::app_hooks(app_spec::<PhoneTest>())
            .headless_runtime((390.0, 844.0), Env::new(true, 3.0));
        assert_eq!(api::layout(&rt.state), Layout::Phone);
    }
}

#[test]
fn closing_a_photo_frees_its_published_look_everywhere() {
    let mut rt = opened_on_the_desktop();
    rt.update(|s, _| crate::desktop::scopes::show_clipping(s, false, true));
    settle(&mut rt, "the clipping overlay", idle);
    let s = &rt.state;
    assert!(
        crate::desktop::scopes::scopes(s).is_some()
            && crate::desktop::scopes::clip_marks_shown(s).is_some()
    );
    let look = Arc::downgrade(s.session.published.look.as_ref().expect("a published look"));
    rt.update(|s, _| s.end_session());
    assert!(
        look.upgrade().is_none(),
        "no scope or overlay keeps the closed photo's look"
    );
    assert!(
        crate::desktop::scopes::clip_marks_shown(&rt.state).is_none(),
        "no overlay without a photo"
    );
}

#[test]
fn the_histogram_shown_before_the_first_render_lands_gets_its_look_without_an_edit() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "test.png", photo_png());
    settle(&mut rt, "the first render is asked", |s| {
        s.session.jobs.rendered.in_flight() && !s.has_preview
    });
    let content = rt.state.session.doc.content_version();
    rt.update(|s, _| api::show_the_photo_histogram(s, true));
    settle(&mut rt, "open + first render", |s| s.has_preview && idle(s));
    assert_eq!(rt.state.session.doc.content_version(), content, "no edit");
    assert!(
        api::photo_histogram(&rt.state).is_some(),
        "the look is published for the shown histogram"
    );
}

#[test]
fn the_frame_that_lands_a_render_without_the_shown_histogram_asks_for_one_with_it() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "test.png", photo_png());
    settle(&mut rt, "the first render is asked", |s| {
        s.session.jobs.rendered.in_flight() && !s.has_preview
    });
    rt.update(|s, _| api::show_the_photo_histogram(s, true));
    settle(&mut rt, "the first render lands", |s| s.has_preview);
    assert!(
        rt.state.session.jobs.rendered.in_flight(),
        "nothing else may be running that would wake the app to ask later"
    );
}

#[test]
fn a_photo_opened_in_the_desktop_app_publishes_its_look_and_draws_its_scopes() {
    let mut rt = crate::app_hooks(crate::app_tests::desktop_app())
        .headless_runtime((1200.0, 800.0), Env::new(true, 2.0));
    assert_eq!(
        api::layout(&rt.state),
        Layout::Desktop,
        "the desktop app starts on the desktop"
    );
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "test.png", photo_png());
    settle(&mut rt, "opened on the desktop", |s| {
        s.has_preview && crate::desktop::scopes::scopes(s).is_some() && idle(s)
    });
    assert_eq!(rt.state.lib.screen(), library_ui::Screen::Editor);
    let drawn = rt.state.session.doc.drawn_version();
    assert_eq!(
        rt.state.session.published.look.as_ref().unwrap().edit_rev,
        drawn,
        "the look of the photo as drawn"
    );
    let elements = rt.elements();
    assert!(
        elements
            .iter()
            .any(|e| e.key.as_deref() == Some(crate::desktop::keys::DESK_NAVIGATOR_PHOTO)),
        "the navigator draws the shown preview"
    );
    let histogram = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(crate::desktop::keys::DESK_HISTOGRAM))
        .expect("the histogram's frame");
    let inside = format!("{}/", histogram.path);
    assert!(
        elements.iter().any(|e| e.path.starts_with(&inside)),
        "the histogram draws its graph"
    );
}
