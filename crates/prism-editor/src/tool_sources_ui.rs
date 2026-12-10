//! Settings' Tool sources page ([`settings_page`]): the list of sources, each with its name,
//! address, last check, a switch and an updates badge; a source's own page, listing its tools
//! with Install, Update and Revert; the Add source dialog ([`add_choices`]); and the editor's
//! dialog for a tool an edit uses that isn't here ([`missing_dialog`]).

use crate::settings_ui::{
    Choices, Press, Tone, action_row, group, info_row, note, row_button, section,
};
use crate::tool_sources::{self as ts, Adding, Source};
use crate::value_entry::{dialog_button, dialog_card, dialog_field};
use crate::{State, icon};
use prism_core::Skip;
use prism_tools::sources::Entry;
use rune::tok::{self, TextStyle, type_};
use rune::{El, Tx, col, el, row, text, text_input};
use std::rc::Rc;

/// What the note under a non-default source's tools, and the one-time confirm, say.
pub(crate) const WARNING: &str = "Tools from other sources run their own code on your photos.";
/// An index or package this app can't run.
pub(crate) const NEEDS_NEWER: &str = "Needs a newer Prism";

/// The category's line in the Settings list.
pub(crate) fn settings_summary(s: &State) -> String {
    let n = s.sources.sources.len();
    let updates: usize = (s.sources.sources.iter())
        .filter(|src| src.on)
        .map(|src| ts::updates(s, src))
        .sum();
    let sources = if n == 1 { "1 source".to_string() } else { format!("{n} sources") };
    match updates {
        0 => sources,
        1 => format!("{sources} · 1 update"),
        u => format!("{sources} · {u} updates"),
    }
}

/// The open source's page, or the list of sources.
pub(crate) fn settings_page(s: &State) -> Vec<El> {
    match (s.lib.settings.source.as_deref()).and_then(|a| s.sources.source(a)) {
        Some(src) => source_page(s, src),
        None => list_page(s),
    }
}

/// The open source's name, the page's heading.
pub(crate) fn page_title(s: &State) -> Option<String> {
    let src = s.sources.source(s.lib.settings.source.as_deref()?)?;
    Some(src.name())
}

/// "5 min ago", "3 h ago", "2 days ago" for Unix time `t`.
fn ago(t: u64) -> String {
    let d = ts::now().saturating_sub(t);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", d / 60),
        3600..86400 => format!("{} h ago", d / 3600),
        _ if d < 2 * 86400 => "yesterday".into(),
        _ => format!("{} days ago", d / 86400),
    }
}

/// A source's check: under way, failed, when it last ran.
fn check_line(s: &State, src: &Source) -> String {
    if s.sources.checking.contains(&src.address) {
        return "Checking…".into();
    }
    if let Some(e) = s.sources.failed.get(&src.address) {
        return format!("Check failed: {e}");
    }
    match src.checked {
        Some(t) => format!("Checked {}", ago(t)),
        None => "Not checked yet".into(),
    }
}

/// Whether this app reads `src`'s index (an unread one is not known yet).
fn readable(src: &Source) -> bool {
    src.index.as_ref().is_none_or(|ix| ix.readable())
}

// ── the list ────────────────────────────────────────────────────────

fn list_page(s: &State) -> Vec<El> {
    let rows = (s.sources.sources.iter().enumerate())
        .map(|(i, src)| source_row(s, i, src))
        .collect();
    let add: Press = Rc::new(|s: &mut State, _: &mut Tx| {
        ts::open_add(s);
        s.lib.settings.dialog = Some(add_choices);
    });
    let check: Option<Press> = (s.sources.checking.is_empty())
        .then(|| Rc::new(|s: &mut State, _: &mut Tx| ts::check_all(s)) as Press);
    vec![
        note("A source offers tools to download, and newer versions of them. Prism checks its sources when it opens, at most every 6 hours; nothing updates on its own."),
        section("Sources"),
        group(rows),
        section("Manage"),
        group(vec![
            action_row(
                "settings-sources-add",
                "Add source",
                Some("A GitHub owner/repo, a GitLab, Codeberg or Forgejo address, or a tools.json URL".into()),
                Tone::Plain,
                Some(add),
            ),
            action_row(
                "settings-sources-check",
                if check.is_some() { "Check now" } else { "Checking…" },
                Some("Looks for new tools and updates".into()),
                Tone::Plain,
                check,
            ),
        ]),
    ]
}

