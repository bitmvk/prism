use super::*;
use crate::document::DrawnVersion;
use crate::library::DevelopedWith;
use crate::session::view::CropSettle;
use prism_core::engine::HostDataKey;

pub(crate) struct ByAStateApplier(());

pub(crate) struct ExportOut {
    pub(crate) name: String,
    pub(crate) location: String,
    pub(crate) warning: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    Phone,
    Desktop,
}

impl Layout {
    pub(crate) fn window_size(self) -> (f32, f32) {
        match self {
            Layout::Phone => (390.0, 844.0),
            Layout::Desktop => (1440.0, 900.0),
        }
    }
}

pub trait Shell: 'static {
    const LAYOUT: Layout;
    fn media() -> Arc<dyn media::Media>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ToolInputKey {
    pub(crate) session_id: crate::session::SessionId,
    pub(crate) id: InstanceId,
    pub(crate) prefix_sig: u64,
    pub(crate) engine_epoch: EngineEpoch,
}

pub struct State {
    pub(crate) engine: EngineSlot,
    pub(crate) session: crate::session::Session,
    pub(crate) screen: crate::dynamic_range::Screen,
    pub(crate) exporting: export_ui::Exporting,
    pub(crate) export_form: export_ui::ExportForm,
    pub(crate) startup: crate::jobs::Background<Result<prism_core::engine::KeyedEngine, String>>,
    pub(crate) pipeline_warm_up: Option<crate::pipeline_warm_up::PipelineWarmUp>,
    pub(crate) scene_pending: Option<fn(&mut State)>,
    pub(crate) wake: crate::jobs::AppWake,
    pub(crate) opening: Option<crate::session::Opening>,
    pub(crate) open_turns: Arc<crate::open::OpenTurns>,
    pub(crate) clock: f64,
    pub(crate) photo_adjust: photo_adjust::PhotoAdjust,
    pub(crate) metrics: crate::frame_metrics::FrameMetrics,
    pub(crate) snap_panel_bottom: bool,
    pub(crate) preview: GpuImage,
    pub(crate) preview_rev: u64,
    pub(crate) has_preview: bool,
    pub(crate) geometry: crate::stage::StageGeometry,
    pub(crate) zoom_live_scale: Live<f32>,
    pub(crate) zoom_live_offset: Live<[f32; 2]>,
    pub(crate) handle_live_scale: Live<f32>,
    pub(crate) overlay_live_rect: Live<[f32; 4]>,
    pub(crate) view_geometry: RefCell<crate::gpu_image::ViewGeometry>,
    pub(crate) tile_worker: tiles::TileWorker,
    pub(crate) released: crate::release::ReleasedOffTheUiThread,
    pub(crate) rows_cache: Cell<Option<(RowsKey, Option<Rows>)>>,
    pub(crate) toasts: chrome::Toasts,
    panel: EditorPanel,
    pub(crate) masks: masks::Masks,
    pub(crate) app_data: app_data::AppData,
    pub(crate) settings: settings::Settings,
    pub(crate) ai: crate::ai_masks::AiMasks,
    pub(crate) bakes: crate::bakes::Bakes,
    pub(crate) sources: crate::tool_sources::ToolSources,
    pub(crate) luts: crate::luts::Luts,
    pub(crate) presets: crate::presets::Presets,
    pub(crate) snapshots: crate::snapshots::Snapshots,
    pub(crate) strips: crate::strip::Strips,
    pub(crate) variations: crate::variations::Variations,
    pub(crate) gpu_loss: crate::gpu_loss::GpuLoss,
    pub(crate) ai_bench: crate::ai_bench::Bench,
    pub(crate) lib: library_ui::LibraryUi,
    pub(crate) tools_tab: Option<Category>,
    pub(crate) pins: tool_row::Pins,
    pub(crate) eyedropper: eyedropper::Eyedropper,
    pub(crate) haptics: crate::haptics::Haptics,
    pub(crate) color_pick: crate::color_pick::ColorPick,
    pub(crate) wheel_drag: Option<crate::widgets::wheel_disc::WheelGrab>,
    pub(crate) curve_drag: Option<widgets::CurveDrag>,
    pub(crate) canvas_drag: Option<CanvasDrag>,
    pub(crate) drag_moved: HashSet<String>,
    pub(crate) axis_lock: HashMap<String, widgets::AxisLock>,
    pub(crate) panel_fling: widgets::PanelFling,
    pub(crate) panel_swipe: Option<PanelSwipe>,
    pub(crate) last_tool: Option<ToolId>,
    pub(crate) panel_scroll: std::rc::Rc<Cell<PanelScroll>>,
    pub(crate) slider_taps: widgets::SliderThumbTaps,
    pub(crate) matrix_taps: widgets::MatrixCellTaps,
    pub(crate) value_entry: value_entry::ValueEntry,
    pub(crate) rename: rename::Renaming,
    pub(crate) ramps: crate::ramp_bakes::RampBakes,
    pub(crate) memory_warning_answers: crate::lifecycle::MemoryWarningAnswers,
    pub(crate) instance_menu: bool,
    pub(crate) framing_menu: Option<InstanceId>,
    pub(crate) save_menu: bool,
    pub(crate) open_options: Option<crate::option_dropdown::OpenOptions>,
    pub(crate) vignette_source: RefCell<
        Option<(
            prism_core::edit::SourceRef,
            DrawnVersion,
            EngineEpoch,
            String,
        )>,
    >,
    pub(crate) hook_failures: RefCell<crate::hook_failures::HookFailures>,
    pub(crate) lens_warp_available:
        RefCell<Option<(prism_core::edit::SourceRef, EngineEpoch, [bool; 2])>>,
    pub(crate) preview_asks: crate::preview::Preview,
    pub(crate) photo_loader: crate::photo_loader::PhotoLoader,
    pub(crate) icons: crate::Icons,
    pub(crate) layout: Layout,
    pub(crate) shell_shows_the_histogram: bool,
    pub(crate) desk: desktop::DesktopShell,
}

