use crate::DialogTone;
use crate::State;
use crate::Unavailable;
use crate::settings_ui::{
    Choices, Metrics, Press, Tone, action_row, badge_fill, disclosure, framed_icon, group,
    hairline, info_row, interactive, note, row_button, section, section_with, switch_row_with,
    title_text,
};
use crate::tool_sources::{self as ts, Adding, Source};
use crate::value_entry::{dialog_button, dialog_card, dialog_field, dialog_field_text};
use crate::{ButtonFeel, IntoButton, Look, UiIcon, icon};
use prism_core::Skip;
use prism_tools::sources::{Address, Entry, Index};
use rune::tok::{self, TextStyle, type_};
use rune::{Color, El, ScrollSpec, Tx, col, el, row, text, text_input};
use std::rc::Rc;

pub(crate) const WARNING: &str = "Tools from other sources run their own code on your photos.";
pub(crate) const NEEDS_NEWER: &str = "Needs a newer Prism";

pub(crate) fn settings_summary(s: &State) -> String {
    let n = s.sources.sources.len();
    let updates: usize = (s.sources.sources.iter())
        .filter(|src| src.on)
        .map(|src| ts::updates(s, src))
        .sum();
    let sources = if n == 1 {
        "1 source".to_string()
    } else {
        format!("{n} sources")
    };
    match updates {
        0 => sources,
        1 => format!("{sources} · 1 update"),
        u => format!("{sources} · {u} updates"),
    }
}

pub(crate) fn settings_page(s: &State) -> Vec<El> {
    match s.lib.settings.source().and_then(|a| s.sources.source(a)) {
        Some(src) => source_page(s, src),
        None => list_page(s),
    }
}

pub(crate) fn page_title(s: &State) -> Option<String> {
    let src = s.sources.source(s.lib.settings.source()?)?;
    Some(src.name())
}

fn ago(unix_secs: u64) -> String {
    let d = ts::now().saturating_sub(unix_secs);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", d / 60),
        3600..86400 => format!("{} h ago", d / 3600),
        _ if d < 2 * 86400 => "yesterday".into(),
        _ => format!("{} days ago", d / 86400),
    }
}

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

fn readable(src: &Source) -> bool {
    src.index.as_ref().is_none_or(|ix| ix.readable())
}

const ADDRESS_FORMS: &str =
    "A GitHub owner/repo, a GitLab, Codeberg or Forgejo address, or a tools.json URL";
const ABOUT_SOURCES: &str = "A source offers tools to download, and newer versions of them. Prism checks its sources when it opens, at most every 6 hours; nothing updates on its own.";
const UPDATE_PILL: TextStyle = TextStyle::new(11.5, 600.0);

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
        section(s, "Sources"),
        group(s, rows),
        note(s, ABOUT_SOURCES),
        section(s, "Manage"),
        group(
            s,
            vec![
                action_row(
                    s,
                    crate::tool_sources_ui::keys::SETTINGS_SOURCES_ADD,
                    "Add source",
                    Some(ADDRESS_FORMS.into()),
                    Tone::Plain,
                    Some(add),
                ),
                action_row(
                    s,
                    "settings-sources-check",
                    if check.is_some() {
                        "Check now"
                    } else {
                        "Checking…"
                    },
                    Some("Looks for new tools and updates".into()),
                    Tone::Plain,
                    check,
                ),
            ],
        ),
    ]
}

fn updates_label(updates: usize) -> String {
    if updates == 1 {
        "1 update".to_string()
    } else {
        format!("{updates} updates")
    }
}

fn update_pill(key: String, updates: usize) -> El {
    el().key(key)
        .px(7.0)
        .py(1.0)
        .radius(8.0)
        .fill(tok::accent(0, true))
        .child(
            text(updates_label(updates))
                .font(UPDATE_PILL)
                .color(rune::Color::WHITE)
                .nowrap(),
        )
}

