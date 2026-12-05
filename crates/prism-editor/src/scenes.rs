//! The `PRISM_SNAP` scenes for desktop snapshots.

use super::*;

/// Desktop development scene: preloads `$PRISM_SNAP_FILE` synchronously (for `--snap`),
/// adds Basic and Vignette, and selects Basic. Optional env vars configure specific screenshot states:
/// - `PRISM_SNAP_STACK=1`: open the stack panel (with `PRISM_SNAP_STACK_DRAG=1` for mid-drag).
/// - `PRISM_SNAP_COLOR_GRADING=1`: open the colour-grading panel with a tinted wheel.
/// - `PRISM_SNAP_CURVES=<index|key>`: open the Tone Curve panel on the requested curve tab.
/// - `PRISM_SNAP_HSL=<band_index>`: open the HSL panel on the requested colour band.
/// - `PRISM_SNAP_ZOOM=<factor>`: show a zoomed view with the sharp ROI tile and reset button.
/// - `PRISM_SNAP_GEOMETRY=crop|tilt|geometry|guided`: open the geometry tool on Crop & Rotate with a
///   crop box over the straightened photo, a Constrain-off tilt (white corners), the
///   Geometry tab, or the Guided panel with three guides (one selected, one hidden).
/// - `PRISM_SNAP_BASIC=1`: add a White Balance instance and open the Basic tool (divided
///   Tone / Presence / Levels sections).
/// - `PRISM_SNAP_TOOL=<tool id>`: open that tool at its defaults.
/// - `PRISM_SNAP_MASKS=list|empty|brush|radial|linear|color|layers|adjust|menu`: Mask mode in
///   one of its states ([`masks::scene`]).
/// - `PRISM_SNAP_EYEDROPPER=1`: open White Balance with its eyedropper armed and sampling.
pub fn scene_photo(s: &mut State) {
    let Ok(path) = std::env::var("PRISM_SNAP_FILE") else {
        return;
    };
    let eng = make_engine().expect("GPU");
    let bytes = std::fs::read(&path).expect("PRISM_SNAP_FILE readable");
    let name = std::path::Path::new(&path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    // The scene opened its photo on its own engine; drop the setup engine's pending answer so
    // it cannot replace this one (and its recorded size in the status bar) moments later.
    s.startup.cancel();
    let gens = s.open_gen.clone();
    let open_gen = s.open_gen.load(Ordering::SeqCst);
    let o = open_photo(
        &eng,
        &gens,
        open_gen,
        &s.render_lock,
        FileHandle::from_bytes(name, bytes),
    )
    .expect("open");
    s.set_engine(eng.clone());
    s.rec = Some(o.rec);
    s.name = o.name;
    s.lib.screen = library_ui::Screen::Editor;
    // Scene values go through the same validated write as the controls.
    let set = |s: &mut State, path: &str, v: ParamValue| {
        if let (Some(rec), Some(id)) = (&mut s.rec, s.selected) {
            eng.set_param(rec, id, &ParamPath::parse(path), v)
                .expect("scene value");
            s.edit_rev += 1;
        }
    };
    if std::env::var("PRISM_SNAP_BASIC").is_ok() {
        add_tool(s, &ToolId::new("builtin.white_balance"));
        set(s, "temperature", ParamValue::Float(6850.0));
        add_tool(s, &ToolId::new("builtin.basic"));
        set(s, "tone.exposure", ParamValue::Float(0.35));
        set(s, "tone.contrast", ParamValue::Float(22.0));
        set(s, "tone.highlights", ParamValue::Float(-30.0));
        set(s, "tone.shadows", ParamValue::Float(25.0));
        set(s, "presence.vibrance", ParamValue::Float(20.0));
        set(s, "presence.texture", ParamValue::Float(25.0));
        set(s, "presence.clarity", ParamValue::Float(15.0));
        set(s, "presence.dehaze", ParamValue::Float(30.0));
    } else {
        add_tool(s, &ToolId::new("builtin.vignette"));
        add_tool(s, &ToolId::new("builtin.basic"));
        set(s, "tone.exposure", ParamValue::Float(0.45));
    }
    if std::env::var("PRISM_SNAP_COLOR_GRADING").is_ok() {
        add_tool(s, &ToolId::new("builtin.color_grading"));
        let wheel = |hue, sat, lum| ParamValue::Wheel(WheelVal { hue, sat, lum });
        set(s, "shadows", wheel(215.0, 0.45, -0.15));
        set(s, "highlights", wheel(38.0, 0.35, 0.1));
    }
    if let Ok(curve_pick) = std::env::var("PRISM_SNAP_CURVES") {
        add_tool(s, &ToolId::new("builtin.tone_curve"));
        let id = s.selected.expect("tone_curve selected");
        set(
            s,
            "master",
            ParamValue::Curve(Curve {
                points: vec![
                    Pt::new(0.0, 0.0),
                    Pt::new(0.28, 0.22),
                    Pt::new(0.72, 0.80),
                    Pt::new(1.0, 1.0),
                ],
            }),
        );
        if let Some(def) = eng.registry().tool(&ToolId::new("builtin.tone_curve")) {
            let idx = curve_pick
                .parse::<usize>()
                .ok()
                .or_else(|| def.params.iter().position(|p| p.key == curve_pick))
                .unwrap_or(0);
            s.select_curve(id, "", idx);
            if let Some(spec) = def.params.get(idx)
                && matches!(spec.kind, ParamKind::Curve { periodic: true, .. })
            {
                set(
                    s,
                    &spec.key,
                    ParamValue::Curve(Curve {
                        points: vec![
                            Pt::new(0.0, 0.5),
                            Pt::new(0.18, 0.68),
                            Pt::new(0.55, 0.38),
                            Pt::new(0.82, 0.62),
                            Pt::new(1.0, 0.5),
                        ],
                    }),
                );
            }
        }
    }
    if let Ok(band_pick) = std::env::var("PRISM_SNAP_HSL") {
        add_tool(s, &ToolId::new("builtin.hsl"));
        let id = s.selected.expect("hsl selected");
        let idx = band_pick.parse::<usize>().unwrap_or(1);
        s.select_band(id, "bands", idx);
        set(s, &format!("bands.{idx}.hue"), ParamValue::Float(18.0));
        set(s, &format!("bands.{idx}.sat"), ParamValue::Float(32.0));
        set(s, &format!("bands.{idx}.lum"), ParamValue::Float(-12.0));
    }
    if let Ok(mode) = std::env::var("PRISM_SNAP_GEOMETRY") {
        add_tool(s, &ToolId::new("builtin.geometry"));
        let id = s.selected.expect("geometry selected");
        match mode.as_str() {
            // Constrain off: a tilt keeps the frame and shows white corners.
            "tilt" => {
                set(s, "geometry.constrain", ParamValue::Bool(false));
                set(s, "geometry.vertical", ParamValue::Float(10.0));
                set(s, "crop.straighten", ParamValue::Float(12.0));
            }
            // The Guided panel: three guides, the first selected, the third hidden.
            "guided" => {
                s.tabs.insert(id, 1);
                let guides = [
                    Guide {
                        start: Pt::new(0.22, 0.12),
                        end: Pt::new(0.25, 0.5),
                        enabled: true,
                    },
                    Guide {
                        start: Pt::new(0.7, 0.15),
                        end: Pt::new(0.68, 0.48),
                        enabled: true,
                    },
                    Guide {
                        start: Pt::new(0.3, 0.3),
                        end: Pt::new(0.8, 0.32),
                        enabled: false,
                    },
                ];
                write_guides(s, id, &guides, Quality::Final);
                open_guided(s, id);
                select_guide(s, id, Some(0));
            }
            // The Geometry tab: Straighten and Constrain show up as Rotate and Scale.
            "geometry" => {
                set(s, "crop.straighten", ParamValue::Float(6.0));
                set(s, "geometry.vertical", ParamValue::Float(35.0));
                s.tabs.insert(id, 1);
            }
            // Crop & Rotate: the box over the uncropped (but straightened) photo.
            _ => {
                set(s, "crop.straighten", ParamValue::Float(6.0));
                set(s, "crop.aspect", ParamValue::Enum(1));
                set(
                    s,
                    "crop.rect",
                    ParamValue::Rect(Rect::new(Pt::new(0.12, 0.1), Pt::new(0.78, 0.55))),
                );
            }
        }
    }
    if let Ok(tool) = std::env::var("PRISM_SNAP_TOOL") {
        add_tool(s, &ToolId::new(&tool));
    }
    let masks_mode = std::env::var("PRISM_SNAP_MASKS").ok();
    if let Some(mode) = &masks_mode {
        masks::scene(s, mode);
    }
    if std::env::var("PRISM_SNAP_EYEDROPPER").is_ok() {
        tap_tool(s, &ToolId::new("builtin.white_balance"));
        eyedropper::scene(s);
    }
    // Synchronous preview for the snap. `add_tool` queued async renders of the record as it
    // was before the scene's values: a newer generation makes `poll` drop their answers.
    s.shown_crop_view = crop_view(s);
    let generation = s.generation.fetch_add(1, Ordering::SeqCst) + 1;
    s.settle.cancel();
    s.clear_render_busy();
    let p = render_preview(
        &eng,
        &s.preview_record().unwrap(),
        generation,
        Quality::Final,
        s.shown_crop_view,
        s.edit_rev,
    )
    .expect("render");
    s.preview.set(p.w, p.h, p.rgba);
    s.frame_px = p.frame_px;
    s.base_frame_px = p.frame_px;
    s.fit_preview_rev = s.edit_rev;
    s.base_crop_view = s.shown_crop_view;
    s.base_rec = p.rec;
    s.has_preview = true;
    if masks_mode.is_some() {
        masks::scene_overlay(s);
    }
    // Populate curve histogram synchronously for `--snap` when a curve tool is selected.
    if let PanelView::Tool(id) = panel_view(s)
        && let Some(rec) = &s.rec
        && let Some(inst) = s.find_instance(id).cloned()
        && let Some(def) = eng.registry().tool(&inst.tool)
        && tool_has_curves(def)
    {
        let pending = s.pending_place(id);
        let is_pending = pending.is_some();
        let sig = tool_prefix_sig(&eng, rec, &inst, pending);
        if let Ok(hist) = render_curve_histogram(&eng, rec, &inst, pending, false) {
            s.curve_histograms.insert(
                (id, is_pending),
                CachedCurveHist {
                    open_gen,
                    prefix_sig: sig,
                    hist,
                },
            );
        }
    }
    if std::env::var("PRISM_SNAP_INSTANCES").is_ok() {
        add_tool(s, &ToolId::new("builtin.basic"));
        set(s, "tone.contrast", ParamValue::Float(18.0));
        add_tool(s, &ToolId::new("builtin.basic"));
        set(s, "presence.vibrance", ParamValue::Float(24.0));
    }
    if std::env::var("PRISM_SNAP_STACK").is_ok() {
        if std::env::var("PRISM_SNAP_COLOR_GRADING").is_err() {
            add_tool(s, &ToolId::new("builtin.color_grading"));
        }
        s.show_stack = true;
        if std::env::var("PRISM_SNAP_STACK_DRAG").is_ok()
            && let Some(rec) = &s.rec
            && let Some(top_id) = rec.stack.last().map(StackEntry::id)
        {
            s.stack_drag = Some(StackDrag {
                id: top_id,
                from_display: 0,
                to_display: 1,
                dy: STACK_ROW_PITCH * 0.55,
                pitch: STACK_ROW_PITCH,
                cross: None,
            });
        }
    }
    if let Ok(zstr) = std::env::var("PRISM_SNAP_ZOOM")
        && let Ok(z) = zstr.parse::<f32>()
        && z > 1.0
    {
        s.set_selected(None);
        s.show_stack = false;
        s.zoom.sync_layout([370.0, 680.0], 2.0);
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(z, [185.0, 340.0], aspect, s.frame_px);
        let pyramid = tiles::Pyramid::new(s.frame_px);
        let level = pyramid.target_level(s.zoom.displayed_width_px(aspect));
        let scale = pyramid.level_scale(level);
        let proxy_scale = pyramid.proxy_scale_for(level);
        let visible_uv = s.zoom.visible_uv(aspect);
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, visible_uv);
        let rec = Arc::new(s.preview_record().unwrap());
        let protected = s.visible_tile_slots(tiles::TileNamespace::Edited);
        let job = tiles::TileBatchJob {
            eng: eng.clone(),
            ns: tiles::TileNamespace::Edited,
            edit_rev: s.edit_rev,
            generation,
            crop_view: s.shown_crop_view,
            frame_px: s.frame_px,
            level,
            tx0,
            tx1,
            ty0,
            ty1,
            scale,
            proxy_scale,
            binned: false,
            rec,
            open_gen,
            is_visible: true,
            is_coarse_pass: false,
            quality: Quality::Final,
        };
        if let Ok(batch) = tiles::render_tile_batch(&eng, &job) {
            for tp in batch.tiles {
                let slot = tiles::TileSlot {
                    ns: tiles::TileNamespace::Edited,
                    crop_view: s.shown_crop_view,
                    frame_px: tp.frame_px,
                    level,
                    tx: tp.key.tx,
                    ty: tp.key.ty,
                };
                s.tile_cache.insert(
                    slot,
                    s.edit_rev,
                    tp.w,
                    tp.h,
                    tp.rgba,
                    tp.uv,
                    tp.px_rect,
                    &protected,
                    s.base_crop_view,
                    s.base_frame_px,
                    s.edit_rev,
                );
            }
        }
    }
    if let Ok(msg) = std::env::var("PRISM_SNAP_TOAST") {
        let kind = if msg.to_ascii_lowercase().contains("fail")
            || msg.to_ascii_lowercase().contains("error")
        {
            ToastKind::Error
        } else {
            ToastKind::Info
        };
        s.show_toast(msg, kind);
    }
    if std::env::var("PRISM_SNAP_PANEL_BOTTOM").is_ok() {
        s.snap_panel_bottom = true;
    }
    s.chrome_h_target = chrome_height(s);
}