impl State {
    pub(crate) fn open_in_flight(&self) -> bool {
        self.opening.is_some()
    }

    pub(crate) fn new<S: Shell>() -> Self {
        let media = if cfg!(test) {
            media::for_tests()
        } else {
            S::media()
        };
        let dir = if cfg!(test) {
            None
        } else {
            app_data::default_dir(media.as_ref())
        };
        let mut s = Self::with_media(dir.as_deref(), media);
        s.layout = S::LAYOUT;
        s
    }

    pub(crate) fn set_preview(&mut self, image: GpuImage) {
        self.preview = image;
        self.preview_rev += 1;
    }

    pub(crate) fn publish_readbacks(&mut self, readbacks: crate::readback::Readbacks) -> bool {
        let crop_view_now = crate::stage::crop_view(self);
        self.session.published.publish(readbacks, crop_view_now)
    }

    pub(crate) fn phone(&self) -> bool {
        self.layout == Layout::Phone
    }

    pub(crate) fn safe_bottom_pt(&self) -> f32 {
        match self.layout {
            Layout::Phone => self.metrics.safe_bottom(),
            Layout::Desktop => 0.0,
        }
    }

    pub(crate) fn stage_room(&self) -> crate::frame_metrics::Measured<crate::geometry::StageSize> {
        self.metrics.stage_room(self.phone())
    }

    pub(crate) fn metrics_changed(&mut self) {
        self.sync_stage_target();
        self.wake_to_resize_the_fit();
    }

    #[cfg(test)]
    pub(crate) fn with_data_in(dir: &std::path::Path) -> Self {
        Self::with_media(Some(dir), media::for_tests())
    }