fn source_row(s: &State, i: usize, src: &Source) -> El {
    let t = tok::theme(true);
    let m = Metrics::of(s);
    let key = format!("settings-source-{i}");
    let open_key = format!("{key}-open");
    let updates = if src.on { ts::updates(s, src) } else { 0 };
    let ok = readable(src);
    let detail = if ok {
        format!("{} · {}", src.address, check_line(s, src))
    } else {
        format!("{} · {NEEDS_NEWER}", src.address)
    };
    let pill = (updates > 0).then(|| update_pill(format!("{key}-updates"), updates));
    let address = src.address.clone();
    let lines = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    title_text(s, &src.name(), t.text)
                        .nowrap()
                        .truncate()
                        .shrink(),
                )
                .children(pill),
        )
        .child(
            text(detail.clone())
                .key(crate::settings_ui::keys::detail(&key))
                .font(m.detail)
                .color(t.text_secondary)
                .wrap(),
        );
    let open = interactive(
        row()
            .grow(1.0)
            .min_w(0.0)
            .self_stretch()
            .min_h(m.row_min_h)
            .px(m.pad_x)
            .py(m.pad_y)
            .gap(m.gap)
            .center_y()
            .into_button(open_key.clone(), src.name(), ButtonFeel::Plain)
            .el(),
    )
    .description(detail)
    .child(lines)
    .child(disclosure(s, &open_key))
    .on_press(move |s: &mut State| {
        s.lib
            .settings
            .open_sub_page(crate::settings_ui::SubPage::Source(address.clone()))
    });
    let (address, on) = (src.address.clone(), src.on);
    let switch = interactive(
        el().key(format!("{key}-switch"))
            .self_stretch()
            .px(m.pad_x)
            .center()
            .role("switch")
            .label(format!("{} on", src.name()))
            .checked(on),
    )
    .child(crate::widgets::switch_track(
        &crate::widgets::keys::track(&key),
        on,
    ))
    .on_press(move |s: &mut State| ts::set_on(s, &address, !on));
    row()
        .key(key)
        .w_full()
        .shown_unavailable(!ok)
        .child(open)
        .child(el().w(1.0).self_stretch().fill(t.separator).a11y_hidden())
        .child(switch)
}

fn source_page(s: &State, src: &Source) -> Vec<El> {
    let address = src.address.clone();
    let mut about = vec![
        info_row(s, "settings-source-address", "Address", src.address.clone()),
        info_row(s, "settings-source-status", "Status", check_line(s, src)),
    ];
    if !readable(src) {
        about.push(info_row(
            s,
            "settings-source-unreadable",
            "Its tools",
            format!("{NEEDS_NEWER} to read them"),
        ));
    }
    let on = src.on;
    let toggle = address.clone();
    about.push(switch_row_with(
        s,
        "settings-source-on",
        "Use its tools",
        if on {
            "Its tools are loaded"
        } else {
            "Its tools are unloaded"
        },
        on,
        Rc::new(move |s: &mut State| ts::set_on(s, &toggle, !on)),
    ));
    let mut out = vec![section(s, "Source"), group(s, about)];
    let tools = src.tools();
    let updates = ts::updates(s, src);
    out.push(if updates > 0 {
        let a = address.clone();
        section_with(
            s,
            "Tools",
            row_button(
                s,
                crate::tool_sources_ui::keys::SETTINGS_SOURCE_UPDATE_ALL.into(),
                &format!("Update all ({updates})"),
                Some(Tone::Plain),
            )
            .on_press(move |s: &mut State| ts::update_all(s, &a)),
        )
    } else {
        section(s, "Tools")
    });
    if tools.is_empty() {
        out.push(note(
            s,
            if src.index.is_none() {
                "Its tools show after the first check."
            } else {
                "It lists no tools."
            },
        ));
    } else {
        out.push(group(
            s,
            tools.iter().map(|e| tool_row(s, src, e)).collect(),
        ));
    }
    if !src.is_default() {
        let a = address.clone();
        out.push(section(s, "Remove"));
        out.push(group(
            s,
            vec![action_row(
                s,
                crate::tool_sources_ui::keys::SETTINGS_SOURCE_REMOVE,
                "Remove source",
                Some("Deletes its tools; edits that use them keep them, left out".into()),
                Tone::Danger,
                Some(Rc::new(move |s: &mut State, _: &mut Tx| ts::remove(s, &a))),
            )],
        ));
        out.push(note(s, WARNING));
    }
    out
}

