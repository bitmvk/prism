use super::*;
use crate::geometry::StagePt;
use crate::geometry::StageSize;
use prism_core::params::{HueZones, HueZonesShape};

pub fn scene_photo(s: &mut State) {
    let Ok(path) = std::env::var("PRISM_SNAP_FILE") else {
        return;
    };
    let Some(eng) = s.engine.cloned() else {
        s.scene_pending = Some(scene_photo);
        return;
    };
    let bytes = std::fs::read(&path).expect("PRISM_SNAP_FILE readable");
    let name = std::path::Path::new(&path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let opening = s
        .opening
        .insert(crate::session::Opening::new(&s.wake, None));
    let o =
        open_photo_here(&eng, &opening.life(), FileHandle::from_bytes(name, bytes)).expect("open");
    s.land_an_open(o);
    s.lib.show(library_ui::Screen::Editor);
    let set = |s: &mut State, path: &ParamPath, v: ParamValue| {
        if let Some(id) = s.open_committed_tool() {
            s.apply_outside_undo_rendering_only_what_it_redrew(|rec| {
                crate::choose_in_record(&eng, rec, id, path, v)
            })
            .expect("an open photo")
            .expect("scene value");
        }
    };
    if std::env::var("PRISM_SNAP_TONE").is_ok() {
        add_tool(s, &ToolId::new("bitmvk.white_balance"));
        set(s, param_path!("temperature"), ParamValue::Float(6850.0));
        add_tool(s, &ToolId::new("bitmvk.tone"));
        set(s, param_path!("tone.exposure"), ParamValue::Float(0.35));
        set(s, param_path!("tone.contrast"), ParamValue::Float(22.0));
        set(s, param_path!("tone.highlights"), ParamValue::Float(-30.0));
        set(s, param_path!("tone.shadows"), ParamValue::Float(25.0));
        add_tool(s, &ToolId::new("bitmvk.presence"));
        set(s, param_path!("presence.vibrance"), ParamValue::Float(20.0));
        set(s, param_path!("presence.texture"), ParamValue::Float(25.0));
        set(s, param_path!("presence.clarity"), ParamValue::Float(15.0));
        set(s, param_path!("presence.dehaze"), ParamValue::Float(30.0));
    } else {
        add_tool(s, &ToolId::new("bitmvk.vignette"));
        add_tool(s, &ToolId::new("bitmvk.tone"));
        set(s, param_path!("tone.exposure"), ParamValue::Float(0.45));
    }
    if std::env::var("PRISM_SNAP_COLOR_GRADING").is_ok() {
        add_tool(s, &ToolId::new("bitmvk.color_grading"));
        let wheel = |hue, sat, lum| ParamValue::Wheel(WheelVal { hue, sat, lum });
        set(s, param_path!("shadows"), wheel(215.0, 0.45, -0.15));
        set(s, param_path!("highlights"), wheel(38.0, 0.35, 0.1));
        if let Ok(harmony) = std::env::var("PRISM_SNAP_HARMONY") {
            let harmony = ParamValue::Enum(prism_core::params::OptionKey::new(&harmony));
            set(s, param_path!("harmony"), harmony);
        }
        if let Ok(picked) = std::env::var("PRISM_SNAP_WHEEL") {
            let id = s.open_committed_tool().expect("color grading selected");
            match picked.parse::<usize>() {
                Ok(wheel) => s.session.picks.select_wheel(id, "", wheel),
                Err(_) => s.session.picks.toggle_tone_ranges(id),
            }
        }
        if std::env::var("PRISM_SNAP_OPTIONS").is_ok() {
            let id = s.open_committed_tool().expect("color grading selected");
            crate::option_dropdown::open(s, id, param_path!("harmony"), "Harmony");
        }
    }
    if let Ok(shape) = std::env::var("PRISM_SNAP_COLOR_HARMONY") {
        add_tool(s, &ToolId::new("bitmvk.color_harmony"));
        let shape = HueZonesShape::from_key(&shape).expect("a shape of hue zones");
        let zones = HueZones { shape, angle: 35.0 };
        set(s, param_path!("zones"), ParamValue::HueZones(zones));
    }
    if let Ok(curve_pick) = std::env::var("PRISM_SNAP_CURVES") {
        add_tool(s, &ToolId::new("bitmvk.tone_curve"));
        let id = s.open_committed_tool().expect("tone_curve selected");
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
        if let Some(def) = eng.registry().tool(&ToolId::new("bitmvk.tone_curve")) {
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
    if let Ok(shown) = std::env::var("PRISM_SNAP_HSL") {
        add_tool(s, &ToolId::new("bitmvk.hsl"));
        let id = s.open_committed_tool().expect("hsl selected");
        let picks_again = shown.starts_with("pick-again");
        let hues = (shown.strip_prefix("pick-again")).or_else(|| shown.strip_prefix("pick"));
        match hues {
            Some(hues) => {
                let hues: Vec<f32> = hues.split(',').filter_map(|h| h.parse().ok()).collect();
                crate::color_pick::scene(s, id, &hues, picks_again);
            }
            None => {
                let band = shown.parse::<usize>().unwrap_or(1);
                s.session.picks.select_band(id, "bands", band);
                for (field, v) in [("hue", 18.0), ("sat", 32.0), ("lum", -12.0)] {
                    let path = ParamPath::parse(&format!("bands.{band}.{field}")).unwrap();
                    set(s, &path, ParamValue::Float(v));
                }
            }
        }
    }
    if let Ok(mode) = std::env::var("PRISM_SNAP_GEOMETRY") {
        add_tool(s, &ToolId::new("bitmvk.geometry"));
        let id = s.open_committed_tool().expect("geometry selected");
        match mode.as_str() {
            "tilt" => {
                set(
                    s,
                    param_path!("geometry.constrain"),
                    ParamValue::Bool(false),
                );
                set(s, param_path!("geometry.vertical"), ParamValue::Float(10.0));
                set(s, param_path!("crop.straighten"), ParamValue::Float(12.0));
            }
            "perspective" => {
                set(
                    s,
                    param_path!("crop.aspect"),
                    ParamValue::Enum("perspective".into()),
                );
                let corners = [(0.15, 0.0), (0.9, 0.12), (1.0, 1.0), (0.0, 0.85)];
                let corners = prism_core::tool::PerspectiveCrop::CORNER_FIELDS
                    .into_iter()
                    .map(String::from)
                    .zip(corners.map(|(x, y)| ParamValue::Point(Pt::new(x, y))))
                    .collect();
                set(s, param_path!("crop.corners"), ParamValue::Struct(corners));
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
                set(
                    s,
                    param_path!("crop.aspect"),
                    ParamValue::Enum("free".into()),
                );
                set(
                    s,
                    param_path!("crop.rect"),
                    ParamValue::Rect(Rect::new(Pt::new(0.12, 0.1), Pt::new(0.78, 0.55))),
                );
            }
        }
    }
    if let Ok(names) = std::env::var("PRISM_SNAP_FRAMING") {
        s.settings.framing_lines_shown = true;
        s.settings.framing_lines = (framing::FramingLine::ALL.into_iter())
            .filter(|line| names.contains(&format!("{line:?}")))
            .collect();
        if names.contains("menu") {
            s.framing_menu = s.open_committed_tool();
        }
    }
    if let Ok(folder) = std::env::var("PRISM_SNAP_LUTS") {
        crate::luts::scene(s, std::path::Path::new(&folder));
    }
    if let Ok(mode) = std::env::var("PRISM_SNAP_PRESETS") {
        crate::presets::scene(s, &mode);
    }
    if std::env::var("PRISM_SNAP_SNAPSHOTS").is_ok() {
        crate::snapshots::scene(s);
    }
    if let Ok(tool) = std::env::var("PRISM_SNAP_TOOL") {
        add_tool(s, &ToolId::new(&tool));
    }
    let masks_mode = std::env::var("PRISM_SNAP_MASKS").ok();
    if let Some(mode) = &masks_mode {
        masks::scene(s, mode);
    }
    if std::env::var("PRISM_SNAP_EYEDROPPER").is_ok() {
        tap_tool(s, &ToolId::new("bitmvk.white_balance"));
        eyedropper::scene(s);
    }
    s.session.shown.fit.ask_for(crop_view(s));
    let ticket = s.preview_asks.supersede();
    s.clear_render_busy();
    let p = render_preview(
        &eng,
        &s.preview_record().unwrap(),
        ticket.0,
        Quality::Final,
        s.session.shown.fit.asked_crop_view(),
        s.session.doc.drawn_version(),
    )
    .expect("render");
    s.set_preview(p.image);
    s.session.shown.frame_px = p.frame_px;
    s.session.shown.base_frame_px = p.frame_px;
    s.session.shown.fit_long_edge = p.fit_long_edge;
    s.session
        .shown
        .fit
        .shows_the_final_of(s.session.doc.drawn_version());
    let asked = s.session.shown.fit.asked_crop_view();
    s.session.shown.fit.landed(asked, p.rec);
    s.has_preview = true;
    if std::env::var("PRISM_SNAP_INSTANCES").is_ok() {
        add_tool(s, &ToolId::new("bitmvk.tone"));
        set(s, param_path!("tone.contrast"), ParamValue::Float(18.0));
        add_tool(s, &ToolId::new("bitmvk.tone"));
        set(s, param_path!("tone.exposure"), ParamValue::Float(0.3));
    }
    if let Some(page) = std::env::var("PRISM_SNAP_SETTINGS")
        .ok()
        .and_then(|id| crate::settings_ui::page_called(&id))
    {
        crate::settings_ui::open_at(s, page);
    }
    if let Ok(range) = std::env::var("PRISM_SNAP_EXPORT") {
        if range == "hdr" {
            crate::dynamic_range::set(s, prism_core::DynamicRange::Hdr);
        }
        s.open_export_panel();
    }
    if std::env::var("PRISM_SNAP_SAVE_MENU").is_ok() {
        crate::save_menu::open(s);
    }
    if std::env::var("PRISM_SNAP_LUT_PAGE").is_ok() {
        crate::luts::scene_of_a_lut_page(s);
    }
    if let Ok(folder) = std::env::var("PRISM_SNAP_LUT_IMPORT") {
        crate::luts::scene_of_an_import(s, std::path::Path::new(&folder));
    }
    if std::env::var("PRISM_SNAP_STACK").is_ok() {
        if std::env::var("PRISM_SNAP_COLOR_GRADING").is_err() {
            add_tool(s, &ToolId::new("bitmvk.color_grading"));
        }
        s.open_panel(crate::EditorPanel::Stack);
        if std::env::var("PRISM_SNAP_STACK_DRAG").is_ok()
            && let Some(rec) = s.session.doc.rec()
            && let Some(top_id) = rec.stack().last().map(StackEntry::id)
        {
            s.session.drags.stack = Some(StackDrag {
                row: DragRow::Entry(top_id),
                from_display: 0,
                to_display: 1,
                dy: STACK_ROW_PITCH * 0.55,
                pitch: STACK_ROW_PITCH,
                cross: None,
                finger: Default::default(),
            });
        }
    }
    if let Ok(zstr) = std::env::var("PRISM_SNAP_ZOOM")
        && let Ok(z) = zstr.parse::<f32>()
        && z > 1.0
    {
        s.close_panels();
        s.geometry.sync_layout(
            StageSize::new(370.0, 680.0),
            2.0,
            crate::geometry::StageInsets::NONE,
        );
        let (aspect, frame_px) = (s.preview_aspect(), s.session.shown.frame_px);
        s.change_view(crate::session::view::How::SettledWithoutRendering, |zoom| {
            zoom.zoom_at(z, StagePt::new(185.0, 340.0), aspect, frame_px)
        });
        let pyramid = tiles::Pyramid::new(s.session.shown.frame_px);
        let level = pyramid.target_level(s.zoom().displayed_width_px(aspect));
        let scale = prism_core::RenderScale::new(pyramid.level_scale(level));
        let develop = pyramid.develop_scale(level, s.fit_room());
        let visible_uv = s.zoom().visible_uv(aspect);
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, visible_uv);
        let rec = s.preview_record().unwrap();
        let on_screen = s.on_screen_tiles(tiles::TileNamespace::Edited);
        let job = tiles::TileBatchJob {
            eng: eng.clone(),
            grid: tiles::TileGrid {
                namespace: tiles::TileNamespace::Edited,
                crop: s.session.shown.fit.asked_crop_view(),
                frame_px: s.session.shown.frame_px,
                level,
            },
            version: s.session.doc.drawn_version(),
            generation: ticket.0,
            tx0,
            tx1,
            ty0,
            ty1,
            scale,
            develop,
            binned: false,
            rec,
            session_id: s.session.id(),
            life: s.session.life(),
            is_visible: true,
            is_coarse_pass: false,
            quality: Quality::Final,
            live: None,
        };
        if let Ok(batch) = tiles::render_tile_batch(&eng, &job) {
            for tp in batch.tiles {
                s.session.rendered.tiles.insert(
                    tp.at.tile,
                    s.session.doc.drawn_version(),
                    tp.image,
                    tp.uv,
                    &on_screen,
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
        s.toast_what_happened(msg, kind);
    }
    if std::env::var("PRISM_SNAP_PANEL_BOTTOM").is_ok() {
        s.snap_panel_bottom = true;
    }
    s.session.stage.target = StageTarget::default();
}

pub fn scene_library(s: &mut State) {
    if let Ok(folder) = std::env::var("PRISM_SNAP_FOLDER") {
        library_ui::desk::scan::scene(s, &folder);
    }
}