    pub(crate) fn with_media(dir: Option<&std::path::Path>, media: Arc<dyn media::Media>) -> Self {
        crate::readback::mark_this_as_the_ui_thread();
        let icons = crate::Icons::with_the_built_in_ones();
        let wake = crate::jobs::AppWake::default();
        let app_data = app_data::AppData::load(dir, &wake);
        if app_data.dir().is_some() {
            let asked_later = media.clone();
            crate::diag::init(app_data.dir(), move || asked_later.platform_diagnostics());
        }
        let no_storage = !cfg!(test) && app_data.dir().is_none();
        let mut s = Self {
            settings: app_data.settings(),
            ai: crate::ai_masks::AiMasks::new(app_data.dir(), &wake),
            bakes: crate::bakes::Bakes::new(&wake),
            sources: crate::tool_sources::ToolSources::new(app_data.dir(), &wake),
            luts: crate::luts::Luts::new(app_data.dir(), &wake),
            presets: crate::presets::Presets::new(app_data.dir(), &wake),
            snapshots: Default::default(),
            strips: Default::default(),
            variations: crate::variations::Variations::new(&wake),
            gpu_loss: Default::default(),
            ai_bench: crate::ai_bench::Bench::new(app_data.dir(), &wake),
            lib: library_ui::LibraryUi::new(app_data.dir(), media, &wake),
            engine: EngineSlot::default(),
            session: crate::session::Session::none(&wake),
            screen: Default::default(),
            exporting: crate::export_ui::Exporting::new(&wake),
            export_form: Default::default(),
            startup: wake.background(),
            scene_pending: None,
            wake: wake.clone(),
            opening: None,
            open_turns: Arc::default(),
            clock: 0.0,
            photo_adjust: photo_adjust::PhotoAdjust::default(),
            metrics: crate::frame_metrics::FrameMetrics::default(),
            snap_panel_bottom: false,
            preview: GpuImage::new(),
            preview_rev: 0,
            has_preview: false,
            geometry: Default::default(),
            zoom_live_scale: Live::new(1.0),
            zoom_live_offset: Live::new([0.0, 0.0]),
            handle_live_scale: Live::new(1.0),
            overlay_live_rect: Live::new([0.0; 4]),
            view_geometry: RefCell::default(),
            tile_worker: tiles::TileWorker::new(&wake),
            released: Default::default(),
            rows_cache: Cell::new(None),
            toasts: chrome::Toasts::default(),
            panel: EditorPanel::Closed,
            masks: masks::Masks::new(&wake),
            app_data,
            tools_tab: None,
            pins: tool_row::Pins::default(),
            eyedropper: eyedropper::Eyedropper::new(&wake),
            haptics: Default::default(),
            color_pick: crate::color_pick::ColorPick::new(&wake),
            wheel_drag: None,
            curve_drag: None,
            canvas_drag: None,
            drag_moved: HashSet::new(),
            axis_lock: HashMap::new(),
            panel_fling: widgets::PanelFling::default(),
            panel_swipe: None,
            last_tool: None,
            panel_scroll: std::rc::Rc::new(Cell::new(PanelScroll::default())),
            slider_taps: Default::default(),
            matrix_taps: Default::default(),
            value_entry: value_entry::ValueEntry::default(),
            rename: rename::Renaming::default(),
            ramps: crate::ramp_bakes::RampBakes::default(),
            memory_warning_answers: Default::default(),
            instance_menu: false,
            framing_menu: None,
            save_menu: false,
            open_options: None,
            vignette_source: RefCell::new(None),
            hook_failures: RefCell::default(),
            lens_warp_available: RefCell::new(None),
            preview_asks: crate::preview::Preview::default(),
            photo_loader: crate::photo_loader::PhotoLoader::default(),
            icons,
            layout: Layout::Phone,
            shell_shows_the_histogram: false,
            desk: desktop::DesktopShell::default(),
            pipeline_warm_up: None,
        };
        if no_storage {
            s.toast_what_happened(
                "Can't find the app's storage: photos, edits and settings won't be kept",
                ToastKind::Error,
            );
        }
        let unread = [
            s.luts.warning.take(),
            s.presets.warning.take(),
            s.sources.warning.take(),
            s.app_data.warning.take(),
            s.lib.library.take_warning(),
        ];
        for warning in unread.into_iter().flatten() {
            s.toast_what_happened(warning, ToastKind::Error);
        }
        s
    }