/// Source `i`'s row: its name and updates badge, address and last check, and its switch. A
/// tap beside the switch opens its page.
fn source_row(s: &State, i: usize, src: &Source) -> El {
    let t = tok::theme(true);
    let key = format!("settings-source-{i}");
    let updates = if src.on { ts::updates(s, src) } else { 0 };
    let ok = readable(src);
    let detail = if ok {
        format!("{} · {}", src.address, check_line(s, src))
    } else {
        format!("{} · {NEEDS_NEWER}", src.address)
    };
    let badge = (updates > 0).then(|| {
        let label = if updates == 1 { "1 update".to_string() } else { format!("{updates} updates") };
        el().key(format!("{key}-updates"))
            .px(8.0)
            .py(2.0)
            .radius(10.0)
            .fill(tok::accent(0, true))
            .child(
                text(label)
                    .font(TextStyle::new(12.0, 600.0))
                    .color(rune::Color::WHITE)
                    .nowrap(),
            )
    });
    let address = src.address.clone();
    let lines = col()
        .key(format!("{key}-open"))
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .role("button")
        .label(src.name())
        .description(detail.clone())
        .on_press(move |s: &mut State| s.lib.settings.source = Some(address.clone()))
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text(src.name())
                        .font(TextStyle::new(16.0, 500.0))
                        .color(t.text)
                        .truncate()
                        .shrink(),
                )
                .children(badge),
        )
        .child(
            text(detail)
                .key(format!("{key}-detail"))
                .font(TextStyle::new(13.5, 400.0))
                .color(t.text_secondary)
                .wrap(),
        );
    let (address, on) = (src.address.clone(), src.on);
    let switch = el()
        .key(format!("{key}-switch"))
        .role("switch")
        .label(format!("{} on", src.name()))
        .checked(on)
        .child(crate::widgets::switch_track(&format!("{key}-track"), on))
        .on_press(move |s: &mut State| ts::set_on(s, &address, !on));
    row()
        .key(key)
        .w_full()
        .min_h(56.0)
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .opacity(if ok { 1.0 } else { 0.5 })
        .child(lines)
        .child(switch)
}

// ── a source's page ─────────────────────────────────────────────────

fn source_page(s: &State, src: &Source) -> Vec<El> {
    let address = src.address.clone();
    let mut about = vec![info_row("settings-source-address", "Address", src.address.clone())];
    let on = src.on;
    let toggle = address.clone();
    about.push(
        crate::settings_ui::switch_row_with(
            "settings-source-on",
            "Use its tools",
            if on { "Its tools are loaded" } else { "Its tools are unloaded" },
            on,
            Rc::new(move |s: &mut State| ts::set_on(s, &toggle, !on)),
        ),
    );
    let mut out = vec![section("Source"), group(about), note(&check_line(s, src))];
    if !readable(src) {
        out.push(note(&format!("{NEEDS_NEWER} to read this source's tools.")));
    }
    let tools = src.tools();
    let updates = ts::updates(s, src);
    out.push(section("Tools"));
    if updates > 0 {
        let a = address.clone();
        out.push(group(vec![action_row(
            "settings-source-update-all",
            &format!("Update all ({updates})"),
            None,
            Tone::Plain,
            Some(Rc::new(move |s: &mut State, _: &mut Tx| ts::update_all(s, &a))),
        )]));
        out.push(el().h(8.0));
    }
    if tools.is_empty() {
        out.push(note(if src.index.is_none() {
            "Its tools show after the first check."
        } else {
            "It lists no tools."
        }));
    } else {
        out.push(group(tools.iter().map(|e| tool_row(s, src, e)).collect()));
    }
    if !src.is_default() {
        out.push(note(WARNING));
        let a = address.clone();
        out.push(section("Remove"));
        out.push(group(vec![action_row(
            "settings-source-remove",
            "Remove source",
            Some("Deletes its tools; edits that use them keep them, left out".into()),
            Tone::Danger,
            Some(Rc::new(move |s: &mut State, _: &mut Tx| ts::remove(s, &a))),
        )]));
    }
    out
}

/// "18 KB", "1.2 MB".
fn size(bytes: u64) -> String {
    if bytes < 1_000_000 {
        format!("{} KB", bytes.div_ceil(1000))
    } else {
        format!("{:.1} MB", bytes as f64 / 1e6)
    }
}