fn size(bytes: u64) -> String {
    if bytes < 1_000_000 {
        format!("{} KB", bytes.div_ceil(1000))
    } else {
        format!("{:.1} MB", bytes as f64 / 1e6)
    }
}

fn tool_row(s: &State, src: &Source, e: &Entry) -> El {
    let t = tok::theme(true);
    let m = Metrics::of(s);
    let st = ts::status(s, src, e);
    let key = |what: &str| format!("settings-tool-{what}-{}", e.id);
    let mut detail = vec![match st.have {
        ts::Have::Installed(rev) => format!("Installed rev {rev}"),
        ts::Have::BuiltIn => "Built in".to_string(),
        ts::Have::Nothing => "Not installed".to_string(),
    }];
    if st.update || st.have == ts::Have::Nothing {
        detail.push(format!("rev {} available · {}", e.rev, size(e.bytes)));
    }
    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(title_text(s, &e.name, t.text))
        .child(
            text(detail.join(" · "))
                .key(key("detail"))
                .font(m.detail)
                .color(t.text_secondary)
                .wrap(),
        );
    let notes = [
        st.unfit.map(|u| u.to_string()),
        (st.update).then(|| e.notes.clone()).flatten(),
        s.sources.errors.get(&e.id).cloned(),
    ];
    for line in notes.into_iter().flatten() {
        info = info.child(text(line).font(m.detail).color(t.text_secondary).wrap());
    }
    let (address, id) = (src.address.clone(), e.id.clone());
    let mut buttons: Vec<El> = Vec::new();
    if s.sources.installing.contains(&e.id) {
        buttons.push(row_button(s, key("busy"), "Installing…", None).disabled(true));
    } else if st.unfit.is_none() && (st.update || st.have == ts::Have::Nothing) {
        let label = if st.have == ts::Have::Nothing {
            "Install"
        } else {
            "Update"
        };
        let (a, i) = (address.clone(), id.clone());
        buttons.push(
            row_button(s, key(&label.to_lowercase()), label, Some(Tone::Plain))
                .on_press(move |s: &mut State| ts::install(s, &a, &i)),
        );
    }
    if st.can_revert && !s.sources.installing.contains(&e.id) {
        buttons.push(
            row_button(s, key("revert"), "Revert", None)
                .on_press(move |s: &mut State| ts::revert(s, &address, &id)),
        );
    }
    let actions = match crate::Look::of(s) {
        crate::Look::Pointer => row().gap(8.0).center_y(),
        crate::Look::Touch => col().gap(8.0).items_end(),
    };
    crate::settings_ui::row_base(s, &key("row"))
        .shown_unavailable(st.unfit.is_some())
        .child(framed_icon(s, &prism_core::tool::ToolId::new(&e.id)))
        .child(info)
        .child(actions.children(buttons))
}

const ADD_TITLE: &str = "Add source";
const CONFIRM_TITLE: &str = "Add this source?";
const TRUST_ONLY: &str = "Only add sources you trust.";
const CAUTION: Color = Color {
    r: 0.95,
    g: 0.68,
    b: 0.28,
    a: 1.0,
};
const CALLOUT_FILL_ALPHA: f32 = 0.10;
const CALLOUT_BORDER_ALPHA: f32 = 0.35;
const PROGRESS_DOT: f32 = 6.0;
const COUNT_BADGE: TextStyle = TextStyle::new(11.5, 600.0);
const FIELD_GAP: f32 = 6.0;