    pub(crate) fn end_drags(&mut self) {
        self.wheel_drag = None;
        self.curve_drag = None;
        self.canvas_drag = None;
        self.session.view.crop.draft = None;
        self.session.guides.end_drags();
        self.drag_moved.clear();
        self.axis_lock.clear();
        self.panel_fling.stop();
        self.slider_taps.forget();
        self.matrix_taps.forget();
        crate::photo_adjust::clear(self);
        crate::history::gesture_settled(self);
    }

    pub(crate) fn open_tool_id(&self) -> Option<InstanceId> {
        self.session.doc.open_tool().map(|tool| tool.id())
    }

    pub(crate) fn open_committed_tool(&self) -> Option<InstanceId> {
        self.session.doc.open_tool()?.committed()
    }

    pub(crate) fn open_the_committed_tool(&mut self, id: InstanceId) {
        if self.open_committed_tool() != Some(id) {
            self.end_drags();
            self.end_original_hold();
            self.set_the_open_tool_aside_if_its_section_stays_open();
        }
        self.session.doc.open_the_committed(id);
        self.note_the_tool_opened(id);
    }

    pub(crate) fn close_the_tool(&mut self) {
        self.leave_the_pending_tool();
        if self.open_committed_tool().is_some() {
            self.end_drags();
            self.end_original_hold();
            self.set_the_open_tool_aside_if_its_section_stays_open();
        }
    }

    pub(crate) fn open_pending(&mut self, def: &ToolDef) {
        self.close_the_tool();
        let place = place(self);
        let Some(id) = self.session.doc.mint_pending(def, place).map(|i| i.id()) else {
            return;
        };
        self.note_the_tool_opened(id);
        self.end_drags();
    }

    pub(crate) fn bring_the_tool_forward(&mut self, id: InstanceId) {
        if self.session.doc.bring_forward(id) {
            eyedropper::disarm(self);
            self.instance_menu = false;
            self.note_the_tool_opened(id);
        }
    }

    fn note_the_tool_opened(&mut self, id: InstanceId) {
        if let Some(tool) = self.find_instance(id).map(|i| i.tool().clone()) {
            desktop::tool_list::open_the_section_of(self, &tool);
            self.last_tool = Some(tool);
        }
    }

    fn set_the_open_tool_aside_if_its_section_stays_open(&mut self) {
        let stays = self
            .open_tool_id()
            .and_then(|id| self.find_instance(id))
            .is_some_and(|inst| desktop::tool_list::its_section_is_open(self, inst.tool()));
        if stays {
            self.session.doc.set_the_open_tool_aside();
        } else {
            self.session.close_the_open_tool();
        }
    }

    pub(crate) fn open_the_tool_a_stand_in_stood_for(&mut self, id: InstanceId) {
        let stand_in = self.session.drop_pending().map(|i| i.id());
        assert!(
            stand_in.is_some(),
            "a stand-in is pending when the tool it stood for comes back"
        );
        self.session.doc.open_the_committed(id);
        self.session.jobs.curve_histograms.promote_pending(id);
    }

    pub(crate) fn panel(&self) -> EditorPanel {
        self.panel
    }

    pub(crate) fn open_panel(&mut self, panel: EditorPanel) {
        self.close_panels();
        self.panel = panel;
    }

    pub(crate) fn show_lens_profiles(&mut self, shown: bool) {
        if let EditorPanel::Raw { lens_profiles } = &mut self.panel {
            *lens_profiles = shown;
        }
    }

