//! The RAW panel: lens profiles, lens corrections and vignetting.

use super::*;

impl State {
    /// Imports the lens profile file `name` (lensfun XML) and applies it. Not an edit.
    pub(crate) fn add_lens_profile(&mut self, name: &str, bytes: &[u8]) {
        match self.app_data.add_lens_profile(name, bytes) {
            Ok(name) => {
                self.lens_profiles_changed();
                self.show_toast(format!("Imported lens profile {name}"), ToastKind::Info);
            }
            Err(e) => self.show_toast(
                format!("{name} is not a usable lens profile: {e}"),
                ToastKind::Error,
            ),
        }
    }

    /// Deletes the imported lens profile file `name`. Not an edit.
    pub(crate) fn remove_lens_profile(&mut self, name: &str) {
        match self.app_data.remove_lens_profile(name) {
            Ok(()) => self.lens_profiles_changed(),
            Err(e) => self.show_toast(format!("{name}: {e}"), ToastKind::Error),
        }
    }

    /// Hands the imported lens profiles to the engine and shows the photo with them: the
    /// same record now renders differently, like an edit that takes no undo step.
    pub(crate) fn lens_profiles_changed(&mut self) {
        let Some(eng) = self.engine.clone() else {
            return;
        };
        self.app_data.apply_lens_profiles(&eng);
        self.vignette_source.replace(None);
        self.lens_warp_available.replace(None);
        self.original_gen.fetch_add(1, Ordering::SeqCst);
        self.original_rendered.cancel();
        self.clear_original_busy();
        self.original_fit = None;
        self.original_raw = None;
        self.original_without = None;
        self.last_preview_render = None;
        self.curve_hist_failed = None;
        self.curve_histograms.clear();
        if self.rec.is_some() {
            self.edit_rev += 1;
            self.render(Quality::Final);
        }
    }
}

/// Opens or closes the RAW settings panel as its own tool-bar entry.
pub(crate) fn tap_raw(s: &mut State) {
    if pending_guides::hold(s, tap_raw) {
        return;
    }
    if s.rec.as_ref().is_some_and(|r| r.raw.is_some()) {
        let open = panel_view(s) != PanelView::Raw;
        close_panels(s);
        s.raw_open = open;
        s.lens_profiles_open = false;
    }
}

pub(crate) fn raw_panel(s: &State, eng: &Engine, rec: &EditRecord) -> Option<PanelParts> {
    let t = tok::theme(true);
    let raw = rec.raw.as_ref()?;
    if s.lens_profiles_open {
        return Some(lens_profiles_view(s));
    }
    let cfa = eng.source_cfa(rec)?;
    let mut r = row().w_full().gap(4.0).flex_wrap();
    for def in eng.demosaic_tools(&cfa) {
        let id = def.id.clone();
        let current = raw.demosaic.tool == def.id;
        r = r.child(
            pill_button(format!("demosaic-{}", def.id), &def.name, current).on_press(
                move |s: &mut State| {
                    let Some(eng) = s.engine.clone() else { return };
                    s.edit(Quality::Final, |rec| {
                        let _ = eng.set_demosaic(rec, &id);
                    });
                },
            ),
        );
    }
    let vignette = raw_vignette_row(s, eng, rec);
    let warp = raw_lens_warp_rows(s, eng, rec);
    let header = row()
        .key("raw-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            text("RAW · demosaic")
                .key("raw-header-title")
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0),
        );
    Some(PanelParts::new(
        header,
        col()
            .key("panel-raw")
            .w_full()
            .gap(4.0)
            .pt(4.0)
            .child(
                text(format!("{}×{} sensor pattern", cfa.width, cfa.height))
                    .font(type_::SECTION)
                    .color(t.text_secondary),
            )
            .child(r)
            .children(vignette)
            .children(warp)
            .child(lens_profiles_row(s)),
    ))
}

