use super::*;
use crate::UiIcon;
use crate::{ButtonFeel, IntoButton};
use prism_core::tool::Caller;

impl State {
    pub(crate) fn add_lens_profile(&mut self, name: &str, bytes: &[u8]) {
        match self.app_data.add_lens_profile(name, bytes) {
            Ok(name) => {
                self.lens_profiles_changed();
                self.toast_what_happened(format!("Imported lens profile {name}"), ToastKind::Info);
            }
            Err(e) => self.toast_what_happened(
                format!("{name} is not a usable lens profile: {e}"),
                ToastKind::Error,
            ),
        }
    }

    pub(crate) fn remove_lens_profile(&mut self, name: &str) {
        match self.app_data.remove_lens_profile(name) {
            Ok(()) => self.lens_profiles_changed(),
            Err(e) => self.toast_what_happened(format!("{name}: {e}"), ToastKind::Error),
        }
    }

    pub(crate) fn lens_profiles_changed(&mut self) {
        let Some(eng) = self.engine.cloned() else {
            return;
        };
        let seen = self.session.doc.rec().map(|rec| {
            crate::follow_context::ContextsSeen::before_the_host_changes(&eng, Caller::Gesture, rec)
        });
        self.change_the_engines_host_data(
            |s, eng, key| s.app_data.apply_lens_profiles(eng, key),
            |s| {
                if let Some(seen) = seen {
                    s.follow_the_changed_host_before_the_engine_redraws(&seen);
                }
                s.session.original.forget();
                s.session.jobs.original_rendered.cancel();
            },
        );
    }
}

pub(crate) fn tap_raw(s: &mut State) {
    if pending_guides::defer_until_settled(s, tap_raw) {
        return;
    }
    if s.session.doc.rec().is_some_and(|r| r.raw().is_some()) {
        match panel_view(s) {
            PanelView::Raw => s.close_panels(),
            _ => s.open_panel(EditorPanel::Raw {
                lens_profiles: false,
            }),
        }
    }
}

pub(crate) fn raw_panel(
    s: &State,
    eng: &Engine,
    rec: &EditRecord,
    k: &Kit,
    width: f32,
    scale: f32,
) -> Option<PanelParts> {
    let t = tok::theme(true);
    let raw = rec.raw()?;
    if s.panel()
        == (EditorPanel::Raw {
            lens_profiles: true,
        })
    {
        return Some(lens_profiles_view(s));
    }
    let cfa = eng.source_cfa(rec);
    let mut r = row().w_full().gap(4.0).flex_wrap();
    for def in cfa.iter().flat_map(|cfa| eng.demosaic_tools(cfa)) {
        let id = def.id.clone();
        let current = raw.demosaic.tool() == &def.id;
        r = r.child(
            pill_button(format!("demosaic-{}", def.id), &def.name, current).on_press(
                move |s: &mut State| {
                    set_demosaic(s, &id);
                },
            ),
        );
    }
    let noise_reduction = raw_noise_reduction_controls(s, eng, rec, k, width, scale);
    let vignette = raw_vignette_row(s, rec);
    let warp = raw_lens_warp_rows(s, rec);
    let header = row()
        .key(crate::raw_panel::keys::RAW_HEADER)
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
            .children(cfa.map(|cfa| {
                text(format!("{}×{} sensor pattern", cfa.width, cfa.height))
                    .font(type_::SECTION)
                    .color(t.text_secondary)
            }))
            .child(r)
            .children(noise_reduction)
            .children(vignette)
            .children(warp)
            .child(lens_profiles_row(s)),
    ))
}

pub(crate) fn how_many_lens_profiles(s: &State) -> String {
    match s.app_data.lens_profiles().len() {
        0 => "None imported".to_string(),
        1 => "1 file imported".to_string(),
        n => format!("{n} files imported"),
    }
}

