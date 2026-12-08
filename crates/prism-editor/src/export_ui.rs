//! The export panel, and the export option pieces it shares with Settings.
//!
//! The panel hangs from the top of the editor: as tall as its content, up to the whole window,
//! its options scrolling when they don't fit. It starts from the Settings defaults
//! ([`crate::settings::Settings::export_choice`]) and the photo's name, and changes only its
//! own export. Options a format can't use are replaced by a line saying why (quality of a
//! lossless format, Re-editable outside JPEG, ...), so nothing silently does nothing.
//!
//! [`options`] builds the panel's controls for one [`ExportChoice`] and a way to change it.
//! Settings shows the defaults as settings rows instead ([`crate::settings_ui`]), sharing the
//! custom size field ([`edge_field`]) and the option keys.

use crate::export::{
    Amount, BitDepthChoice, ColorSpaceChoice, ExportChoice, ExportQuality, FileFormat, Medium,
    SharpenChoice, SizeChoice,
};
use crate::value_entry::{dialog_button, dialog_field};
use crate::{State, icon, segment_button, segmented_control, takes_presses};
use rune::tok::{self, TextStyle, type_};
use rune::{Color, El, InputMode, ScrollSpec, TextEdit, col, el, row, text, text_input};

/// The open export panel.
#[derive(Clone, Debug)]
pub(crate) struct Panel {
    /// This export's options (the file name is [`State::export_name`]).
    pub(crate) choice: ExportChoice,
    /// Export was pressed once with tools missing ([`missing`]): the panel says they will be
    /// left out, and the next press exports.
    pub(crate) warned: bool,
}

/// Changes the [`ExportChoice`] a set of [`options`] shows: `f` is applied to it.
pub(crate) type Apply = fn(&mut State, &dyn Fn(&mut ExportChoice));

/// Opens the panel on `choice` with `stem` as the file name. A HEIC default where this device
/// can't encode HEIC starts as JPEG.
pub(crate) fn open(s: &mut State, mut choice: ExportChoice, stem: &str) {
    if choice.format == FileFormat::Heic && !s.lib.media.heic_supported() {
        choice.format = FileFormat::Jpeg;
    }
    let mut name = TextEdit::new(stem.to_string());
    name.anchor = 0;
    name.focus = name.text.len();
    s.export_name = name;
    s.export_edge = None;
    s.export_panel = Some(Panel {
        choice,
        warned: false,
    });
}

/// How many tools of the open photo's edit render leaves out (missing, or older than the
/// edit: [`prism_core::Engine::skipped`]).
pub(crate) fn missing(s: &State) -> usize {
    match (&s.engine, &s.rec) {
        (Some(eng), Some(rec)) => eng.skipped(rec).len(),
        _ => 0,
    }
}

/// What the panel says before exporting an edit with tools left out.
pub(crate) fn missing_text(n: usize) -> String {
    match n {
        1 => "1 tool is missing and will be left out.".into(),
        n => format!("{n} tools are missing and will be left out."),
    }
}

/// Closes the panel. False when it wasn't open.
pub(crate) fn close(s: &mut State) -> bool {
    s.export_edge = None;
    s.export_panel.take().is_some()
}

/// Applies `f` to the panel's choice.
fn apply_panel(s: &mut State, f: &dyn Fn(&mut ExportChoice)) {
    if let Some(p) = s.export_panel.as_mut() {
        f(&mut p.choice);
    }
}

/// Why the panel's Export can't run now: an export still running, or a custom size that
/// isn't a size.
fn blocked(s: &State) -> Option<&'static str> {
    if s.export_running() {
        return Some("An export is still running");
    }
    s.export_edge.as_ref().and_then(|e| edge_error(&e.text))
}

/// The panel's Export: takes a typed custom size, then exports and closes. Nothing happens
/// while [`blocked`] (the panel says why). With tools missing, the first press asks first:
/// the panel says they will be left out.
fn export(s: &mut State) {
    if blocked(s).is_some() {
        return;
    }
    if missing(s) > 0
        && let Some(p) = s.export_panel.as_mut().filter(|p| !p.warned)
    {
        p.warned = true;
        return;
    }
    commit_edge(s, apply_panel);
    let Some(p) = s.export_panel.take() else {
        return;
    };
    s.export_edge = None;
    let name = s.export_name.text.clone();
    s.export(p.choice, &name);
}

