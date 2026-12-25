use super::*;

pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    s.clock = clock;
    let mut polling = Polling {
        clock,
        tx,
        stale_zoom_tiles: ZoomTiles::Refreshing,
    };
    Needs::all(POLLED.iter().map(|owner| (owner.poll)(s, &mut polling))).answer(polling.tx)
}

struct Polling<'t> {
    clock: f64,
    tx: &'t mut Tx,
    stale_zoom_tiles: ZoomTiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InFlight {
    History,
    PointerNudge,
    PanelFling,
    ThumbnailRetry,
    Library,
    BatchWaitsForTheEngine,
    Bakes,
    AiMasks,
    AiBench,
    ToolSources,
    Luts,
    Presets,
    Variations,
    SettingsWrite,
    ValueEntryTap,
    ChromeToggle,
    ZoomAnimation,
    StageMotion,
    GuideFlash,
    CropSettle,
    Engine,
    Open,
    Tiles,
    FitRefreshACommitAskedFor,
    StaleZoomTiles,
    FitResize,
    Preview,
    ProxyUpgrade,
    LookWhileZoomed,
    LookBuild,
    Original,
    CurveHistograms,
    PreviewSettle,
    Export,
    Eyedropper,
    AreaOfAPickedColor,
    Masks,
}

struct Polled {
    poll: fn(&mut State, &mut Polling) -> Needs,
    owes: fn(&State) -> Option<InFlight>,
}

const ONLY_REACTS_WITHIN_THE_POLL: fn(&State) -> Option<InFlight> = |_| None;

const WAITS_ONLY_FOR_THE_USER: fn(&State) -> Option<InFlight> = |_| None;

const A_TOAST_LEAVING_ON_ITS_TIMER_IS_NOT_WORK: fn(&State) -> Option<InFlight> = |_| None;

const WAITS_ON_RENDERS_OTHER_OWNERS_OWE: fn(&State) -> Option<InFlight> = |_| None;