pub(crate) fn lens_profiles_row(s: &State) -> El {
    let t = tok::theme(true);
    let detail = how_many_lens_profiles(s);
    row()
        .w_full()
        .h(STACK_ROW_H)
        .px(4.0)
        .gap(10.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .into_button(
            crate::raw_panel::keys::RAW_LENS_PROFILES,
            format!("Lens profiles, {detail}"),
            ButtonFeel::Plain,
        )
        .el()
        .child(icon(s, UiIcon::Open, 20.0).a11y_hidden())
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
        .on_press(|s: &mut State| s.show_lens_profiles(true))
}

pub(crate) const NO_LENS_PROFILES: &str = "Add lensfun XML files to correct lenses the built-in profiles don't know. They take priority over the built-in ones.";

pub(crate) fn what_it_calibrates(file: &app_data::LensProfileFile) -> String {
    match &file.profiles {
        Ok(db) => match db.lenses.len() {
            1 => "1 lens calibration".to_string(),
            n => format!("{n} lens calibrations"),
        },
        Err(e) => format!("Not loaded: {e}"),
    }
}

pub(crate) fn pick_a_lens_profile(_: &mut State, tx: &mut Tx) {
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
                s.toast_what_happened(
                    format!(
                        "{} is not a usable lens profile: the file is too large for a lens profile",
                        handle.name()
                    ),
                    ToastKind::Error,
                );
            } else {
                match handle.reader().and_then(app_data::read_capped) {
                    Ok(bytes) => s.add_lens_profile(handle.name(), &bytes),
                    Err(e) => s.toast_what_happened(format!("Read failed: {e}"), ToastKind::Error),
                }
            }
        }
        Ok(None) => {}
        Err(e) => s.toast_what_happened(format!("Picker failed: {e}"), ToastKind::Error),
    });
}

pub(crate) fn lens_profiles_view(s: &State) -> PanelParts {
    let t = tok::theme(true);
    let add = panel_button(
        s,
        crate::raw_panel::keys::ADD_LENS_PROFILE.into(),
        UiIcon::Add,
        "Add lens profile",
    )
    .on_press(pick_a_lens_profile);
    let header = row()
        .key(crate::raw_panel::keys::LENS_PROFILES_HEADER)
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            panel_button(
                s,
                "lens-profiles-back".into(),
                UiIcon::Back,
                "Back to RAW settings",
            )
            .on_press(|s: &mut State| s.show_lens_profiles(false)),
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
            text(NO_LENS_PROFILES)
                .key(crate::raw_panel::keys::LENS_PROFILES_EMPTY)
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    for (i, f) in files.iter().enumerate() {
        let detail = what_it_calibrates(f);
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
                        crate::raw_panel::keys::delete_lens_profile(i),
                        UiIcon::Remove,
                        &format!("Delete {}", f.name),
                    )
                    .on_press(move |s: &mut State| s.remove_lens_profile(&name)),
                ),
        );
    }
    PanelParts::new(header, list)
}

pub(crate) const VIGNETTE_CORRECTION: &str = "bitmvk.raw.vignette";

pub(crate) const RAW_NOISE_REDUCTION: &str = "bitmvk.raw.noise_reduction";

pub(crate) fn raw_noise_reduction_controls(
    s: &State,
    eng: &Engine,
    rec: &EditRecord,
    k: &Kit,
    width: f32,
    scale: f32,
) -> Option<El> {
    let def = eng.registry().tool(&ToolId::new(RAW_NOISE_REDUCTION))?;
    let inst = rec.raw()?.tools.iter().find(|t| t.tool() == &def.id)?;
    let ctl = crate::tool_panel::Ctl::new(k, inst.id(), width, scale, s);
    let controls = def.params.iter().filter(|spec| !spec.hidden).map(|spec| {
        let path = ParamPath::key(&spec.key);
        ctl.value(&crate::tool_panel::ParamItem::of_spec(
            spec,
            inst.params().at(&path),
            path,
        ))
    });
    Some(
        col()
            .key(crate::raw_panel::keys::RAW_NOISE_REDUCTION)
            .w_full()
            .children(controls),
    )
}

pub(crate) const LENS_SWITCHES: [&str; 3] = ["vignetting", "distortion", "chromatic_aberration"];

pub(crate) fn lens_switch_on(rec: &EditRecord, key: &str) -> bool {
    rec.raw().is_some_and(|r| {
        r.tools
            .iter()
            .find(|t| t.tool().0 == VIGNETTE_CORRECTION)
            .is_some_and(|t| {
                t.params()
                    .at_as::<bool>(&prism_core::ParamPath::key(key))
                    .unwrap_or(true)
            })
    })
}