/// What is wrong with the typed custom long edge `text`, if anything.
pub(crate) fn edge_error(text: &str) -> Option<&'static str> {
    let t = text.trim();
    if t.is_empty() {
        return Some("Type the long edge in pixels");
    }
    match t.parse::<u32>() {
        Ok(px) if (SizeChoice::MIN_EDGE..=SizeChoice::MAX_EDGE).contains(&px) => None,
        Ok(_) => Some("The long edge is 16 to 65535 pixels"),
        Err(_) => Some("Whole pixels only, like 3000"),
    }
}

/// Takes the custom long edge typed in [`State::export_edge`] when it is valid ([`edge_error`]
/// says why not, under the field). Return in the field takes it, and so do the panel's Export
/// and the OK of Settings' size dialog; text that isn't a size leaves the size as it was.
pub(crate) fn commit_edge(s: &mut State, apply: Apply) {
    let Some(px) = s
        .export_edge
        .as_ref()
        .filter(|e| edge_error(&e.text).is_none())
        .and_then(|e| e.text.trim().parse::<u32>().ok())
    else {
        return;
    };
    apply(s, &|c| c.size = SizeChoice::LongEdge(px));
    if let Some(e) = s.export_edge.as_mut() {
        *e = TextEdit::new(px.to_string());
    }
}

/// One option: its title, a line about it, and its control, or why it doesn't apply.
fn group(key: String, title: &str, hint: Option<String>, control: Result<El, String>) -> El {
    let t = tok::theme(true);
    let (control, why) = match control {
        Ok(c) => (Some(c), None),
        Err(why) => (None, Some(why)),
    };
    col()
        .key(key.clone())
        .w_full()
        .gap(6.0)
        .py(8.0)
        .child(text(title.to_string()).font(type_::TITLE).color(t.text))
        .children(hint.map(|h| {
            text(h)
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap()
        }))
        .children(why.map(|w| {
            text(w)
                .key(format!("{key}-na"))
                .font(type_::LABEL)
                .color(t.text_secondary)
                .role("note")
                .wrap()
        }))
        .children(control)
}

/// Segmented rows of at most `per_row` buttons.
fn segments(buttons: Vec<El>, per_row: usize) -> El {
    let mut rows = Vec::new();
    let mut it = buttons.into_iter().peekable();
    while it.peek().is_some() {
        rows.push(segmented_control(it.by_ref().take(per_row).collect()));
    }
    col().w_full().gap(4.0).children(rows)
}