/// Tool `e`'s row: icon, name, revs, its notes when it has an update, why its last install
/// failed, and Install, Update or Revert.
fn tool_row(s: &State, src: &Source, e: &Entry) -> El {
    let t = tok::theme(true);
    let st = ts::status(s, src, e);
    let key = |what: &str| format!("settings-tool-{what}-{}", e.id);
    let mut detail = vec![match (st.have, &st.package) {
        (Some(h), Some(_)) => format!("Installed rev {h}"),
        (Some(h), None) => format!("Built in, rev {h}"),
        (None, _) => "Not installed".to_string(),
    }];
    if st.have != Some(e.rev) {
        detail.push(format!("rev {} available · {}", e.rev, size(e.bytes)));
    }
    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(e.name.clone())
                .font(TextStyle::new(16.0, 500.0))
                .color(t.text)
                .wrap(),
        )
        .child(
            text(detail.join(" · "))
                .key(key("detail"))
                .font(TextStyle::new(13.5, 400.0))
                .color(t.text_secondary)
                .wrap(),
        );
    let notes = [
        (!st.runs).then(|| NEEDS_NEWER.to_string()),
        (st.update).then(|| e.notes.clone()).flatten(),
        s.sources.errors.get(&e.id).cloned(),
    ];
    for line in notes.into_iter().flatten() {
        info = info.child(
            text(line)
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    let (address, id) = (src.address.clone(), e.id.clone());
    let mut buttons: Vec<El> = Vec::new();
    if s.sources.installing.contains(&e.id) {
        buttons.push(row_button(key("busy"), "Installing…", None).disabled(true));
    } else if st.runs && (st.update || st.have.is_none()) {
        let label = if st.have.is_some() { "Update" } else { "Install" };
        let (a, i) = (address.clone(), id.clone());
        buttons.push(
            row_button(key(&label.to_lowercase()), label, Some(Tone::Plain))
                .on_press(move |s: &mut State| ts::install(s, &a, &i)),
        );
    }
    if st.can_revert && !s.sources.installing.contains(&e.id) {
        buttons.push(
            row_button(key("revert"), "Revert", None)
                .on_press(move |s: &mut State| ts::revert(s, &address, &id)),
        );
    }
    row()
        .key(key("row"))
        .opacity(if st.runs { 1.0 } else { 0.45 })
        .w_full()
        .min_h(56.0)
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .child(icon(s, &e.id, 24.0).a11y_hidden())
        .child(info)
        .child(col().gap(8.0).items_end().children(buttons))
}

// ── the Add dialog ──────────────────────────────────────────────────

/// The Add source dialog: a field for the address, then the index's tools, then (once) the
/// warning about other sources' tools.
pub(crate) fn add_choices(s: &State) -> Choices {
    let t = tok::theme(true);
    let adding = s.sources.adding.clone().unwrap_or(Adding::Typing);
    let mut extra = Vec::new();
    let confirm = matches!(adding, Adding::Confirm(..));
    if !confirm {
        let input = text_input(&s.sources.field, TextStyle::new(17.0, 500.0))
            .key("settings-sources-field")
            .single_line()
            .label("Address")
            .placeholder("owner/repo".to_string(), t.text_secondary)
            .color(t.text)
            .w_full()
            .on_edit(|s: &mut State| &mut s.sources.field)
            .on_submit(|s: &mut State, _| ts::look_up(s));
        extra.push(dialog_field(input, !matches!(adding, Adding::Failed(_))));
    }
    let status = |m: String| {
        text(m)
            .key("settings-sources-status")
            .font(type_::LABEL)
            .color(t.text_secondary)
            .role("status")
            .wrap()
    };
    match &adding {
        Adding::Typing => {}
        Adding::Looking(_) => extra.push(status("Looking up its tools…".into())),
        Adding::Failed(e) => extra.push(
            text(e.clone())
                .key("settings-sources-status")
                .font(type_::LABEL)
                .color(crate::value_entry::DANGER)
                .role("alert")
                .wrap(),
        ),
        Adding::Found(_, ix) | Adding::Confirm(_, ix) => {
            if !ix.readable() {
                extra.push(status(format!("{NEEDS_NEWER} to read its tools.")));
            } else if ix.tools.is_empty() {
                extra.push(status(format!("{} lists no tools.", ix.name)));
            } else {
                extra.push(status(format!("{} offers:", ix.name)));
                for e in &ix.tools {
                    let line = if e.runs_here() {
                        e.name.clone()
                    } else {
                        format!("{} · {NEEDS_NEWER}", e.name)
                    };
                    extra.push(
                        text(line)
                            .key(format!("settings-sources-offer-{}", e.id))
                            .font(type_::BODY)
                            .color(t.text)
                            .opacity(if e.runs_here() { 1.0 } else { 0.5 })
                            .wrap(),
                    );
                }
            }
            if !confirm {
                extra.push(status(WARNING.into()));
            }
        }
    }
    let ok = match &adding {
        Adding::Typing | Adding::Failed(_) => {
            let b = dialog_button("settings-sources-look", "Look up", true);
            if s.sources.field.text.trim().is_empty() {
                b.disabled(true).opacity(0.38)
            } else {
                b.on_press(ts::look_up)
            }
        }
        Adding::Looking(_) => dialog_button("settings-sources-look", "Looking…", true)
            .disabled(true)
            .opacity(0.38),
        Adding::Found(..) => dialog_button("settings-sources-ok", "Add", true).on_press(ts::add),
        Adding::Confirm(..) => {
            dialog_button("settings-sources-ok", "Add source", true).on_press(ts::add)
        }
    };
    Choices {
        title: if confirm { "Add this source?" } else { "Add source" },
        message: Some(if confirm {
            format!("{WARNING} Only add sources you trust.")
        } else {
            "Type where its tools are published.".into()
        }),
        key: "settings-sources-add",
        options: Vec::new(),
        extra,
        ok: Some(ok),
    }
}

// ── a missing tool in the editor ────────────────────────────────────

/// What a stack row says for an instance render skips, named `name` (its own, or its tool's
/// last-known name, [`ts::tool_name`]): "Grain (missing)" or "needs a newer Grain".
pub(crate) fn skipped_label(name: &str, why: Skip) -> String {
    match why {
        Skip::Missing => format!("{name} (missing)"),
        Skip::Newer { .. } => format!("needs a newer {name}"),
        Skip::GpuLost => format!("{name} (stopped the GPU)"),
        Skip::MigrateFailed => format!("{name} (can't read this edit)"),
    }
}

/// The row name of `inst` when render skips it ([`skipped_label`] of its own name, else its
/// tool's last-known name), or `None` when it runs. Stack rows and mask-layer rows use it.
pub(crate) fn skipped_name(
    s: &State,
    eng: &prism_core::Engine,
    inst: &prism_core::edit::Instance,
) -> Option<String> {
    let why = eng.skip_of(s.rec.as_ref()?, inst)?;
    let base = match inst.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(own) => own.to_string(),
        None => ts::tool_name(s, &inst.tool.0),
    };
    Some(skipped_label(&base, why))
}