pub(crate) fn toggle_lens_switch(s: &mut State, key: &'static str) {
    let Some(eng) = s.engine.cloned() else { return };
    let available = s
        .session
        .doc
        .rec()
        .map(|rec| lens_warp_available(s, rec))
        .unwrap_or_default();
    let Some(def) = eng
        .registry()
        .tool(&ToolId::new(VIGNETTE_CORRECTION))
        .cloned()
    else {
        return;
    };
    let Some(mut next) = s.session.doc.rec().cloned() else {
        return;
    };
    match next.edit(eng.registry(), |next| {
        switch_lens_correction(&eng, &def, next, key, available)
    }) {
        Ok(()) => {
            s.apply(Change::COMPLETED, |rec| rec.commit(next));
        }
        Err(refused) => report_refused_choice(s, &def, &refused, Progress::Completed),
    }
}

pub(crate) fn set_demosaic(s: &mut State, tool: &ToolId) -> bool {
    let (Some(eng), Some(mut candidate)) = (s.engine.cloned(), s.session.doc.rec().cloned()) else {
        return false;
    };
    let fits = eng.set_demosaic(&mut candidate, tool).is_ok();
    if fits {
        s.apply(Change::COMPLETED, |rec| rec.commit(candidate));
    }
    fits
}

fn switch_lens_correction(
    eng: &Engine,
    def: &ToolDef,
    rec: &mut RecordEdit<'_>,
    key: &str,
    available: [bool; 2],
) -> Result<(), ChoiceRefused> {
    let shown_on = |p: &Params, i: usize, k: &str| {
        p.at_as::<bool>(&ParamPath::key(k)).unwrap_or(true) && (i == 0 || available[i - 1])
    };
    let on = lens_switch_on(rec, key);
    let Some(raw) = rec.raw() else { return Ok(()) };
    match raw
        .tools
        .iter()
        .find(|t| t.tool() == &def.id)
        .map(|t| t.id())
    {
        Some(id) => {
            choose_lens_switch(eng, rec, id, key, !on)?;
            let raw = rec.raw_mut().expect("checked above");
            let i = (raw.tools.iter().position(|t| t.id() == id))
                .expect("set_param keeps the instance");
            let p = raw.tools[i].params();
            if LENS_SWITCHES
                .iter()
                .enumerate()
                .all(|(i, k)| !shown_on(p, i, k))
            {
                raw.tools.remove(i);
            }
        }
        None => {
            let fresh = rec.instance(def);
            let id = fresh.id();
            rec.raw_mut().expect("checked above").tools.push(fresh);
            for k in LENS_SWITCHES {
                choose_lens_switch(eng, rec, id, k, k == key)?;
            }
        }
    }
    Ok(())
}

fn choose_lens_switch(
    eng: &Engine,
    rec: &mut RecordEdit<'_>,
    id: InstanceId,
    key: &str,
    on: bool,
) -> Result<(), ChoiceRefused> {
    choose_in_record(eng, rec, id, &ParamPath::key(key), ParamValue::Bool(on))
}

fn switch(def: &ToolDef, params: &mut Params, key: &str, on: bool) {
    def.params
        .write_computed_value(params, &ParamPath::key(key), ParamValue::Bool(on))
        .expect("lens corrections are switched by bool params");
}

pub(crate) fn lens_warp_available(s: &State, rec: &EditRecord) -> [bool; 2] {
    let Some(crate::state::EngineAtEpoch { eng, epoch }) = s.engine.with_epoch() else {
        return [false; 2];
    };
    if let Some((src, at, found)) = s.lens_warp_available.borrow().as_ref()
        && src == rec.source()
        && *at == epoch
    {
        return *found;
    }
    let found = (|| {
        let raw = rec.raw()?;
        let def = eng.registry().tool(&ToolId::new(VIGNETTE_CORRECTION))?;
        let a_cropping_tool = eng
            .registry()
            .tools()
            .find(|t| t.crop_controls().is_some())?;
        let demosaic_def = eng.registry().tool(raw.demosaic.tool())?;
        Some([1, 2].map(|on| {
            let mut scratch = EditRecord::new(rec.source().clone());
            let fresh = scratch.instance(demosaic_def);
            let demosaic = fresh
                .with_params(demosaic_def, raw.demosaic.params().clone())
                .unwrap_or(fresh);
            let mut inst = scratch.instance(def);
            for (i, k) in LENS_SWITCHES.iter().enumerate() {
                inst.write_param(def, &ParamPath::key(k), i == on)
                    .expect("lens corrections are switched by bool params");
            }
            let id = scratch.edit(eng.registry(), |scratch| {
                scratch.set_raw(Some(RawBlock {
                    demosaic,
                    tools: vec![inst],
                }));
                let first = scratch.instance(a_cropping_tool);
                let id = first.id();
                scratch.push(Place::Stack, StackEntry::Tool(first));
                id
            });
            eng.tool_ctx(Caller::Gesture, &scratch, id)
                .is_ok_and(|c| c.lens_warp.is_some())
        }))
    })()
    .unwrap_or_default();
    s.lens_warp_available
        .replace(Some((rec.source().clone(), epoch, found)));
    found
}

