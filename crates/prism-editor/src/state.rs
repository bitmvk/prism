use super::*;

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

#[derive(Clone, Copy, Debug)]
pub(crate) struct PhotoTap {
    pub(crate) at_secs: f64,
    pub(crate) stage_pt: [f32; 2],
    pub(crate) closed_panel: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ThumbTap {
    pub(crate) slider_key: String,
    pub(crate) released_secs: f64,
    pub(crate) x_pt: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct MatrixTap {
    pub(crate) cell_key: String,
    pub(crate) at_secs: f64,
    pub(crate) field: value_entry::ValueField,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ToolInputKey {
    pub(crate) open_gen: u64,
    pub(crate) id: InstanceId,
    pub(crate) pending: bool,
    pub(crate) prefix_sig: u64,
}

pub(crate) type CachedHistogram = (u64, Arc<editor::Histogram>);

pub struct State {
    pub(crate) engine: Option<Arc<Engine>>,
    pub(crate) startup: Latest<Result<Arc<Engine>, String>>,
    pub(crate) scene_pending: Option<fn(&mut State)>,
    pub(crate) opened: Latest<Result<Opened, OpenErr>>,
    pub(crate) rendered: Latest<Result<PreviewOut, String>>,
    pub(crate) deferred_interactive: bool,
    pub(crate) live_edit: Option<InstanceId>,
    pub(crate) proxy_upgrade: Latest<Result<ProxyUpgradeOut, String>>,
    pub(crate) embedded_slot: Arc<Mutex<Option<EmbeddedOut>>>,
    pub(crate) waker: Option<Waker>,
    pub(crate) embedded_open_gen: u64,
    pub(crate) open_stage: OpenStage,
    pub(crate) needs_full_proxy: bool,
    pub(crate) last_fit_final_ms: u64,
    pub(crate) last_zoom_final_ms: u64,
    pub(crate) applied_preview_tag: (u64, Quality),
    pub(crate) last_committed_tile: (u64, u64, u8),
    #[cfg(test)]
    pub(crate) hold_stage3: bool,
    #[cfg(test)]
    pub(crate) applied_fit_log: Vec<(u64, Quality, u32)>,
    #[cfg(test)]
    pub(crate) applied_tile_log: Vec<(u64, u8, Quality, bool)>,
    #[cfg(test)]
    pub(crate) open_stage_log: Vec<OpenStage>,
    pub(crate) settle: Latest<u64>,
    pub(crate) slow_render: Latest<u64>,
    pub(crate) open_in_flight: bool,
    pub(crate) render_in_flight: Option<u64>,
    pub(crate) show_render_indicator: bool,
    pub(crate) original_rendered: Latest<Result<PreviewOut, String>>,
    pub(crate) original_gen: Arc<AtomicU64>,
    pub(crate) original_in_flight: Option<u64>,
    pub(crate) original_fit: Option<CachedOriginalFit>,
    pub(crate) original_raw: Option<RawBlock>,
    pub(crate) original_without: Option<(InstanceId, u64)>,
    pub(crate) hold_armed: bool,
    pub(crate) holding_original: bool,
    pub(crate) clock: f64,
    pub(crate) photo_last_tap: Option<PhotoTap>,
    pub(crate) pending_chrome_toggle: Option<f64>,
    pub(crate) chrome_hidden: bool,
    pub(crate) photo_adjust: photo_adjust::PhotoAdjust,
    pub(crate) double_tap_drag: Option<DoubleTapDrag>,
    pub(crate) zoom_anim: Option<ZoomAnim>,
    pub(crate) stage_target: StageTarget,
    pub(crate) safe_bottom_pt: Cell<f32>,
    pub(crate) stage_room: Cell<Option<[f32; 2]>>,
    pub(crate) snap_panel_bottom: bool,
    pub(crate) stage_anim: Option<StageAnim>,
    pub(crate) curve_hist_req: Latest<Result<CurveHistOut, String>>,
    pub(crate) curve_hist_in_flight: Option<ToolInputKey>,
    pub(crate) curve_hist_failed: Option<ToolInputKey>,
    #[cfg(test)]
    pub(crate) curve_hist_requests: usize,
    pub(crate) curve_histograms: HashMap<(InstanceId, bool), CachedCurveHist>,
    #[cfg(test)]
    pub(crate) curve_hist_renders: usize,
    pub(crate) exported: Latest<Result<ExportOut, String>>,
    pub(crate) export_panel: Option<export_ui::Panel>,
    pub(crate) export_name: TextEdit,
    pub(crate) export_edge: Option<TextEdit>,
    pub(crate) rec: Option<EditRecord>,
    pub(crate) name: String,
    pub(crate) preview: GpuImage,
    pub(crate) preview_rev: u64,
    pub(crate) has_preview: bool,
    pub(crate) zoom: ZoomView,
    pub(crate) zoom_baked: Cell<(f32, [f32; 2])>,
    pub(crate) zoom_live_scale: Live<f32>,
    pub(crate) zoom_live_offset: Live<[f32; 2]>,
    pub(crate) handle_live_scale: Live<f32>,
    pub(crate) overlay_live_rect: Live<[f32; 4]>,
    pub(crate) overlay_stage: Cell<[f32; 2]>,
    pub(crate) zoom_gesture_active: bool,
    pub(crate) tile_cache: tiles::TileCache,
    pub(crate) view_geometry: RefCell<crate::gpu_image::ViewGeometry>,
    pub(crate) tile_worker: tiles::TileWorker,
    pub(crate) frame_px: (u32, u32),
    pub(crate) base_frame_px: (u32, u32),
    pub(crate) edit_rev: u64,
    pub(crate) fit_preview_rev: u64,
    pub(crate) fit_requested: (u64, u64),
    pub(crate) fit_heal_rev: Option<(u64, Option<CropView>)>,
    pub(crate) rows_cache: Cell<Option<(RowsKey, Option<Rows>)>>,
    pub(crate) toast: Option<Toast>,
    pub(crate) toast_seq: u64,
    pub(crate) selected: Option<InstanceId>,
    pub(crate) pending: Option<Instance>,
    pub(crate) show_stack: bool,
    pub(crate) stack_drag: Option<StackDrag>,
    pub(crate) masks: masks::Masks,
    pub(crate) raw_open: bool,
    pub(crate) lens_profiles_open: bool,
    pub(crate) app_data: app_data::AppData,
    pub(crate) settings: settings::Settings,
    pub(crate) ai: crate::ai_masks::AiMasks,
    pub(crate) bakes: crate::bakes::Bakes,
    pub(crate) sources: crate::tool_sources::ToolSources,
    pub(crate) gpu_loss: crate::gpu_loss::GpuLoss,
    pub(crate) ai_bench: crate::ai_bench::Bench,
    pub(crate) lib: library_ui::LibraryUi,
    pub(crate) tools_open: bool,
    pub(crate) tools_tab: Option<Category>,
    pub(crate) pins_editing: bool,
    pub(crate) pin_drag: Option<tool_row::PinDrag>,
    pub(crate) pin_press_skip: Option<String>,
    pub(crate) pin_landed: bool,
    pub(crate) row_geom: Cell<tool_row::RowGeom>,
    pub(crate) history: history::History,
    pub(crate) eyedropper: eyedropper::Eyedropper,
    pub(crate) wheel_drag: Option<WheelVal>,
    pub(crate) curve_drag: Option<Curve>,
    pub(crate) canvas_drag: Option<CanvasDrag>,
    pub(crate) guided_open: Option<InstanceId>,
    pub(crate) guide_armed: bool,
    pub(crate) guide_selected: Option<usize>,
    pub(crate) guide_flash_until_secs: f64,
    pub(crate) guide_selected_len: usize,
    pub(crate) guide_drag: Option<GuideDrag>,
    pub(crate) guides_pending: Option<pending_guides::Pending>,
    pub(crate) guides_leave: Option<pending_guides::LeaveDialog>,
    pub(crate) guide_photo_drag: Option<InstanceId>,
    pub(crate) drag_moved: HashSet<String>,
    pub(crate) axis_lock: HashMap<String, widgets::AxisLock>,
    pub(crate) panel_fling: widgets::PanelFling,
    pub(crate) panel_swipe: Option<PanelSwipe>,
    pub(crate) last_tool: Option<ToolId>,
    pub(crate) panel_scroll: std::rc::Rc<Cell<PanelScroll>>,
    pub(crate) slider_thumb_tap: Option<ThumbTap>,
    pub(crate) slider_press_secs: f64,
    pub(crate) matrix_last_tap: Option<MatrixTap>,
    pub(crate) value_entry_opened_secs: f64,
    pub(crate) value_entry: Option<value_entry::ValueField>,
    pub(crate) value_entry_inline: Option<value_entry::Inline>,
    pub(crate) value_text: TextEdit,
    pub(crate) rename: Option<rename::Rename>,
    pub(crate) rename_text: TextEdit,
    pub(crate) instance_menu: bool,
    pub(crate) wheel_selection: HashMap<(InstanceId, String), usize>,
    pub(crate) curve_selection: HashMap<(InstanceId, String), usize>,
    pub(crate) band_selection: HashMap<(InstanceId, String), usize>,
    pub(crate) tabs: HashMap<InstanceId, usize>,
    pub(crate) base_crop_view: Option<CropView>,
    pub(crate) base_rec: Option<EditRecord>,
    pub(crate) geometry_drag: Option<EditRecord>,
    pub(crate) last_preview_render: Option<LastPreviewRender>,
    pub(crate) last_tile_render: Option<LastTileRender>,
    pub(crate) cached_tool_ctx: RefCell<Option<CachedToolCtx>>,
    pub(crate) vignette_source: RefCell<Option<(prism_core::edit::SourceRef, u64, String)>>,
    pub(crate) lens_warp_available: RefCell<Option<(prism_core::edit::SourceRef, [bool; 2])>>,
    pub(crate) prefix_sig_cache: RefCell<Option<CachedPrefixSig>>,
    pub(crate) shown_crop_view: Option<CropView>,
    pub(crate) crop_framed: Option<(InstanceId, [f32; 4], [f32; 2])>,
    pub(crate) crop_settle: Option<f64>,
    pub(crate) crop_draft: Option<(InstanceId, ParamValue)>,
    pub(crate) crop_draft_orphaned_secs: Option<f64>,
    pub(crate) export_source: Option<SourceId>,
    pub(crate) closed_export: bool,
    pub(crate) source_exif: Option<Arc<[u8]>>,
    pub(crate) open_key: Option<SourceId>,
    pub(crate) generation: Arc<AtomicU64>,
    pub(crate) open_gen: Arc<AtomicU64>,
    pub(crate) engine_epoch: u64,
    pub(crate) render_lock: Arc<Mutex<()>>,
    pub(crate) icons: HashMap<String, Pixels>,
    pub(crate) last_layout_window_h: Cell<f32>,
    pub(crate) layout: Layout,
    pub(crate) expanded: HashSet<String>,
    pub(crate) photo_histogram: RefCell<Option<CachedHistogram>>,
    pub(crate) pointer_nudge: Option<widgets::pointer_slider::Nudge>,
    pub(crate) sides: desktop::Sides,
    pub(crate) scope: desktop::scopes::ScopeView,
    pub(crate) scopes: RefCell<Option<desktop::scopes::Scopes>>,
    pub(crate) clip_overlay: RefCell<Option<desktop::scopes::ClipOverlay>>,
    pub(crate) popup_request: Option<rune::PopupMenuRequest>,
}

impl State {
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
        let mut s = Self::with_media(app_data::AppData::load(dir.as_deref()), media);
        s.layout = S::LAYOUT;
        s
    }

    pub(crate) fn set_preview(&mut self, image: GpuImage) {
        self.preview = image;
        self.preview_rev += 1;
    }

    pub(crate) fn set_preview_rgba(&mut self, w: u32, h: u32, rgba: &[u8]) {
        if let Some(eng) = &self.engine {
            let image = GpuImage::upload(eng.gpu(), w, h, rgba);
            self.set_preview(image);
        }
    }

    pub(crate) fn phone(&self) -> bool {
        self.layout == Layout::Phone
    }

    #[cfg(test)]
    pub(crate) fn with_data(app_data: app_data::AppData) -> Self {
        Self::with_media(app_data, media::for_tests())
    }

    pub(crate) fn with_media(app_data: app_data::AppData, media: Arc<dyn media::Media>) -> Self {
        let mut icons = HashMap::new();
        for (name, svg) in UI_ICONS {
            if let Some(p) = svg_pixels(svg) {
                icons.insert(format!("ui:{name}"), p);
            }
        }
        let no_storage = !cfg!(test) && app_data.dir().is_none();
        let mut s = Self {
            settings: app_data.settings(),
            ai: crate::ai_masks::AiMasks::new(app_data.dir()),
            bakes: crate::bakes::Bakes::new(),
            sources: crate::tool_sources::ToolSources::new(app_data.dir()),
            gpu_loss: Default::default(),
            ai_bench: crate::ai_bench::Bench::new(app_data.dir()),
            lib: library_ui::LibraryUi::new(app_data.dir(), media),
            engine: None,
            startup: Latest::default(),
            scene_pending: None,
            opened: Latest::default(),
            rendered: Latest::default(),
            deferred_interactive: false,
            live_edit: None,
            proxy_upgrade: Latest::default(),
            embedded_slot: Arc::new(Mutex::new(None)),
            waker: None,
            embedded_open_gen: 0,
            open_stage: OpenStage::None,
            needs_full_proxy: false,
            last_fit_final_ms: 0,
            last_zoom_final_ms: 0,
            applied_preview_tag: (0, Quality::Quick),
            last_committed_tile: (0, 0, 0),
            #[cfg(test)]
            hold_stage3: false,
            #[cfg(test)]
            applied_fit_log: Vec::new(),
            #[cfg(test)]
            applied_tile_log: Vec::new(),
            #[cfg(test)]
            open_stage_log: Vec::new(),
            settle: Latest::default().debounce(Duration::from_millis(SETTLE_MS)),
            slow_render: Latest::default().debounce(Duration::from_millis(SLOW_RENDER_MS)),
            open_in_flight: false,
            render_in_flight: None,
            show_render_indicator: false,
            original_rendered: Latest::default(),
            original_gen: Arc::new(AtomicU64::new(0)),
            original_in_flight: None,
            original_fit: None,
            original_raw: None,
            original_without: None,
            hold_armed: false,
            holding_original: false,
            clock: 0.0,
            photo_last_tap: None,
            pending_chrome_toggle: None,
            chrome_hidden: false,
            photo_adjust: photo_adjust::PhotoAdjust::default(),
            double_tap_drag: None,
            zoom_anim: None,
            stage_target: StageTarget::default(),
            safe_bottom_pt: Cell::new(0.0),
            stage_room: Cell::new(None),
            snap_panel_bottom: false,
            stage_anim: None,
            curve_hist_req: Latest::default(),
            curve_hist_in_flight: None,
            curve_hist_failed: None,
            #[cfg(test)]
            curve_hist_requests: 0,
            curve_histograms: HashMap::new(),
            #[cfg(test)]
            curve_hist_renders: 0,
            exported: Latest::default(),
            export_panel: None,
            export_name: TextEdit::default(),
            export_edge: None,
            rec: None,
            name: String::new(),
            preview: GpuImage::new(),
            preview_rev: 0,
            has_preview: false,
            zoom: ZoomView::default(),
            zoom_baked: Cell::new((1.0, [0.0, 0.0])),
            zoom_live_scale: Live::new(1.0),
            zoom_live_offset: Live::new([0.0, 0.0]),
            handle_live_scale: Live::new(1.0),
            overlay_live_rect: Live::new([0.0; 4]),
            overlay_stage: Cell::new([0.0; 2]),
            zoom_gesture_active: false,
            tile_cache: tiles::TileCache::default(),
            view_geometry: RefCell::default(),
            tile_worker: tiles::TileWorker::default(),
            frame_px: (0, 0),
            base_frame_px: (0, 0),
            edit_rev: 0,
            fit_preview_rev: 0,
            fit_requested: (0, 0),
            fit_heal_rev: None,
            rows_cache: Cell::new(None),
            toast: None,
            toast_seq: 0,
            selected: None,
            pending: None,
            show_stack: false,
            stack_drag: None,
            masks: masks::Masks::default(),
            raw_open: false,
            lens_profiles_open: false,
            app_data,
            tools_open: false,
            tools_tab: None,
            pins_editing: false,
            pin_drag: None,
            pin_press_skip: None,
            pin_landed: false,
            row_geom: Cell::new(tool_row::RowGeom::default()),
            history: history::History::default(),
            eyedropper: eyedropper::Eyedropper::default(),
            wheel_drag: None,
            curve_drag: None,
            canvas_drag: None,
            guided_open: None,
            guide_armed: false,
            guide_selected: None,
            guide_flash_until_secs: 0.0,
            guide_selected_len: 0,
            guide_drag: None,
            guides_pending: None,
            guides_leave: None,
            guide_photo_drag: None,
            drag_moved: HashSet::new(),
            axis_lock: HashMap::new(),
            panel_fling: widgets::PanelFling::default(),
            panel_swipe: None,
            last_tool: None,
            panel_scroll: std::rc::Rc::new(Cell::new(PanelScroll::default())),
            slider_thumb_tap: None,
            slider_press_secs: 0.0,
            matrix_last_tap: None,
            value_entry_opened_secs: 0.0,
            value_entry: None,
            value_entry_inline: None,
            value_text: TextEdit::default(),
            rename: None,
            rename_text: TextEdit::default(),
            instance_menu: false,
            wheel_selection: HashMap::new(),
            curve_selection: HashMap::new(),
            band_selection: HashMap::new(),
            tabs: HashMap::new(),
            base_crop_view: None,
            base_rec: None,
            geometry_drag: None,
            last_preview_render: None,
            last_tile_render: None,
            cached_tool_ctx: RefCell::new(None),
            vignette_source: RefCell::new(None),
            lens_warp_available: RefCell::new(None),
            prefix_sig_cache: RefCell::new(None),
            shown_crop_view: None,
            crop_framed: None,
            crop_settle: None,
            crop_draft: None,
            crop_draft_orphaned_secs: None,
            export_source: None,
            closed_export: false,
            source_exif: None,
            open_key: None,
            generation: Arc::new(AtomicU64::new(0)),
            open_gen: Arc::new(AtomicU64::new(0)),
            engine_epoch: 0,
            render_lock: Arc::new(Mutex::new(())),
            icons,
            last_layout_window_h: Cell::new(0.0),
            layout: Layout::Phone,
            expanded: HashSet::new(),
            photo_histogram: RefCell::new(None),
            pointer_nudge: None,
            sides: desktop::Sides::default(),
            scope: desktop::scopes::ScopeView::default(),
            scopes: RefCell::new(None),
            clip_overlay: RefCell::new(None),
            popup_request: None,
        };
        if no_storage {
            s.show_toast(
                "Can't find the app's storage: photos, edits and settings won't be kept",
                ToastKind::Error,
            );
        } else if let Some(w) = s.lib.library.take_warning() {
            s.show_toast(w, ToastKind::Error);
        }
        s
    }

    pub(crate) fn clear_drags(&mut self) {
        self.wheel_drag = None;
        self.curve_drag = None;
        self.canvas_drag = None;
        self.crop_draft = None;
        self.crop_draft_orphaned_secs = None;
        self.guided_open = None;
        self.guide_armed = false;
        self.guide_selected = None;
        self.guide_flash_until_secs = 0.0;
        self.guide_drag = None;
        self.guide_photo_drag = None;
        self.drag_moved.clear();
        self.axis_lock.clear();
        self.panel_fling.stop();
        self.slider_thumb_tap = None;
        self.matrix_last_tap = None;
        self.photo_adjust.clear();
    }

    pub(crate) fn set_selected(&mut self, id: Option<InstanceId>) {
        if self.selected != id {
            self.clear_drags();
        }
        self.selected = id;
        if let Some(inst) = id.and_then(|id| self.find_instance(id)) {
            self.last_tool = Some(inst.tool.clone());
        }
    }

    pub(crate) fn set_pending(&mut self, inst: Option<Instance>) {
        if self.pending.as_ref().map(|p| p.id()) != inst.as_ref().map(|p| p.id()) {
            self.clear_drags();
            self.history.forget_pending_stand_in();
        }
        if let Some(inst) = &inst {
            self.last_tool = Some(inst.tool.clone());
        }
        self.pending = inst;
    }

    pub(crate) fn promote_pending(&mut self, id: InstanceId) {
        self.pending = None;
        self.selected = Some(id);
        self.history.forget_pending_stand_in();
        if let Some(entry) = self.curve_histograms.remove(&(id, true)) {
            self.curve_histograms.insert((id, false), entry);
        }
    }

    pub(crate) fn close_other_panels(&mut self) {
        self.show_stack = false;
        self.raw_open = false;
        masks::close_panels_of_mode(self);
        self.tools_open = false;
        tool_row::end_pins_editing(self);
    }

    pub(crate) fn pending_place(&self, id: InstanceId) -> Option<Place> {
        self.pending
            .as_ref()
            .filter(|p| p.id() == id)
            .map(|_| place(self))
    }

    pub(crate) fn clear_pending(&mut self) {
        if let Some(inst) = self.pending.take() {
            self.wheel_selection.retain(|(id, _), _| *id != inst.id());
            self.curve_selection.retain(|(id, _), _| *id != inst.id());
            self.band_selection.retain(|(id, _), _| *id != inst.id());
            self.curve_histograms.remove(&(inst.id(), true));
            self.tabs.remove(&inst.id());
            self.clear_drags();
        }
        self.history.forget_pending_stand_in();
    }

    pub(crate) fn reset_view_state(&mut self) {
        value_entry::close(self);
        self.photo_adjust.reset();
        rename::close(self);
        self.masks.reset();
        self.history = history::History::default();
        eyedropper::disarm(self);
        eyedropper::drop_answers(self);
        self.instance_menu = false;
        self.set_selected(None);
        self.clear_pending();
        self.close_other_panels();
        self.stack_drag = None;
        self.clear_drags();
        self.guides_pending = None;
        self.guides_leave = None;
        self.clear_photo_tap();
        self.zoom.reset();
        self.zoom_gesture_active = false;
        self.zoom_baked.set((1.0, [0.0, 0.0]));
        self.set_live_scale(1.0);
        self.zoom_live_offset.set([0.0, 0.0]);
        self.tile_cache.clear();
        self.tile_worker.cancel();
        self.proxy_upgrade.cancel();
        self.embedded_open_gen = 0;
        self.open_stage = OpenStage::None;
        self.needs_full_proxy = false;
        self.last_fit_final_ms = 0;
        self.last_zoom_final_ms = 0;
        self.applied_preview_tag = (0, Quality::Quick);
        self.last_committed_tile = (0, 0, 0);
        self.original_fit = None;
        self.hold_armed = false;
        self.holding_original = false;
        self.original_gen.fetch_add(1, Ordering::SeqCst);
        self.original_rendered.cancel();
        self.original_in_flight = None;
        self.render_in_flight = None;
        self.show_render_indicator = false;
        self.slow_render.cancel();
        self.frame_px = (0, 0);
        self.base_frame_px = (0, 0);
        self.fit_preview_rev = 0;
        self.fit_requested = (0, 0);
        self.fit_heal_rev = None;
        self.stage_target = StageTarget::default();
        self.chrome_hidden = false;
        self.stage_anim = None;
        self.curve_hist_req.cancel();
        self.curve_hist_in_flight = None;
        self.curve_hist_failed = None;
        self.curve_histograms.clear();
        self.tabs.clear();
        self.wheel_selection.clear();
        self.curve_selection.clear();
        self.band_selection.clear();
        self.base_crop_view = None;
        self.base_rec = None;
        self.geometry_drag = None;
        self.last_preview_render = None;
        self.last_tile_render = None;
        self.crop_framed = None;
        self.crop_settle = None;
        self.cached_tool_ctx.replace(None);
        self.shown_crop_view = None;
    }

    pub(crate) fn find_instance(&self, id: InstanceId) -> Option<&Instance> {
        if let Some(p) = &self.pending
            && p.id() == id
        {
            return Some(p);
        }
        self.rec.as_ref()?.find(id)
    }

    pub(crate) fn instance_ctx(&self, id: InstanceId) -> Option<Ctx> {
        let (eng, rec) = (self.engine.as_ref()?, self.rec.as_ref()?);
        let inst = self.find_instance(id)?;
        self.tool_ctx_cached(eng, rec, inst, self.pending_place(id))
    }

    pub(crate) fn shown_params(&self, id: InstanceId) -> Option<Cow<'_, Params>> {
        let inst = self.find_instance(id)?;
        if !white_balance::is_white_balance(&inst.tool) {
            return Some(Cow::Borrowed(&inst.params));
        }
        let def = self.engine.as_ref()?.registry().tool(&inst.tool)?;
        Some(match self.instance_ctx(id) {
            Some(ctx) => Cow::Owned(white_balance::shown(def, &inst.params, &ctx)),
            None => Cow::Borrowed(&inst.params),
        })
    }

    pub(crate) fn edit(&mut self, quality: Quality, f: impl FnOnce(&mut EditRecord)) {
        self.matrix_last_tap = None;
        if let Some(rec) = &mut self.rec {
            self.history.before_edit(rec);
            let before = (quality == Quality::Final).then(|| rec.clone());
            if quality != Quality::Interactive {
                self.live_edit = None;
            }
            f(rec);
            rec.drop_unreferenced_blobs();
            self.history.after_edit(rec, quality, self.engine.as_deref());
            if before.as_ref() != Some(rec) {
                self.edit_rev += 1;
            }
            if matches!(crop_view(self), Some(CropView::Crop(_)))
                && self.effective_tile_zoom().is_zoomed()
                && self.crop_settle != Some(f64::INFINITY)
            {
                self.crop_settle = Some(self.clock + CROP_SETTLE_SECS);
            }
            self.render(quality);
        }
    }

    pub(crate) fn export_running(&self) -> bool {
        self.export_source.is_some() || library_ui::exporting(self)
    }

    pub(crate) fn open_export_panel(&mut self) {
        if self.rec.is_none() || pending_guides::defer_until_settled(self, |s| s.open_export_panel()) {
            return;
        }
        let stem = export::stem(&self.name).to_string();
        export_ui::open(self, self.settings.export_choice(), &stem);
    }

    pub(crate) fn export(&mut self, choice: export::ExportChoice, stem: &str) {
        if self.rec.is_none() {
            return;
        }
        if self.export_running() {
            self.show_toast("An export is still running", ToastKind::Info);
            return;
        }
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.rec.clone()) else {
            return;
        };
        let lock = self.render_lock.clone();
        let source_exif = self.source_exif.clone();
        let media = self.lib.media.clone();
        let location = self.settings.export_location.clone();
        let name = export::file_name(stem, choice.format.extension());
        self.export_source = Some(rec.source.id.clone());
        self.show_toast("Exporting…", ToastKind::Info);
        self.exported.request((), move |_| {
            guard(
                move || {
                    let file = {
                        let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                        export::render_file(&eng, &rec, source_exif.as_deref(), &choice, &*media)?
                    };
                    let name = media.write_export(&location, &name, choice.mime(), &file.bytes)?;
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
        self.rec.is_none() && self.export_source.is_some()
    }
}