    pub(crate) fn fold_the_open_tool_and_close_the_panels(&mut self) {
        let open = self.open_tool_id().and_then(|id| self.find_instance(id));
        if let Some(tool) = open.map(|inst| inst.tool().clone()) {
            desktop::tool_list::close_the_section_of(self, &tool);
        }
        self.close_panels();
    }

    pub(crate) fn close_panels(&mut self) {
        self.close_the_tool();
        self.close_the_panels_beside_the_tool();
        self.instance_menu = false;
        self.framing_menu = None;
        self.session.drags.stack = None;
    }

    pub(crate) fn step_back_from_the_panels(&mut self) -> bool {
        if self.masks.open() {
            return masks::back(self);
        }
        if !self.a_tool_or_panel_is_open() {
            return false;
        }
        self.fold_the_open_tool_and_close_the_panels();
        true
    }

    fn a_tool_or_panel_is_open(&self) -> bool {
        crate::chrome::panel_view(self) != crate::chrome::PanelView::Hidden
    }

    pub(crate) fn close_the_panels_beside_the_tool(&mut self) {
        self.panel = EditorPanel::Closed;
        masks::close_panels_of_mode(self);
        tool_row::end_pins_editing(self);
    }

    pub(crate) fn leave_the_pending_tool(&mut self) {
        if self.session.doc.pending().is_some() {
            self.set_the_open_tool_aside_if_its_section_stays_open();
            self.end_drags();
        }
    }

    pub(crate) fn replace_session(&mut self, session: crate::session::Session) {
        self.tile_worker.cancel();
        self.preview_asks.forget();
        let left = std::mem::replace(&mut self.session, session);
        self.released.drop_later(left.into_what_is_heavy_to_drop());
        self.publish_live_transform();
    }

    pub(crate) fn close_what_belongs_to_the_photo_being_left(&mut self) {
        value_entry::close(self);
        crate::photo_adjust::reset(self);
        rename::close(self);
        self.masks.reset();
        self.color_pick.reset();
        eyedropper::disarm(self);
        eyedropper::drop_answers(self);
        self.instance_menu = false;
        self.framing_menu = None;
        self.save_menu = false;
        self.open_options = None;
        self.snapshots = Default::default();
        self.desk.fold_every_tool();
        self.close_the_tool();
        self.close_the_panels_beside_the_tool();
        self.end_drags();
    }

    pub(crate) fn find_instance(&self, id: InstanceId) -> Option<&Instance> {
        match self.session.doc.find_pending(id) {
            Some(pending) => Some(pending.instance()),
            None => self.session.doc.find_committed(id),
        }
    }

    pub(crate) fn instance_ctx(&self, id: InstanceId) -> Option<Ctx> {
        let inst = self.find_instance(id)?;
        self.tool_ctx_cached(inst)
    }