/// The export options for `c`, keyed `{prefix}-...`. `heic` offers HEIC (the device has an
/// HEVC encoder). Each control applies its change through `apply`.
pub(crate) fn options(s: &State, c: &ExportChoice, heic: bool, prefix: &str, apply: Apply) -> Vec<El> {
    let k = |name: &str| format!("{prefix}-{name}");
    let fmt = c.format;

    let formats = FileFormat::ALL
        .into_iter()
        .filter(|&f| f != FileFormat::Heic || heic)
        .map(|f| {
            segment_button(k(&format!("format-{}", f.extension())), f.label(), fmt == f)
                .on_press(move |s: &mut State| apply(s, &|c| c.format = f))
        })
        .collect();
    let format = group(
        k("format"),
        "Format",
        fmt.note().map(str::to_string),
        Ok(segments(formats, 4)),
    );

    let quality = if fmt.lossy() {
        // Lossless chosen for a format without it exports at Maximum: show that.
        let shown = match c.quality {
            ExportQuality::Lossless if !fmt.has_lossless() => ExportQuality::Maximum,
            q => q,
        };
        let buttons = ExportQuality::ALL
            .into_iter()
            .filter(|&q| q != ExportQuality::Lossless || fmt.has_lossless())
            .map(|q| {
                segment_button(k(&format!("quality-{}", quality_key(q))), q.label(), shown == q)
                    .on_press(move |s: &mut State| apply(s, &|c| c.quality = q))
            })
            .collect();
        Ok(segmented_control(buttons))
    } else {
        Err(format!("{} is lossless: quality doesn't apply.", fmt.label()))
    };
    let quality = group(k("quality"), "Quality", None, quality);

    let depth = match fmt.high_depth() {
        Some(high) => Ok(segmented_control(vec![
            segment_button(k("depth-8"), "8-bit", c.depth == BitDepthChoice::Eight)
                .on_press(move |s: &mut State| apply(s, &|c| c.depth = BitDepthChoice::Eight)),
            segment_button(k("depth-high"), high, c.depth == BitDepthChoice::High)
                .on_press(move |s: &mut State| apply(s, &|c| c.depth = BitDepthChoice::High)),
        ])),
        None => Err(format!("{} is 8-bit only.", fmt.label())),
    };
    let depth = group(k("depth"), "Bit depth", None, depth);

    let size = group(
        k("size"),
        "Size",
        Some("Long edge in pixels. Photos are never enlarged.".into()),
        Ok(size_control(s, c, prefix, apply)),
    );

    let space = if fmt == FileFormat::Heic {
        Err("HEIC is exported in sRGB.".into())
    } else {
        Ok(segmented_control(
            ColorSpaceChoice::ALL
                .into_iter()
                .map(|sp| {
                    segment_button(k(&format!("space-{}", space_key(sp))), sp.label(), c.space == sp)
                        .on_press(move |s: &mut State| apply(s, &|c| c.space = sp))
                })
                .collect(),
        ))
    };
    let space = group(k("space"), "Colour space", None, space);

    let medium = match c.sharpen {
        SharpenChoice::Off => None,
        SharpenChoice::On(m, _) => Some(m),
    };
    let amount = match c.sharpen {
        SharpenChoice::Off => Amount::Standard,
        SharpenChoice::On(_, a) => a,
    };
    let mut mediums = vec![
        segment_button(k("sharpen-off"), "Off", medium.is_none())
            .on_press(move |s: &mut State| apply(s, &|c| c.sharpen = SharpenChoice::Off)),
    ];
    mediums.extend(Medium::ALL.into_iter().map(|m| {
        segment_button(k(&format!("sharpen-{}", medium_key(m))), m.label(), medium == Some(m))
            .on_press(move |s: &mut State| {
                apply(s, &|c| {
                    let a = match c.sharpen {
                        SharpenChoice::On(_, a) => a,
                        SharpenChoice::Off => Amount::Standard,
                    };
                    c.sharpen = SharpenChoice::On(m, a)
                })
            })
    }));
    let amounts = medium.map(|m| {
        segmented_control(
            Amount::ALL
                .into_iter()
                .map(|a| {
                    segment_button(k(&format!("amount-{}", amount_key(a))), a.label(), amount == a)
                        .on_press(move |s: &mut State| {
                            apply(s, &|c| c.sharpen = SharpenChoice::On(m, a))
                        })
                })
                .collect(),
        )
    });
    let sharpen = group(
        k("sharpen"),
        "Output sharpening",
        Some("Sharpens for where the photo will be seen, after resizing.".into()),
        Ok(col()
            .w_full()
            .gap(4.0)
            // Two mediums a row: "Matte paper" and "Glossy paper" don't fit four abreast.
            .child(segments(mediums, 2))
            .children(amounts)),
    );

    let location = group(
        k("location"),
        "Keep location",
        Some("Keep the original's GPS position in the file. A re-editable export always carries its original unchanged, location included.".into()),
        Ok(switch(k("location"), c.keep_location, move |s, on| {
            apply(s, &|c| c.keep_location = on)
        })),
    );
    let reeditable = if fmt.reeditable() {
        Ok(switch(k("reeditable"), c.reeditable, move |s, on| {
            apply(s, &|c| c.reeditable = on)
        }))
    } else {
        Err("Only JPEGs can be re-editable.".into())
    };
    let reeditable = group(
        k("reeditable"),
        "Re-editable",
        Some("The JPEG keeps your edits and the original, so Prism can open it again to keep editing. Files get about twice as large; a RAW original is linked, not copied.".into()),
        reeditable,
    );

    vec![format, quality, depth, size, space, sharpen, location, reeditable]
}