struct DialogLook {
    radius: f32,
    pad_x: f32,
    pad_y: f32,
    gap: f32,
    icon: f32,
    offers_max_h: f32,
}

const POINTER_DIALOG: DialogLook = DialogLook {
    radius: 6.0,
    pad_x: 12.0,
    pad_y: 9.0,
    gap: 10.0,
    icon: 15.0,
    offers_max_h: 220.0,
};

const TOUCH_DIALOG: DialogLook = DialogLook {
    radius: 10.0,
    pad_x: 14.0,
    pad_y: 11.0,
    gap: 12.0,
    icon: 18.0,
    offers_max_h: 260.0,
};

impl DialogLook {
    fn of(s: &State) -> &'static Self {
        match Look::of(s) {
            Look::Pointer => &POINTER_DIALOG,
            Look::Touch => &TOUCH_DIALOG,
        }
    }
}

#[derive(Clone, Copy)]
enum Callout {
    Error,
    Caution,
}

impl Callout {
    fn tint(self) -> Color {
        match self {
            Callout::Error => crate::DANGER,
            Callout::Caution => CAUTION,
        }
    }
}

fn callout(s: &State, kind: Callout, line: El) -> El {
    let d = DialogLook::of(s);
    let tint = kind.tint();
    row()
        .w_full()
        .px(d.pad_x)
        .py(d.pad_y)
        .gap(d.gap)
        .radius(d.radius)
        .fill(tint.alpha(CALLOUT_FILL_ALPHA))
        .border(1.0, tint.alpha(CALLOUT_BORDER_ALPHA))
        .child(
            icon(s, UiIcon::Alert, d.icon)
                .pixels_tint(tint)
                .a11y_hidden(),
        )
        .child(line.grow(1.0).min_w(0.0))
}

fn callout_text(s: &State, line: impl Into<String>) -> El {
    text(line.into())
        .font(Metrics::of(s).detail)
        .color(tok::theme(true).text)
        .wrap()
}