pub(crate) fn raw_lens_warp_rows(s: &State, rec: &EditRecord) -> Vec<El> {
    if rec.raw().is_none() {
        return vec![];
    }
    let available = lens_warp_available(s, rec);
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

pub(crate) fn raw_vignette_row(s: &State, rec: &EditRecord) -> Option<El> {
    let crate::state::EngineAtEpoch { eng, epoch } = s.engine.with_epoch()?;
    let raw = rec.raw()?;
    let def = eng.registry().tool(&ToolId::new(VIGNETTE_CORRECTION))?;
    let inst = raw.tools.iter().find(|t| t.tool() == &def.id);
    let on = lens_switch_on(rec, "vignetting");
    let cached = s
        .vignette_source
        .borrow()
        .as_ref()
        .filter(|(src, _, at, _)| src == rec.source() && *at == epoch)
        .map(|(_, rev, _, text)| (*rev, text.clone()));
    let source = match cached {
        Some((rev, text)) if rev == s.session.doc.drawn_version() => text,
        _ => {
            if !def.callbacks.defines(Hook::Status) {
                return None;
            }
            let ctx = eng.tool_ctx(Caller::Gesture, rec, raw.demosaic.id()).ok()?;
            let params = match inst {
                Some(i) => i.params().clone(),
                None => (LENS_SWITCHES.iter()).fold(def.default_params(), |mut p, k| {
                    switch(def, &mut p, k, false);
                    p
                }),
            };
            let probe = inst.and_then(|i| eng.frame_probe_value(rec, i.id()).ok().flatten());
            match s.hook_defined(
                def,
                def.callbacks
                    .status(Caller::Gesture, &params, &ctx, probe.as_deref()),
            ) {
                Some(Some(Some(text))) => {
                    s.vignette_source.replace(Some((
                        rec.source().clone(),
                        s.session.doc.drawn_version(),
                        epoch,
                        text.clone(),
                    )));
                    text
                }
                Some(_) if probe.is_none() => {
                    cached.map_or_else(|| "…".to_string(), |(_, text)| text)
                }
                _ => String::new(),
            }
        }
    };
    let failed = inst.and_then(|i| eng.remembered_failure(rec, i.id()));
    let source = failed.map_or(source, |failure| failure.to_string());
    Some(
        widgets::switch_row(
            crate::raw_panel::keys::RAW_VIGNETTE.into(),
            "Vignetting",
            on,
            false,
            (!source.is_empty()).then_some(source.as_str()),
        )
        .on_press(|s: &mut State| toggle_lens_switch(s, "vignetting")),
    )
}

pub(crate) mod keys {
    pub(crate) const ADD_LENS_PROFILE: &str = "lens-profile-add";
    pub(crate) const LENS_PROFILES_EMPTY: &str = "lens-profiles-empty";
    pub(crate) const LENS_PROFILES_HEADER: &str = "lens-profiles-header";
    pub(crate) const RAW_HEADER: &str = "raw-header";
    pub(crate) const RAW_LENS_PROFILES: &str = "raw-lens-profiles";
    pub(crate) const RAW_NOISE_REDUCTION: &str = "raw-noise-reduction";
    pub(crate) const RAW_VIGNETTE: &str = "raw-vignette";

    pub(crate) fn delete_lens_profile(at: usize) -> String {
        format!("lens-profile-delete-{at}")
    }
}