const POLLED: &[Polled] = &[
    Polled {
        poll: |s, p| history::poll(s, p.tx),
        owes: |s| {
            s.session
                .doc
                .history()
                .waits_for_a_cancelled_gesture()
                .then_some(InFlight::History)
        },
    },
    Polled {
        poll: |s, p| widgets::pointer_slider::settle_nudge(s, p.tx),
        owes: |s| {
            s.desk
                .pointer_nudge
                .is_some()
                .then_some(InFlight::PointerNudge)
        },
    },
    Polled {
        poll: |s, p| poll_panel_fling(s, p.clock, p.tx),
        owes: |s| s.panel_fling.running().then_some(InFlight::PanelFling),
    },
    Polled {
        poll: |s, p| library_ui::poll(s, p.clock, p.tx),
        owes: library_ui::owes,
    },
    Polled {
        poll: |s, p| library_ui::poll_the_batch(s, p.tx),
        owes: |s| {
            library_ui::a_batch_waits_for_the_engine(s).then_some(InFlight::BatchWaitsForTheEngine)
        },
    },
    Polled {
        poll: |s, p| crate::bakes::poll(s, p.tx),
        owes: |s| s.bakes.in_flight().then_some(InFlight::Bakes),
    },
    Polled {
        poll: |s, p| ai_masks::poll(s, p.clock, p.tx),
        owes: |s| s.ai.in_flight().then_some(InFlight::AiMasks),
    },
    Polled {
        poll: |s, _| crate::ai_bench::poll(s),
        owes: |s| s.ai_bench.in_flight().then_some(InFlight::AiBench),
    },
    Polled {
        poll: |s, _| crate::hook_failures::poll(s),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, _| crate::tool_sources::poll(s),
        owes: |s| s.sources.in_flight().then_some(InFlight::ToolSources),
    },
    Polled {
        poll: |s, p| crate::settings_writer::poll(s, p.clock, p.tx),
        owes: |s| {
            s.app_data
                .writer
                .owes_a_write()
                .then_some(InFlight::SettingsWrite)
        },
    },
    Polled {
        poll: |s, _| crate::desktop::tool_list::keep_a_tool_open_in_each_open_section(s),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, _| pending_guides::poll(s),
        owes: WAITS_ONLY_FOR_THE_USER,
    },
    Polled {
        poll: |s, _| crate::lifecycle::trim_once_memory_ran_low(s),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, p| value_entry::open_a_single_tap_whose_window_passed(s, p.clock),
        owes: |s| {
            s.matrix_taps
                .waits_out_a_single_tap()
                .then_some(InFlight::ValueEntryTap)
        },
    },
    Polled {
        poll: |s, p| poll_chrome_toggle(s, p.clock),
        owes: |s| {
            s.session
                .taps
                .chrome_toggle_asked()
                .then_some(InFlight::ChromeToggle)
        },
    },
    Polled {
        poll: |s, p| poll_zoom_animation(s, p.clock, p.tx),
        owes: |s| {
            s.session
                .view
                .animation()
                .is_some()
                .then_some(InFlight::ZoomAnimation)
        },
    },
    Polled {
        poll: |s, p| poll_stage_motion(s, p.clock),
        owes: |s| {
            s.session
                .stage
                .anim
                .is_some()
                .then_some(InFlight::StageMotion)
        },
    },
    Polled {
        poll: |s, p| {
            let visible = s.toasts_can_be_seen();
            s.toasts.expire(p.clock, visible, p.tx)
        },
        owes: A_TOAST_LEAVING_ON_ITS_TIMER_IS_NOT_WORK,
    },
    Polled {
        poll: |s, p| poll_guide_selection(s, p.clock),
        owes: |s| s.session.guides.flashing().then_some(InFlight::GuideFlash),
    },
    Polled {
        poll: |s, p| poll_crop(s, p.clock, p.tx),
        owes: |s| {
            s.session
                .view
                .crop
                .settle
                .is_some()
                .then_some(InFlight::CropSettle)
        },
    },
    Polled {
        poll: |s, _| render_once_the_geometry_drag_ends(s),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, p| {
            p.stale_zoom_tiles = notice_stale_zoom_tiles(s);
            Needs::NOTHING
        },
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, _| poll_the_engine(s),
        owes: |s| s.startup.in_flight().then_some(InFlight::Engine),
    },
    Polled {
        poll: |s, _| poll_the_open(s),
        owes: |s| s.open_in_flight().then_some(InFlight::Open),
    },
    Polled {
        poll: |s, p| crate::photo_loader::poll(s, p.clock, p.tx),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, _| land_tiles(s),
        owes: |s| match (s.tile_worker.is_busy(), a_fit_refresh_is_due(s)) {
            (true, _) => Some(InFlight::Tiles),
            (false, true) => Some(InFlight::FitRefreshACommitAskedFor),
            (false, false) => None,
        },
    },
    Polled {
        poll: |s, p| poll_the_preview(s, &mut p.stale_zoom_tiles),
        owes: |s| (s.session.jobs.rendered.in_flight()).then_some(InFlight::Preview),
    },
    Polled {
        poll: |s, _| land_the_proxy_upgrade(s),
        owes: |s| {
            (s.session.jobs.proxy_upgrade.in_flight() || s.session.shown.uses_binned_stage)
                .then_some(InFlight::ProxyUpgrade)
        },
    },
    Polled {
        poll: |s, _| render_once_the_settled_preview_owes_more_readbacks(s),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, _| follow_the_look_of_the_zoomed_photo(s),
        owes: |s| {
            s.session
                .jobs
                .look_while_zoomed
                .job
                .in_flight()
                .then_some(InFlight::LookWhileZoomed)
        },
    },
    Polled {
        poll: |s, _| crate::desktop::scopes::build_what_the_look_shows(s),
        owes: |s| {
            s.session
                .jobs
                .look_builds
                .in_flight()
                .then_some(InFlight::LookBuild)
        },
    },
    Polled {
        poll: |s, _| land_the_original(s),
        owes: |s| (s.session.original.in_flight()).then_some(InFlight::Original),
    },
    Polled {
        poll: |s, _| crate::curve_histograms::poll(s),
        owes: |s| {
            s.session
                .jobs
                .curve_histograms
                .in_flight()
                .then_some(InFlight::CurveHistograms)
        },
    },
    Polled {
        poll: |s, p| show_the_render_indicator_once_slow(s, p.clock, p.tx),
        owes: WAITS_ON_RENDERS_OTHER_OWNERS_OWE,
    },
    Polled {
        poll: |s, p| settle_the_preview(s, p.clock, p.tx),
        owes: |s| {
            s.preview_asks
                .settle_is_pending()
                .then_some(InFlight::PreviewSettle)
        },
    },
    Polled {
        poll: |s, p| crate::fit_size::resize_the_fit_once_the_stage_settled(s, p.clock, p.tx),
        owes: |s| s.a_fit_resize_is_owed().then_some(InFlight::FitResize),
    },
    Polled {
        poll: |s, _| crate::export_ui::poll(s),
        owes: |s| s.exporting.in_flight().then_some(InFlight::Export),
    },
    Polled {
        poll: |s, p| refresh_stale_zoom_tiles(s, p.stale_zoom_tiles),
        owes: |s| zoom_tiles_are_stale(s).then_some(InFlight::StaleZoomTiles),
    },
    Polled {
        poll: |s, p| eyedropper::poll(s, p.tx),
        owes: |s| s.eyedropper.in_flight().then_some(InFlight::Eyedropper),
    },
    Polled {
        poll: |s, p| crate::color_pick::poll(s, p.tx),
        owes: |s| (s.color_pick.in_flight()).then_some(InFlight::AreaOfAPickedColor),
    },
    Polled {
        poll: |s, p| masks::poll(s, p.tx),
        owes: |s| s.masks.in_flight().then_some(InFlight::Masks),
    },
    Polled {
        poll: |s, _| crate::luts::poll(s),
        owes: |s| s.luts.in_flight().then_some(InFlight::Luts),
    },
    Polled {
        poll: |s, _| crate::presets::poll(s),
        owes: |s| s.presets.in_flight().then_some(InFlight::Presets),
    },
    Polled {
        poll: |s, _| crate::variations::poll(s),
        owes: |s| s.variations.in_flight().then_some(InFlight::Variations),
    },
    Polled {
        poll: |s, _| s.hide_render_indicator_once_idle(),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, p| {
            crate::haptics::poll(s, p.tx);
            Needs::NOTHING
        },
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
];

impl State {
    pub(crate) fn in_flight(&self) -> impl Iterator<Item = InFlight> + '_ {
        POLLED.iter().filter_map(|owner| (owner.owes)(self))
    }

    pub(crate) fn anything_in_flight(&self) -> bool {
        self.in_flight().next().is_some()
    }
}