/// The custom long edge field while one is being typed ([`State::export_edge`]), keyed
/// `{prefix}-size-field`, and under it what is wrong with the text (`{prefix}-size-error`).
/// Return takes the size through `apply`.
pub(crate) fn edge_field(s: &State, prefix: &str, apply: Apply) -> Vec<El> {
    let t = tok::theme(true);
    let error = s.export_edge.as_ref().and_then(|e| edge_error(&e.text));
    let field = s.export_edge.as_ref().map(|edge| {
        let valid = error.is_none();
        let input = text_input(edge, TextStyle::new(17.0, 500.0))
            .key(format!("{prefix}-size-field"))
            .single_line()
            .input_mode(InputMode::Numeric)
            .label("Long edge in pixels")
            .placeholder("Long edge in pixels".to_string(), t.text_secondary)
            .color(t.text)
            .w_full()
            .invalid(!valid)
            .on_edit(|s: &mut State| s.export_edge.get_or_insert_default())
            .on_submit(move |s: &mut State, _| commit_edge(s, apply));
        dialog_field(input, valid)
    });
    let error = error.map(|e| {
        text(e)
            .key(format!("{prefix}-size-error"))
            .font(type_::LABEL)
            .color(crate::value_entry::DANGER)
            .role("alert")
            .wrap()
    });
    field.into_iter().chain(error).collect()
}

/// Original, the preset long edges and Custom; Custom shows a field for the long edge.
fn size_control(s: &State, c: &ExportChoice, prefix: &str, apply: Apply) -> El {
    let custom_open = s.export_edge.is_some();
    let current = c.size;
    let preset = |px| !custom_open && c.size == SizeChoice::LongEdge(px);
    let mut buttons = vec![
        segment_button(
            format!("{prefix}-size-original"),
            "Original",
            !custom_open && c.size == SizeChoice::Original,
        )
        .on_press(move |s: &mut State| {
            s.export_edge = None;
            apply(s, &|c| c.size = SizeChoice::Original)
        }),
    ];
    buttons.extend(SizeChoice::PRESETS.into_iter().map(|px| {
        segment_button(format!("{prefix}-size-{px}"), &px.to_string(), preset(px)).on_press(
            move |s: &mut State| {
                s.export_edge = None;
                apply(s, &|c| c.size = SizeChoice::LongEdge(px))
            },
        )
    }));
    buttons.push(
        segment_button(
            format!("{prefix}-size-custom"),
            "Custom",
            custom_open || c.size.custom(),
        )
        .on_press(move |s: &mut State| {
            if s.export_edge.is_none() {
                let start = match current {
                    SizeChoice::LongEdge(px) => px.to_string(),
                    SizeChoice::Original => String::new(),
                };
                s.export_edge = Some(TextEdit::new(start));
            }
        }),
    );
    col()
        .w_full()
        .gap(6.0)
        .child(segments(buttons, 3))
        .children(edge_field(s, prefix, apply))
}

/// An On/Off switch.
fn switch(key: String, on: bool, set: impl Fn(&mut State, bool) + Clone + 'static) -> El {
    let off = set.clone();
    segmented_control(vec![
        segment_button(format!("{key}-on"), "On", on).on_press(move |s: &mut State| set(s, true)),
        segment_button(format!("{key}-off"), "Off", !on)
            .on_press(move |s: &mut State| off(s, false)),
    ])
}

pub(crate) fn quality_key(q: ExportQuality) -> &'static str {
    match q {
        ExportQuality::Smaller => "smaller",
        ExportQuality::High => "high",
        ExportQuality::Maximum => "maximum",
        ExportQuality::Lossless => "lossless",
    }
}

pub(crate) fn space_key(s: ColorSpaceChoice) -> &'static str {
    match s {
        ColorSpaceChoice::Srgb => "srgb",
        ColorSpaceChoice::DisplayP3 => "p3",
        ColorSpaceChoice::Rec2020 => "rec2020",
    }
}

pub(crate) fn medium_key(m: Medium) -> &'static str {
    match m {
        Medium::Screen => "screen",
        Medium::MattePaper => "matte",
        Medium::GlossyPaper => "glossy",
    }
}

