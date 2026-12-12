use super::*;

pub fn scene_photo(s: &mut State) {
    let Ok(path) = std::env::var("PRISM_SNAP_FILE") else {
        return;
    };
    let Some(eng) = s.engine.clone() else {
        s.scene_pending = Some(scene_photo);
        return;
    };
    let bytes = std::fs::read(&path).expect("PRISM_SNAP_FILE readable");
    let name = std::path::Path::new(&path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let opening = s.opening.insert(crate::session::Opening::new(s.waker.as_ref(), None));
    let o = open_photo_here(&eng, &opening.life(), FileHandle::from_bytes(name, bytes)).expect("open");
    s.land_an_open(o);
    s.lib.screen = library_ui::Screen::Editor;
    let set = |s: &mut State, path: &ParamPath, v: ParamValue| {
        if let Some(id) = s.selected {
            s.session.doc.apply(&eng, Change::OUTSIDE_UNDO, |rec| crate::choose_in_record(&eng, rec, id, path, v)).expect("an open photo").expect("scene value");
        }
    };
    if std::env::var("PRISM_SNAP_TONE").is_ok() {
        add_tool(s, &ToolId::new("builtin.white_balance"));
        set(s, param_path!("temperature"), ParamValue::Float(6850.0));
        add_tool(s, &ToolId::new("builtin.tone"));
        set(s, param_path!("tone.exposure"), ParamValue::Float(0.35));
        set(s, param_path!("tone.contrast"), ParamValue::Float(22.0));
        set(s, param_path!("tone.highlights"), ParamValue::Float(-30.0));
        set(s, param_path!("tone.shadows"), ParamValue::Float(25.0));
        add_tool(s, &ToolId::new("builtin.presence"));
        set(s, param_path!("presence.vibrance"), ParamValue::Float(20.0));
        set(s, param_path!("presence.texture"), ParamValue::Float(25.0));
        set(s, param_path!("presence.clarity"), ParamValue::Float(15.0));
        set(s, param_path!("presence.dehaze"), ParamValue::Float(30.0));
    } else {
        add_tool(s, &ToolId::new("builtin.vignette"));
        add_tool(s, &ToolId::new("builtin.tone"));
        set(s, param_path!("tone.exposure"), ParamValue::Float(0.45));
    }
    if std::env::var("PRISM_SNAP_COLOR_GRADING").is_ok() {
        add_tool(s, &ToolId::new("builtin.color_grading"));
        let wheel = |hue, sat, lum| ParamValue::Wheel(WheelVal { hue, sat, lum });
        set(s, param_path!("shadows"), wheel(215.0, 0.45, -0.15));
        set(s, param_path!("highlights"), wheel(38.0, 0.35, 0.1));
    }
    if let Ok(curve_pick) = std::env::var("PRISM_SNAP_CURVES") {
        add_tool(s, &ToolId::new("builtin.tone_curve"));
        let id = s.selected.expect("tone_curve selected");
        set(
            s,
            param_path!("master"),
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
            s.session.picks.select_curve(id, "", idx);
            if let Some(spec) = def.params.get(idx)
                && matches!(spec.kind, ParamKind::Curve { periodic: true, .. })
            {
                set(
                    s,
                    &ParamPath::key(&spec.key),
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
        s.session.picks.select_band(id, "bands", idx);
        set(s, &ParamPath::parse(&format!("bands.{idx}.hue")).unwrap(), ParamValue::Float(18.0));
        set(s, &ParamPath::parse(&format!("bands.{idx}.sat")).unwrap(), ParamValue::Float(32.0));
        set(s, &ParamPath::parse(&format!("bands.{idx}.lum")).unwrap(), ParamValue::Float(-12.0));
    }
    if let Ok(mode) = std::env::var("PRISM_SNAP_GEOMETRY") {
        add_tool(s, &ToolId::new("builtin.geometry"));
        let id = s.selected.expect("geometry selected");
        match mode.as_str() {
            "tilt" => {
                set(s, param_path!("geometry.constrain"), ParamValue::Bool(false));
                set(s, param_path!("geometry.vertical"), ParamValue::Float(10.0));
                set(s, param_path!("crop.straighten"), ParamValue::Float(12.0));
            }
            "guided" => {
                s.session.picks.open_tab(id, 1);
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
                write_guides(s, id, &guides, Progress::Completed);
                open_guided(s, id);
                select_guide(s, id, Some(0));
            }
            "geometry" => {
                set(s, param_path!("crop.straighten"), ParamValue::Float(6.0));
                set(s, param_path!("geometry.vertical"), ParamValue::Float(35.0));
                s.session.picks.open_tab(id, 1);
            }
            _ => {
                set(s, param_path!("crop.straighten"), ParamValue::Float(6.0));
                set(s, param_path!("crop.aspect"), ParamValue::Enum("free".into()));
                set(
                    s,
                    param_path!("crop.rect"),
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
    s.shown_crop_view = crop_view(s);
    let generation = s.generation.fetch_add(1, Ordering::SeqCst) + 1;
    s.session.jobs.settle.cancel();
    s.clear_render_busy();
    let p = render_preview(
        &eng,
        &s.preview_record().unwrap(),
        generation,
        Quality::Final,
        s.shown_crop_view,
        s.session.doc.drawn_version(),
    )
    .expect("render");
    s.set_preview(p.image);
    s.frame_px = p.frame_px;
    s.base_frame_px = p.frame_px;
    s.fit_preview_rev = s.session.doc.drawn_version();
    s.base_crop_view = s.shown_crop_view;
    s.base_rec = p.rec;
    s.has_preview = true;
    if masks_mode.is_some() {
        masks::scene_overlay(s);
    }
    if let PanelView::Tool(id) = panel_view(s)
        && let Some(rec) = s.session.doc.rec_with_pending(eng.registry())
        && let Some(inst) = s.find_instance(id).cloned()
        && let Some(def) = eng.registry().tool(inst.tool())
        && tool_has_curves(def)
    {
        let is_pending = s.session.doc.is_pending(id);
        let sig = tool_prefix_sig(rec, &inst);
        if let Ok(hist) = render_curve_histogram(&eng, rec, &inst, false, prism_core::render::NEVER_STALE) {
            let key = crate::state::ToolInputKey { session_id: s.session.id(), id, prefix_sig: sig };
            s.session.jobs.curve_histograms.keep(key, is_pending, hist);
        }
    }
    if std::env::var("PRISM_SNAP_INSTANCES").is_ok() {
        add_tool(s, &ToolId::new("builtin.tone"));
        set(s, param_path!("tone.contrast"), ParamValue::Float(18.0));
        add_tool(s, &ToolId::new("builtin.tone"));
        set(s, param_path!("tone.exposure"), ParamValue::Float(0.3));
    }
    if std::env::var("PRISM_SNAP_STACK").is_ok() {
        if std::env::var("PRISM_SNAP_COLOR_GRADING").is_err() {
            add_tool(s, &ToolId::new("builtin.color_grading"));
        }
        s.show_stack = true;
        if std::env::var("PRISM_SNAP_STACK_DRAG").is_ok()
            && let Some(rec) = s.session.doc.rec()
            && let Some(top_id) = rec.stack().last().map(StackEntry::id)
        {
            s.stack_drag = Some(StackDrag {
                row: DragRow::Entry(top_id),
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
        let scale = prism_core::RenderScale::new(pyramid.level_scale(level));
        let develop = prism_core::RenderScale::new(pyramid.proxy_scale_for(level));
        let visible_uv = s.zoom.visible_uv(aspect);
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, visible_uv);
        let rec = s.preview_record().unwrap();
        let protected = s.visible_tile_slots(tiles::TileNamespace::Edited);
        let job = tiles::TileBatchJob {
            eng: eng.clone(),
            ns: tiles::TileNamespace::Edited,
            edit_rev: s.session.doc.drawn_version(),
            generation,
            crop_view: s.shown_crop_view,
            frame_px: s.frame_px,
            level,
            tx0,
            tx1,
            ty0,
            ty1,
            scale,
            develop,
            binned: false,
            rec,
            session_id: s.session.id(),
            is_visible: true,
            is_coarse_pass: false,
            quality: Quality::Final,
            live: None,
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
                    s.session.doc.drawn_version(),
                    tp.image,
                    tp.uv,
                    tp.px_rect,
                    &protected,
                    s.base_crop_view,
                    s.base_frame_px,
                    s.session.doc.drawn_version(),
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
    s.stage_target = StageTarget::default();
}

pub fn scene_library(s: &mut State) {
    if let Ok(folder) = std::env::var("PRISM_SNAP_FOLDER") {
        library_ui::desk::scene(s, &folder);
    }
}