fn progress(s: &State, line: &str) -> El {
    let t = tok::theme(true);
    let d = DialogLook::of(s);
    row()
        .w_full()
        .px(d.pad_x)
        .py(d.pad_y)
        .gap(d.gap)
        .center_y()
        .radius(d.radius)
        .fill(badge_fill())
        .border(1.0, t.card_border)
        .child(
            el().size(PROGRESS_DOT, PROGRESS_DOT)
                .radius(PROGRESS_DOT / 2.0)
                .fill(tok::accent(0, true))
                .a11y_hidden(),
        )
        .child(
            text(line.to_string())
                .key(keys::SETTINGS_SOURCES_STATUS)
                .font(Metrics::of(s).detail)
                .color(t.text_secondary)
                .role("status")
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

fn field_label(s: &State, label: &str) -> El {
    text(label.to_uppercase())
        .font(Metrics::of(s).section)
        .color(tok::theme(true).text_secondary)
        .nowrap()
        .a11y_hidden()
}

fn address_field(s: &State, invalid: bool, hint: bool) -> El {
    let t = tok::theme(true);
    let look = Look::of(s);
    let input = text_input(&s.sources.field, dialog_field_text(look))
        .key(keys::SETTINGS_SOURCES_FIELD)
        .single_line()
        .label("Source address")
        .placeholder("owner/repo".to_string(), t.text_secondary)
        .color(t.text)
        .w_full()
        .invalid(invalid)
        .on_edit(|s: &mut State| &mut s.sources.field)
        .on_submit(|s: &mut State, _| ts::look_up(s));
    col()
        .w_full()
        .gap(FIELD_GAP)
        .child(field_label(s, "Source address"))
        .child(dialog_field(look, input, !invalid))
        .children(hint.then(|| {
            text(ADDRESS_FORMS)
                .font(Metrics::of(s).detail)
                .color(t.text_secondary)
                .wrap()
        }))
}

fn tools_count(ix: &Index) -> String {
    match ix.tools.len() {
        _ if !ix.readable() => NEEDS_NEWER.to_string(),
        0 => "No tools".to_string(),
        1 => "1 tool".to_string(),
        n => format!("{n} tools"),
    }
}

fn count_badge(line: String) -> El {
    el().px(7.0).py(1.0).radius(8.0).fill(badge_fill()).child(
        text(line)
            .font(COUNT_BADGE)
            .color(tok::theme(true).text_secondary)
            .nowrap(),
    )
}

fn offer_row(s: &State, e: &Entry) -> El {
    let t = tok::theme(true);
    let m = Metrics::of(s);
    let d = DialogLook::of(s);
    let mut detail = format!("rev {} · {}", e.rev, size(e.bytes));
    if !e.runs_here() {
        detail = format!("{NEEDS_NEWER} · {detail}");
    }
    col()
        .w_full()
        .px(d.pad_x)
        .py(d.pad_y)
        .gap(2.0)
        .shown_unavailable(!e.runs_here())
        .child(
            text(e.name.clone())
                .key(keys::offer(&e.id))
                .font(m.title)
                .color(t.text)
                .wrap(),
        )
        .child(text(detail).font(m.detail).color(t.text_secondary).wrap())
}

fn offers(s: &State, ix: &Index) -> El {
    let t = tok::theme(true);
    let m = Metrics::of(s);
    let d = DialogLook::of(s);
    let quiet = |line: String| {
        text(line)
            .font(m.detail)
            .color(t.text_secondary)
            .wrap()
            .px(d.pad_x)
            .py(d.pad_y)
    };
    if !ix.readable() {
        return quiet(format!("{NEEDS_NEWER} to read its tools."));
    }
    if ix.tools.is_empty() {
        return quiet("It lists no tools.".to_string());
    }
    let mut list = col()
        .key(keys::SETTINGS_SOURCES_OFFERS)
        .w_full()
        .max_h(d.offers_max_h)
        .min_h(0.0)
        .role("list")
        .label(format!("{} offers", ix.name))
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for (i, e) in ix.tools.iter().enumerate() {
        if i > 0 {
            list = list.child(hairline());
        }
        list = list.child(offer_row(s, e));
    }
    list
}

fn preview_card(s: &State, address: &Address, ix: &Index) -> El {
    let t = tok::theme(true);
    let m = Metrics::of(s);
    let d = DialogLook::of(s);
    let head = row()
        .w_full()
        .px(d.pad_x)
        .py(d.pad_y)
        .gap(d.gap)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(title_text(s, &ix.name, t.text).wrap())
                .child(
                    text(address.text())
                        .font(m.detail)
                        .color(t.text_secondary)
                        .truncate(),
                ),
        )
        .child(count_badge(tools_count(ix)));
    col()
        .key(keys::SETTINGS_SOURCES_PREVIEW)
        .w_full()
        .min_h(0.0)
        .shrink()
        .radius(m.group_radius)
        .fill(t.bg)
        .border(1.0, t.card_border)
        .child(head)
        .child(hairline())
        .child(offers(s, ix))
}

fn look_up_button(s: &State) -> El {
    let b = dialog_button(
        Look::of(s),
        keys::SETTINGS_SOURCES_LOOK,
        "Look up",
        DialogTone::Primary,
    );
    if s.sources.field.text.trim().is_empty() {
        b.unavailable()
    } else {
        b.on_press(ts::look_up)
    }
}

fn add_button(s: &State, label: &str) -> El {
    dialog_button(
        Look::of(s),
        keys::SETTINGS_SOURCES_OK,
        label,
        DialogTone::Primary,
    )
    .on_press(ts::add)
}

fn confirm_choices(s: &State, address: &Address, ix: &Index) -> Choices {
    let trust = format!("{WARNING} {TRUST_ONLY}");
    Choices {
        title: CONFIRM_TITLE,
        message: None,
        key: keys::SETTINGS_SOURCES_ADD,
        options: Vec::new(),
        extra: vec![
            callout(s, Callout::Caution, callout_text(s, trust)),
            preview_card(s, address, ix),
        ],
        ok: Some(add_button(s, "Add source")),
        back: Some(ts::back_to_preview),
    }
}

pub(crate) fn add_choices(s: &State) -> Choices {
    let adding = s.sources.adding.clone().unwrap_or(Adding::Typing);
    if let Adding::Confirm(address, ix) = &adding {
        return confirm_choices(s, address, ix);
    }
    let retyped = ts::retyped_since_found(s);
    let (extra, ok) = match &adding {
        Adding::Found(address, ix) if !retyped => (
            vec![
                address_field(s, false, false),
                preview_card(s, address, ix),
                callout(s, Callout::Caution, callout_text(s, WARNING)),
            ],
            add_button(s, "Add"),
        ),
        Adding::Looking(_) => (
            vec![
                address_field(s, false, false),
                progress(s, "Looking up its tools…"),
            ],
            dialog_button(
                Look::of(s),
                keys::SETTINGS_SOURCES_LOOK,
                "Looking…",
                DialogTone::Primary,
            )
            .unavailable(),
        ),
        Adding::Failed(e) => (
            vec![
                address_field(s, true, false),
                callout(
                    s,
                    Callout::Error,
                    callout_text(s, e.clone())
                        .key(keys::SETTINGS_SOURCES_STATUS)
                        .role("alert"),
                ),
            ],
            look_up_button(s),
        ),
        Adding::Typing | Adding::Found(..) | Adding::Confirm(..) => {
            (vec![address_field(s, false, true)], look_up_button(s))
        }
    };
    Choices {
        title: ADD_TITLE,
        message: None,
        key: keys::SETTINGS_SOURCES_ADD,
        options: Vec::new(),
        extra,
        ok: Some(ok),
        back: None,
    }
}

pub(crate) fn skipped_label(name: &str, why: Skip) -> String {
    match why {
        Skip::Missing => format!("{name} (missing)"),
        Skip::Newer { .. } => format!("needs a newer {name}"),
        Skip::GpuLost => format!("{name} (stopped the GPU)"),
        Skip::Unmigrated { .. } => format!("{name} (can't read this edit)"),
    }
}

pub(crate) enum RowFlag {
    Skipped(String),
    Failed(String),
}

impl RowFlag {
    pub(crate) fn skipped(&self) -> bool {
        matches!(self, RowFlag::Skipped(_))
    }

    pub(crate) fn into_label(self) -> String {
        match self {
            RowFlag::Skipped(label) | RowFlag::Failed(label) => label,
        }
    }
}

pub(crate) fn row_flag(
    s: &State,
    eng: &prism_core::Engine,
    inst: &prism_core::edit::Instance,
) -> Option<RowFlag> {
    let rec = s.session.doc.rec()?;
    let base = || match inst.name().map(str::trim).filter(|n| !n.is_empty()) {
        Some(own) => own.to_string(),
        None => ts::tool_name(s, &inst.tool().0),
    };
    if let Some(why) = eng.skip_of(rec, inst) {
        return Some(RowFlag::Skipped(skipped_label(&base(), why)));
    }
    let failure = eng.remembered_failure(rec, inst.id())?;
    Some(RowFlag::Failed(format!("{} ({failure})", base())))
}

pub(crate) fn open_missing(s: &mut State, id: prism_core::InstanceId) {
    s.sources.missing = Some(id);
}

pub(crate) fn close_missing(s: &mut State) -> bool {
    s.sources.missing.take().is_some()
}

pub(crate) fn missing_dialog(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    let id = s.sources.missing?;
    let (eng, inst) = (s.engine.get()?, s.find_instance(id)?);
    let why = eng.skip_of(s.session.doc.rec()?, inst)?;
    let tool = inst.tool().0.clone();
    let name = ts::tool_name(s, &tool);
    let t = tok::theme(true);
    let (title, body) = match why {
        Skip::Missing => (
            format!("{name} is missing"),
            format!(
                "This edit uses {name}, which isn't installed. Its changes are left out until it is; the edit keeps them."
            ),
        ),
        Skip::Newer { .. } => (
            format!("This edit needs a newer {name}"),
            format!(
                "It was made with a newer version of {name} than the one here. Its changes are left out until it's updated; the edit keeps them."
            ),
        ),
        Skip::GpuLost => (
            format!("{name} stopped the GPU"),
            format!(
                "The GPU stopped responding while {name} ran, so it's skipped for now. Its changes are left out; the edit keeps them. Retry runs it again."
            ),
        ),
        Skip::Unmigrated { .. } => (
            format!("{name} can't read this edit"),
            format!(
                "This edit was made with an older version of {name}, and updating its settings failed. Its changes are left out; the edit keeps them."
            ),
        ),
    };
    let mut buttons = vec![
        dialog_button(
            crate::Look::of(s),
            "missing-close",
            "Close",
            DialogTone::Secondary,
        )
        .on_press(|s: &mut State| {
            close_missing(s);
        }),
    ];
    if why == Skip::GpuLost {
        buttons.push(
            dialog_button(
                crate::Look::of(s),
                "missing-retry",
                "Retry",
                DialogTone::Primary,
            )
            .on_press(move |s: &mut State| crate::gpu_loss::retry(s, id)),
        );
    } else if let Some(address) = ts::source_listing(s, &tool) {
        let source = s
            .sources
            .source(&address)
            .map(Source::name)
            .unwrap_or_default();
        let installing = s.sources.installing.contains(&tool);
        let b = dialog_button(
            crate::Look::of(s),
            "missing-install",
            &if installing {
                "Installing…".into()
            } else {
                format!("Install from {source}")
            },
            DialogTone::Primary,
        );
        buttons.push(if installing {
            b.unavailable()
        } else {
            b.on_press(move |s: &mut State| ts::install(s, &address, &tool))
        });
    }
    let body = vec![text(body).font(type_::BODY).color(t.text_secondary).wrap()];
    let card = dialog_card(
        crate::Look::of(s),
        "missing-dialog",
        title.clone(),
        &title,
        body,
        buttons,
    )
    .modal(true, |s: &mut State| {
        close_missing(s);
    });
    Some(crate::modal_layers(
        crate::Look::of(s),
        "missing",
        crate::Scrim::Dialog,
        card,
        avoid,
    ))
}

pub(crate) mod keys {
    pub(crate) const SETTINGS_SOURCE_REMOVE: &str = "settings-source-remove";
    pub(crate) const SETTINGS_SOURCE_UPDATE_ALL: &str = "settings-source-update-all";
    pub(crate) const SETTINGS_SOURCES_ADD: &str = "settings-sources-add";
    pub(crate) const SETTINGS_SOURCES_FIELD: &str = "settings-sources-field";
    pub(crate) const SETTINGS_SOURCES_LOOK: &str = "settings-sources-look";
    pub(crate) const SETTINGS_SOURCES_OK: &str = "settings-sources-ok";
    pub(crate) const SETTINGS_SOURCES_OFFERS: &str = "settings-sources-offers";
    pub(crate) const SETTINGS_SOURCES_PREVIEW: &str = "settings-sources-preview";
    pub(crate) const SETTINGS_SOURCES_STATUS: &str = "settings-sources-status";

    pub(crate) fn offer(id: &str) -> String {
        format!("settings-sources-offer-{id}")
    }
}