pub(crate) fn amount_key(a: Amount) -> &'static str {
    match a {
        Amount::Low => "low",
        Amount::Standard => "standard",
        Amount::High => "high",
    }
}

/// The panel's layers while it is open: a scrim (a tap on it closes the panel) and the panel
/// hanging from the top. `avoid` is what covers the window's top and bottom (system bars, the
/// on-screen keyboard); the panel stays between.
pub(crate) fn panel(s: &State, avoid: [f32; 2]) -> Option<[El; 2]> {
    let p = s.export_panel.as_ref()?;
    let t = tok::theme(true);
    let heic = s.lib.media.heic_supported();
    let scrim = el()
        .key("export-scrim")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(Color::BLACK.alpha(0.45))
        .a11y_hidden();
    let header = row()
        .w_full()
        .h(48.0)
        .center_y()
        .child(
            text("Export")
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0),
        )
        .child(
            el().key("export-close")
                .size(44.0, 44.0)
                .radius(12.0)
                .center()
                .hover(t.hover)
                .press(t.press)
                .role("button")
                .label("Close")
                .child(icon(s, "ui:close", 20.0))
                .on_press(|s: &mut State| {
                    close(s);
                }),
        );
    let ext = p.choice.format.extension();
    let name = text_input(&s.export_name, TextStyle::new(17.0, 500.0))
        .key("export-name-field")
        .single_line()
        .label("File name")
        .placeholder("photo".to_string(), t.text_secondary)
        .color(t.text)
        .grow(1.0)
        .on_edit(|s: &mut State| &mut s.export_name)
        .on_submit(|s: &mut State, _| export(s));
    let name = col()
        .key("export-name")
        .w_full()
        .gap(6.0)
        .py(8.0)
        .child(text("File name").font(type_::TITLE).color(t.text))
        .child(dialog_field(
            row()
                .w_full()
                .center_y()
                .gap(4.0)
                .child(name)
                .child(text(format!(".{ext}")).font(type_::BODY).color(t.text_secondary)),
            true,
        ))
        .child(
            text(format!(
                "Saved to {}. A name already there gets a number added.",
                s.settings.export_location.label()
            ))
            .key("export-destination")
            .font(type_::LABEL)
            .color(t.text_secondary)
            .wrap(),
        );
    let body = col()
        .key("export-options")
        .w_full()
        .shrink()
        .min_h(0.0)
        .children(options(s, &p.choice, heic, "export", apply_panel))
        .child(name)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let missing = missing(s);
    let warned = p.warned && missing > 0;
    let why = match blocked(s) {
        Some(b) => Some(("export-blocked", b.to_string())),
        None => warned.then(|| ("export-missing", missing_text(missing))),
    };
    let go = dialog_button("export-go", if warned { "Export anyway" } else { "Export" }, true);
    let go = match blocked(s) {
        Some(_) => go.disabled(true).opacity(0.38),
        None => go.on_press(export),
    };
    let footer = row()
        .w_full()
        .pt(8.0)
        .gap(8.0)
        .center_y()
        .children(why.map(|(key, w)| {
            text(w)
                .key(key)
                .font(type_::LABEL)
                .color(t.text_secondary)
                .role("status")
                .wrap()
                .grow(1.0)
                .shrink()
        }))
        .child(el().grow(1.0))
        .child(go);
    let card = takes_presses(col())
        .key("export-panel")
        .role("dialog")
        .label("Export")
        .w_full()
        .max_w(560.0)
        .shrink()
        .min_h(0.0)
        .px(16.0)
        .pb(12.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(header)
        .child(body)
        .child(footer);
    let layer = col()
        .key("export-layer")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .pt(avoid[0])
        .pb(avoid[1])
        .items_center()
        .child(card)
        // Below the panel the scrim shows through; a tap there closes the panel. It gives way
        // when the panel needs the room.
        .child(
            el().key("export-outside")
                .w_full()
                .grow(1.0)
                .role("button")
                .label("Close export")
                .on_press(|s: &mut State| {
                    close(s);
                }),
        );
    Some([scrim, layer])
}

#[cfg(test)]
#[path = "export_ui_tests.rs"]
mod tests;