/// Opens the dialog of skipped instance `id`.
pub(crate) fn open_missing(s: &mut State, id: prism_core::InstanceId) {
    s.sources.missing = Some(id);
}

fn close_missing(s: &mut State) {
    s.sources.missing = None;
}

/// The dialog of a tool an edit uses that render skips: why, and "Install from <source>"
/// when a source lists it.
pub(crate) fn missing_dialog(s: &State) -> Option<[El; 2]> {
    let id = s.sources.missing?;
    let (eng, inst) = (s.engine.as_ref()?, s.find_instance(id)?);
    let why = eng.skip_of(s.rec.as_ref()?, inst)?;
    let tool = inst.tool.0.clone();
    let name = ts::tool_name(s, &tool);
    let t = tok::theme(true);
    let (title, body) = match why {
        Skip::Missing => (
            format!("{name} is missing"),
            format!("This edit uses {name}, which isn't installed. Its changes are left out until it is; the edit keeps them."),
        ),
        Skip::Newer { .. } => (
            format!("This edit needs a newer {name}"),
            format!("It was made with a newer version of {name} than the one here. Its changes are left out until it's updated; the edit keeps them."),
        ),
        Skip::GpuLost => (
            format!("{name} stopped the GPU"),
            format!("The GPU stopped responding while {name} ran, so it's skipped for now. Its changes are left out; the edit keeps them. Retry runs it again."),
        ),
        Skip::MigrateFailed => (
            format!("{name} can't read this edit"),
            format!("This edit was made with an older version of {name}, and updating its settings failed. Its changes are left out; the edit keeps them."),
        ),
    };
    let mut buttons =
        vec![dialog_button("missing-close", "Close", false).on_press(close_missing)];
    if why == Skip::GpuLost {
        buttons.push(
            dialog_button("missing-retry", "Retry", true)
                .on_press(move |s: &mut State| crate::gpu_loss::retry(s, id)),
        );
        let body = vec![text(body).font(type_::BODY).color(t.text_secondary).wrap()];
        let card = dialog_card("missing-dialog", title.clone(), &title, body, buttons)
            .modal(true, close_missing);
        return Some(crate::modal_layers("missing", 0.55, card, [0.0; 2]));
    }
    if let Some(address) = ts::source_listing(s, &tool) {
        let source = s.sources.source(&address).map(Source::name).unwrap_or_default();
        let installing = s.sources.installing.contains(&tool);
        let b = dialog_button(
            "missing-install",
            &if installing { "Installing…".into() } else { format!("Install from {source}") },
            true,
        );
        buttons.push(if installing {
            b.disabled(true).opacity(0.38)
        } else {
            b.on_press(move |s: &mut State| ts::install(s, &address, &tool))
        });
    }
    let body = vec![text(body).font(type_::BODY).color(t.text_secondary).wrap()];
    let card = dialog_card("missing-dialog", title.clone(), &title, body, buttons)
        .modal(true, close_missing);
    Some(crate::modal_layers("missing", 0.55, card, [0.0; 2]))
}