    pub(crate) fn shown_value(
        &self,
        id: InstanceId,
        path: &ParamPath,
    ) -> Option<Cow<'_, ParamValue>> {
        let inst = self.find_instance(id)?;
        if white_balance::is_white_balance(inst.tool())
            && let Some(def) = self
                .engine
                .get()
                .and_then(|eng| eng.registry().tool(inst.tool()))
            && let Some(ctx) = self.instance_ctx(id)
            && let Some(as_shot) = white_balance::shown_as_shot(def, inst.params(), &ctx, path)
        {
            return Some(Cow::Owned(ParamValue::Float(as_shot)));
        }
        inst.params().at(path).map(Cow::Borrowed)
    }

    pub(crate) fn apply<T>(
        &mut self,
        change: Change,
        f: impl FnOnce(&mut RecordEdit<'_>) -> T,
    ) -> Option<T> {
        let eng = self.engine.cloned()?;
        self.matrix_taps.forget();
        let out = self.session.apply(ByAStateApplier(()), &eng, change, f)?;
        self.report_contexts_not_followed(Vec::new());
        self.after_document_change();
        Some(out)
    }

    pub(crate) fn apply_to_instance(
        &mut self,
        id: InstanceId,
        progress: crate::Progress,
        f: impl FnOnce(&mut RecordEdit<'_>),
    ) {
        self.apply(Change::recorded(progress).dragging(id), f);
    }

    pub(crate) fn apply_outside_undo_rendering_only_what_it_redrew<T>(
        &mut self,
        f: impl FnOnce(&mut RecordEdit<'_>) -> T,
    ) -> Option<T> {
        let eng = self.engine.cloned()?;
        let drawn_before = self.session.doc.drawn_version();
        let out = self
            .session
            .apply(ByAStateApplier(()), &eng, Change::OUTSIDE_UNDO, f)?;
        self.report_contexts_not_followed(Vec::new());
        if self.session.doc.drawn_version() != drawn_before {
            self.render_document();
        }
        Some(out)
    }

    pub(crate) fn apply_a_step_the_mask_overlay_draws_without_rendering_the_photo<T>(
        &mut self,
        dragged: InstanceId,
        f: impl FnOnce(&mut RecordEdit<'_>) -> T,
    ) -> Option<T> {
        let eng = self.engine.cloned()?;
        self.session.apply(
            ByAStateApplier(()),
            &eng,
            Change::recorded(crate::Progress::GestureStepDrawnByAnOverlay).dragging(dragged),
            f,
        )
    }

    pub(crate) fn follow_the_changed_host_before_the_engine_redraws(
        &mut self,
        seen: &crate::follow_context::ContextsSeen,
    ) {
        let Some(eng) = self.engine.cloned() else {
            return;
        };
        self.session.apply_since(
            ByAStateApplier(()),
            &eng,
            Change::OUTSIDE_UNDO,
            seen,
            |_| {},
        );
        self.report_contexts_not_followed(Vec::new());
    }

    pub(crate) fn commit_pending<T>(
        &mut self,
        id: InstanceId,
        change: Change,
        blobs: Vec<prism_core::tool::Blob>,
        set: impl FnOnce(&mut Instance) -> Result<(), T>,
    ) -> Option<Result<(), T>> {
        let eng = self.engine.cloned()?;
        self.matrix_taps.forget();
        let out = self
            .session
            .commit_pending(ByAStateApplier(()), id, &eng, change, blobs, set)?;
        if out.is_ok() {
            self.session.jobs.curve_histograms.promote_pending(id);
            self.after_document_change();
        }
        Some(out)
    }

    pub(crate) fn take_back_the_gesture(&mut self) {
        let Some(eng) = self.engine.cloned() else {
            return;
        };
        eng.end_gesture();
        if self
            .session
            .take_back_the_gesture(ByAStateApplier(()), &eng)
        {
            self.after_document_change();
        }
    }

    pub(crate) fn follow_a_tool_reload(
        &mut self,
        reloaded: prism_core::engine::KeyedEngine,
    ) -> Option<crate::session::PendingDropped> {
        let dropped = self
            .session
            .follow_a_tool_reload(ByAStateApplier(()), &reloaded.engine);
        self.set_engine(reloaded);
        self.render_document();
        dropped
    }

    pub(crate) fn restore_from_the_history(
        &mut self,
        change: impl FnOnce(&mut crate::session::Session, ByAStateApplier, &prism_core::Engine) -> bool,
        follow: impl FnOnce(&mut Self),
    ) {
        let Some(eng) = self.engine.cloned() else {
            return;
        };
        if !change(&mut self.session, ByAStateApplier(()), &eng) {
            return;
        }
        follow(self);
        self.render_document();
    }

    fn after_document_change(&mut self) {
        if matches!(crop_view(self), Some(CropView::Crop(_)))
            && self.effective_tile_zoom().is_zoomed()
            && self.session.view.crop.settle != Some(CropSettle::Held)
        {
            self.session.view.crop.settle = Some(CropSettle::At(self.clock + CROP_SETTLE_SECS));
        }
        self.render_document();
    }

    pub(crate) fn export_running(&self) -> bool {
        self.exporting.of().is_some() || library_ui::batch::exporting(self)
    }

    pub(crate) fn open_export_panel(&mut self) {
        if self.session.doc.rec().is_none()
            || pending_guides::defer_until_settled(self, |s| s.open_export_panel())
        {
            return;
        }
        let stem = export::stem(&self.session.photo.name).to_string();
        export_ui::open(self, &stem);
    }

    pub(crate) fn export(&mut self, choice: export::ExportChoice, stem: &str) {
        if self.session.doc.rec().is_none() {
            return;
        }
        if self.export_running() {
            self.toast_what_happened("An export is still running", ToastKind::Info);
            return;
        }
        let (Some(eng), Some(rec)) = (self.engine.cloned(), self.session.doc.snapshot()) else {
            return;
        };
        let photo_source = self.session.photo.source.clone();
        let source_exif = self.session.photo.exif.clone();
        let media = self.lib.media.clone();
        let location = self.settings.export_location.clone();
        let name = export::file_name(stem, choice.format.extension());
        self.toast_work_going_on("Exporting…");
        self.exporting.start(rec.source().id.clone(), move || {
            guard(
                move || {
                    let rendered =
                        export::render_photo(&eng, &rec, source_exif.as_deref(), &choice)?;
                    drop(photo_source);
                    let file = export::encode_file(rendered, &*media)?;
                    let name = media.write_export(
                        &location,
                        &name,
                        choice.encoder().mime(),
                        &file.bytes,
                    )?;
                    Ok(ExportOut {
                        name,
                        location: location.label(),
                        warning: file.warning,
                    })
                },
                |e| e,
            )
        });
    }

    pub(crate) fn finishing_export(&self) -> bool {
        self.session.doc.rec().is_none() && self.exporting.of().is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct EngineEpoch(u64);

#[derive(Clone, Copy)]
pub(crate) struct EngineAtEpoch<'a> {
    pub(crate) eng: &'a Arc<Engine>,
    pub(crate) epoch: EngineEpoch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EngineIs {
    Starting,
    Running,
    LostAndNotBack,
    CannotStart,
}

#[derive(Default)]
enum EngineState {
    #[default]
    Starting,
    Running(HeldEngine),
    LostAndNotBack,
    CannotStart,
}

pub(crate) const PRISM_IS_STILL_STARTING: &str = "Prism is still starting, try again in a moment";
pub(crate) const THE_GPU_HAS_NOT_COME_BACK: &str =
    "The GPU stopped and hasn't come back yet, try again in a moment";
pub(crate) const THE_GPU_IS_UNAVAILABLE: &str = "The GPU is unavailable";

#[derive(Default)]
pub(crate) struct EngineSlot {
    state: EngineState,
    epoch: EngineEpoch,
}

struct HeldEngine {
    engine: Arc<Engine>,
    host_data: HostDataKey,
}

impl EngineSlot {
    fn held(&self) -> Option<&HeldEngine> {
        match &self.state {
            EngineState::Running(held) => Some(held),
            EngineState::Starting | EngineState::LostAndNotBack | EngineState::CannotStart => None,
        }
    }

    pub(crate) fn get(&self) -> Option<&Arc<Engine>> {
        self.held().map(|held| &held.engine)
    }

    pub(crate) fn is(&self) -> EngineIs {
        match self.state {
            EngineState::Starting => EngineIs::Starting,
            EngineState::Running(_) => EngineIs::Running,
            EngineState::LostAndNotBack => EngineIs::LostAndNotBack,
            EngineState::CannotStart => EngineIs::CannotStart,
        }
    }

    pub(crate) fn why_there_is_none(&self) -> Option<(&'static str, crate::ToastKind)> {
        match self.is() {
            EngineIs::Running => None,
            EngineIs::Starting => Some((PRISM_IS_STILL_STARTING, crate::ToastKind::Info)),
            EngineIs::LostAndNotBack => Some((THE_GPU_HAS_NOT_COME_BACK, crate::ToastKind::Info)),
            EngineIs::CannotStart => Some((THE_GPU_IS_UNAVAILABLE, crate::ToastKind::Error)),
        }
    }

    pub(crate) fn starting(&mut self) {
        if self.get().is_none() {
            self.state = EngineState::Starting;
        }
    }

    pub(crate) fn cannot_start(&mut self) {
        if self.get().is_none() {
            self.state = EngineState::CannotStart;
        }
    }

    pub(crate) fn cloned(&self) -> Option<Arc<Engine>> {
        self.get().cloned()
    }

    pub(crate) fn with_epoch(&self) -> Option<EngineAtEpoch<'_>> {
        Some(EngineAtEpoch {
            eng: self.get()?,
            epoch: self.epoch,
        })
    }

    pub(crate) fn epoch(&self) -> EngineEpoch {
        self.epoch
    }

    pub(crate) fn put(
        &mut self,
        prism_core::engine::KeyedEngine { engine, host_data }: prism_core::engine::KeyedEngine,
    ) {
        self.state = EngineState::Running(HeldEngine {
            engine: Arc::new(engine),
            host_data,
        });
        self.its_output_changed();
    }

    pub(crate) fn lose(&mut self) {
        self.state = EngineState::LostAndNotBack;
        self.its_output_changed();
    }

    fn its_output_changed(&mut self) {
        self.epoch.0 += 1;
    }
}

impl State {
    pub(crate) fn change_the_engines_host_data(
        &mut self,
        change: impl FnOnce(&Self, &Engine, &HostDataKey),
        follow: impl FnOnce(&mut Self),
    ) {
        let Some(held) = self.engine.held() else {
            return;
        };
        change(self, &held.engine, &held.host_data);
        self.the_engines_output_changed(follow);
    }

    pub(crate) fn what_the_open_photo_is_developed_with(&self) -> DevelopedWith {
        DevelopedWith {
            engine: self.engine.epoch(),
            raw_defaults: self.session.photo.raw_defaults,
        }
    }

    pub(crate) fn what_a_photo_opened_now_would_be_developed_with(&self) -> DevelopedWith {
        DevelopedWith {
            engine: self.engine.epoch(),
            raw_defaults: self.raw_defaults(),
        }
    }

    pub(crate) fn the_engines_output_changed(&mut self, follow: impl FnOnce(&mut Self)) {
        self.engine.its_output_changed();
        follow(self);
        if self.session.doc.rec().is_some() {
            self.session.doc.redraw();
            self.render_document();
        }
    }
}

#[cfg(test)]
mod engine_slot_tests {
    use super::*;

    #[test]
    fn the_engine_slot_says_why_there_is_no_engine_in_one_of_three_ways() {
        let mut slot = EngineSlot::default();
        assert_eq!(
            slot.why_there_is_none(),
            Some((PRISM_IS_STILL_STARTING, crate::ToastKind::Info))
        );
        slot.lose();
        assert_eq!(
            slot.why_there_is_none(),
            Some((THE_GPU_HAS_NOT_COME_BACK, crate::ToastKind::Info)),
            "a loss with no new device yet is not starting"
        );
        slot.starting();
        assert_eq!(
            slot.why_there_is_none(),
            Some((PRISM_IS_STILL_STARTING, crate::ToastKind::Info))
        );
        slot.cannot_start();
        assert_eq!(
            slot.why_there_is_none(),
            Some((THE_GPU_IS_UNAVAILABLE, crate::ToastKind::Error))
        );
    }
}