/// The RAW panel's entry to the imported lens profiles.
pub(crate) fn lens_profiles_row(s: &State) -> El {
    let t = tok::theme(true);
    let n = s.app_data.lens_profiles().len();
    let detail = match n {
        0 => "None imported".to_string(),
        1 => "1 file imported".to_string(),
        n => format!("{n} files imported"),
    };
    row()
        .key("raw-lens-profiles")
        .w_full()
        .h(STACK_ROW_H)
        .px(4.0)
        .gap(10.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(format!("Lens profiles, {detail}"))
        .child(icon(s, "ui:open", 20.0).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden()
                .child(text("Lens profiles").font(type_::BODY).color(t.text))
                .child(
                    text(detail)
                        .font(type_::LABEL)
                        .color(t.text_secondary)
                        .truncate(),
                ),
        )
        .on_press(|s: &mut State| s.lens_profiles_open = true)
}

/// The imported lens profile files (lensfun XML), each with a delete button, and adding one
/// through the system file picker. Shown in the RAW panel.
pub(crate) fn lens_profiles_view(s: &State) -> PanelParts {
    let t = tok::theme(true);
    let add = panel_button(s, "lens-profile-add".into(), "ui:add", "Add lens profile").on_press_tx(
        |_: &mut State, tx: &mut Tx| {
            let options = FileDialogOptions {
                title: "Add lens profile".into(),
                ..Default::default()
            }
            .filter("Lens profiles (lensfun XML)", &["xml"]);
            tx.pick_file(options, |s: &mut State, res, _tx: &mut Tx| match res {
                Ok(Some(handle)) => {
                    let too_large = handle
                        .path()
                        .and_then(|p| std::fs::metadata(p).ok())
                        .is_some_and(|m| m.len() > app_data::MAX_PROFILE_BYTES as u64);
                    if too_large {
                        s.show_toast(
                            format!(
                                "{} is not a usable lens profile: the file is too large for a lens profile",
                                handle.name()
                            ),
                            ToastKind::Error,
                        );
                    } else {
                        match handle.reader().and_then(app_data::read_capped) {
                            Ok(bytes) => s.add_lens_profile(handle.name(), &bytes),
                            Err(e) => s.show_toast(format!("Read failed: {e}"), ToastKind::Error),
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => s.show_toast(format!("Picker failed: {e}"), ToastKind::Error),
            });
        },
    );
    let header = row()
        .key("lens-profiles-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            panel_button(
                s,
                "lens-profiles-back".into(),
                "ui:back",
                "Back to RAW settings",
            )
            .on_press(|s: &mut State| s.lens_profiles_open = false),
        )
        .child(
            text("Lens profiles")
                .key("lens-profiles-title")
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .px(4.0)
                .truncate()
                .role("heading"),
        )
        .child(add);
    let mut list = col()
        .key("panel-lens-profiles")
        .w_full()
        .gap(STACK_ROW_GAP)
        .pt(STACK_ROW_GAP);
    let files = s.app_data.lens_profiles();
    if files.is_empty() {
        list = list.child(
            text("Add lensfun XML files to correct lenses the built-in profiles don't know. They take priority over the built-in ones.")
                .key("lens-profiles-empty")
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    for (i, f) in files.iter().enumerate() {
        let detail = match &f.profiles {
            Ok(db) => match db.lenses.len() {
                1 => "1 lens calibration".to_string(),
                n => format!("{n} lens calibrations"),
            },
            Err(e) => format!("Not loaded: {e}"),
        };
        let name = f.name.clone();
        list = list.child(
            entry_row(format!("lens-profile-{i}"), false)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .justify_center()
                        .role("group")
                        .label(format!("{}, {detail}", f.name))
                        .child(entry_name(f.name.clone(), f.profiles.is_ok()).a11y_hidden())
                        .child(
                            text(detail)
                                .font(type_::LABEL)
                                .color(t.text_secondary)
                                .pl(4.0)
                                .truncate()
                                .a11y_hidden(),
                        ),
                )
                .child(
                    entry_button(
                        s,
                        format!("lens-profile-delete-{i}"),
                        "ui:remove",
                        &format!("Delete {}", f.name),
                    )
                    .on_press(move |s: &mut State| s.remove_lens_profile(&name)),
                ),
        );
    }
    PanelParts::new(header, list)
}

/// The raw block's automatic lens corrections tool: vignetting, distortion and chromatic
/// aberration, each with its own switch.
pub(crate) const VIGNETTE_CORRECTION: &str = "builtin.raw.vignette";

/// Lens Corrections' switches (param keys), in the RAW panel's order.
pub(crate) const LENS_SWITCHES: [&str; 3] = ["vignetting", "distortion", "chromatic_aberration"];

/// Whether Lens Corrections' `key` switch is on in `rec`: the tool is in the raw block and
/// the switch is set there.
pub(crate) fn lens_switch_on(rec: &EditRecord, key: &str) -> bool {
    rec.raw.as_ref().is_some_and(|r| {
        r.tools
            .iter()
            .find(|t| t.tool.0 == VIGNETTE_CORRECTION)
            .is_some_and(|t| t.params.get::<bool>(key).unwrap_or(true))
    })
}

/// Flips Lens Corrections' `key` switch as one edit. The tool is in the raw block exactly
/// while one of its switches is on (Distortion and Chromatic aberration count only when the
/// file has that data): turning a switch on without it adds it with only that switch on,
/// turning the last one off removes it (so a photo without corrections has no instance, as
/// before the switches existed).
///
/// Distortion moves the corrected frame's valid area, so when the file has distortion data
/// a constrained Geometry is fitted again in the same edit (never zoomed out: see
/// [`refit_constrained_geometry`]). Chromatic aberration only moves red and blue, which
/// never leaves blank pixels, and other switches change nothing Geometry covers. This lives
/// here rather than in a tool callback: `on_change` sees only its own instance, and no hook
/// runs when the raw block changes.
pub(crate) fn toggle_lens_switch(s: &mut State, key: &'static str) {
    let Some(eng) = s.engine.clone() else { return };
    let available = s
        .rec
        .as_ref()
        .map(|rec| lens_warp_available(s, &eng, rec))
        .unwrap_or_default();
    let refits = key == "distortion" && available[0];
    // A switch counts as on only when it does something: Distortion and Chromatic
    // aberration show off on a file without that data.
    let shown_on = move |p: &prism_core::Params, i: usize, k: &str| {
        p.get::<bool>(k).unwrap_or(true) && (i == 0 || available[i - 1])
    };
    let Some(def) = eng
        .registry()
        .tool(&ToolId::new(VIGNETTE_CORRECTION))
        .cloned()
    else {
        return;
    };
    s.edit(Quality::Final, |rec| {
        let on = lens_switch_on(rec, key);
        let fresh = rec.instance(&def);
        let Some(raw) = rec.raw.as_mut() else { return };
        match raw.tools.iter().position(|t| t.tool == def.id) {
            Some(i) => {
                raw.tools[i].params.set(key, !on);
                let p = &raw.tools[i].params;
                if LENS_SWITCHES
                    .iter()
                    .enumerate()
                    .all(|(i, k)| !shown_on(p, i, k))
                {
                    raw.tools.remove(i);
                }
            }
            None => {
                let mut inst = fresh;
                for k in LENS_SWITCHES {
                    inst.params.set(k, k == key);
                }
                raw.tools.push(inst);
            }
        }
        if refits {
            refit_constrained_geometry(&eng, rec);
        }
    });
}

/// Which of distortion and chromatic aberration the open photo's file carries: asks the
/// engine which warp a raw block with only that switch on would apply, as the context of
/// an untouched Geometry right after it (the first stack tool sees the developed frame;
/// raw block tools see the captured photo and carry no warp).
pub(crate) fn lens_warp_available(s: &State, eng: &Engine, rec: &EditRecord) -> [bool; 2] {
    if let Some((src, found)) = s.lens_warp_available.borrow().as_ref()
        && *src == rec.source
    {
        return *found;
    }
    let found = (|| {
        let raw = rec.raw.as_ref()?;
        let def = eng.registry().tool(&ToolId::new(VIGNETTE_CORRECTION))?;
        let geometry = eng.registry().tool(&ToolId::new("builtin.geometry"))?;
        Some([1, 2].map(|on| {
            let mut probe = EditRecord::new(rec.source.clone());
            let mut inst = probe.instance(def);
            for (i, k) in LENS_SWITCHES.iter().enumerate() {
                inst.params.set(k, i == on);
            }
            probe.raw = Some(RawBlock {
                demosaic: raw.demosaic.clone(),
                tools: vec![inst],
            });
            let first = probe.instance(geometry);
            let id = first.id;
            probe.stack.push(StackEntry::Tool(first));
            eng.tool_ctx(&probe, id)
                .is_ok_and(|c| c.lens_warp.is_some())
        }))
    })()
    .unwrap_or_default();
    s.lens_warp_available
        .replace(Some((rec.source.clone(), found)));
    found
}

/// The Distortion and Chromatic aberration switches; each says whether the file carries
/// that correction. Without it the switch shows off and cannot be pressed.
pub(crate) fn raw_lens_warp_rows(s: &State, eng: &Engine, rec: &EditRecord) -> Vec<El> {
    if rec.raw.is_none() {
        return vec![];
    }
    let available = lens_warp_available(s, eng, rec);
    [
        ("raw-distortion", "Distortion", "distortion", available[0]),
        (
            "raw-chromatic-aberration",
            "Chromatic aberration",
            "chromatic_aberration",
            available[1],
        ),
    ]
    .into_iter()
    .map(|(el_key, label, key, found)| {
        let detail = if found {
            "Camera data"
        } else {
            "Not in this file"
        };
        let row = widgets::switch_row(
            el_key.into(),
            label,
            found && lens_switch_on(rec, key),
            !found,
            Some(detail),
        );
        if found {
            row.on_press(move |s: &mut State| toggle_lens_switch(s, key))
        } else {
            row
        }
    })
    .collect()
}

/// The Vignetting switch; its description is the tool's status line (its `status` hook),
/// which says where the correction comes from. New raw photos start with it on
/// ([`DEFAULT_RAW_TOOLS`]).
pub(crate) fn raw_vignette_row(s: &State, eng: &Engine, rec: &EditRecord) -> Option<El> {
    let raw = rec.raw.as_ref()?;
    let def = eng.registry().tool(&ToolId::new(VIGNETTE_CORRECTION))?;
    let inst = raw.tools.iter().find(|t| t.tool == def.id);
    let on = lens_switch_on(rec, "vignetting");
    let cached = s
        .vignette_source
        .borrow()
        .as_ref()
        .filter(|(src, _, _)| *src == rec.source)
        .map(|(_, rev, text)| (*rev, text.clone()));
    let source = match cached {
        Some((rev, text)) if rev == s.edit_rev => text,
        _ => {
            let status = def.callbacks.status.as_ref()?;
            // Every raw instance sees the same source metadata; the demosaic always exists.
            let ctx = eng.tool_ctx(rec, raw.demosaic.id).ok()?;
            // Without an instance every switch is off.
            let params = match inst {
                Some(i) => i.params.clone(),
                None => (LENS_SWITCHES.iter()).fold(def.default_params(), |p, k| p.with(k, false)),
            };
            // Cache-only: `None` until a render of this edit has computed the probe.
            let probe = inst.and_then(|i| eng.frame_probe_value(rec, i.id).ok().flatten());
            match status(&params, &ctx, probe.as_deref()) {
                Some(text) => {
                    s.vignette_source
                        .replace(Some((rec.source.clone(), s.edit_rev, text.clone())));
                    text
                }
                // Nothing to say until the probe is computed: show the last known status
                // and ask again on the next frame.
                None if probe.is_none() => cached.map_or_else(|| "…".to_string(), |(_, text)| text),
                None => String::new(),
            }
        }
    };
    Some(
        widgets::switch_row(
            "raw-vignette".into(),
            "Vignetting",
            on,
            false,
            (!source.is_empty()).then_some(source.as_str()),
        )
        .on_press(|s: &mut State| toggle_lens_switch(s, "vignetting")),
    )
}
