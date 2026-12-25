use crate::DialogTone;
use crate::UiIcon;
use crate::Unavailable;
use crate::export::{BitDepthChoice, ExportChoice, ExportQuality, FileFormat, SharpenChoice};
use crate::haptics::Feel;
use crate::value_entry::{dialog_button, dialog_field};
use crate::{ButtonFeel, IntoButton};
use crate::{State, icon, segment_button, segmented_control, takes_presses};
use prism_core::{DynamicRange, ExportSize, ExportSpace, SharpenAmount, SharpenMedium};
use rune::tok::{self, TextStyle, type_};
use rune::{El, InputMode, ScrollSpec, TextEdit, col, el, row, text, text_input};

#[derive(Clone, Debug)]
pub(crate) struct Panel {
    pub(crate) choice: ExportChoice,
    pub(crate) warned: bool,
}

pub(crate) type Apply = fn(&mut State, &dyn Fn(&mut ExportChoice));

#[derive(Default)]
pub(crate) struct ExportForm {
    panel: Option<Panel>,
    name: TextEdit,
    edge: Option<TextEdit>,
}

impl ExportForm {
    pub(crate) fn is_open(&self) -> bool {
        self.panel.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EdgeEntry {
    ExportPanel,
    SettingsSizeDialog,
}

impl EdgeEntry {
    pub(crate) fn of(self, s: &State) -> Option<&TextEdit> {
        match self {
            Self::ExportPanel => s.export_form.edge.as_ref(),
            Self::SettingsSizeDialog => s.lib.settings.size_edge.as_ref(),
        }
    }

    pub(crate) fn of_mut(self, s: &mut State) -> &mut Option<TextEdit> {
        match self {
            Self::ExportPanel => &mut s.export_form.edge,
            Self::SettingsSizeDialog => &mut s.lib.settings.size_edge,
        }
    }

    #[cfg(test)]
    pub(crate) fn type_into(self, s: &mut State, text: &str) {
        *self.of_mut(s) = Some(TextEdit::new(text));
    }
}

#[derive(Default)]
struct ExportsUnderWay {
    the_quit_that_waits_for_them: std::sync::OnceLock<rune::QuitCleanup>,
}

pub(crate) struct Exporting {
    under_way: std::sync::Arc<ExportsUnderWay>,
    job: crate::jobs::Background<Result<crate::ExportOut, String>>,
    source: Option<prism_core::edit::SourceId>,
}

impl Exporting {
    pub(crate) fn new(wake: &crate::jobs::AppWake) -> Self {
        Self {
            under_way: Default::default(),
            job: wake.background(),
            source: None,
        }
    }

    pub(crate) fn a_quit_waits_for<T>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> impl FnOnce() -> T + Send + 'static {
        let under_way = self.under_way.clone();
        move || {
            let _until_the_work_ends = under_way;
            work()
        }
    }

    pub(crate) fn quit_once_none_is_under_way(&mut self, quit: rune::QuitCleanup) {
        let under_way = std::mem::take(&mut self.under_way);
        let first = under_way.the_quit_that_waits_for_them.set(quit).is_ok();
        assert!(first, "each quit takes the exports under way with it");
    }

    pub(crate) fn of(&self) -> Option<&prism_core::edit::SourceId> {
        self.source.as_ref()
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.job.in_flight()
    }

    pub(crate) fn start(
        &mut self,
        source: prism_core::edit::SourceId,
        work: impl FnOnce() -> Result<crate::ExportOut, String> + Send + 'static,
    ) {
        self.source = Some(source);
        self.job.request(self.a_quit_waits_for(work));
    }

    pub(crate) fn take_finished(&mut self) -> Option<Result<crate::ExportOut, String>> {
        let finished = self.job.take()?;
        self.source = None;
        Some(finished)
    }

    pub(crate) fn abandon(&mut self) {
        self.job.cancel();
        self.source = None;
    }
}

pub(crate) fn choice_for(s: &State, range: DynamicRange) -> ExportChoice {
    let mut choice = s.settings.export_choice(range);
    if choice.format == FileFormat::Heic && !s.lib.media.heic_supported() {
        choice.format = FileFormat::Jpeg;
    }
    choice
}

pub(crate) fn open(s: &mut State, stem: &str) {
    let choice = choice_for(s, crate::dynamic_range::of_the_photo(s));
    let mut name = TextEdit::new(stem.to_string());
    name.anchor = 0;
    name.focus = name.text.len();
    s.export_form.name = name;
    s.export_form.edge = None;
    s.export_form.panel = Some(Panel {
        choice,
        warned: false,
    });
}

pub(crate) fn missing(s: &State) -> usize {
    match (s.engine.get(), s.session.doc.rec()) {
        (Some(eng), Some(rec)) => eng.skipped(rec).len(),
        _ => 0,
    }
}

pub(crate) fn missing_text(n: usize) -> String {
    match n {
        1 => "1 tool is missing and will be left out.".into(),
        n => format!("{n} tools are missing and will be left out."),
    }
}

pub(crate) fn close(s: &mut State) -> bool {
    s.export_form.edge = None;
    s.export_form.panel.take().is_some()
}

fn apply_panel(s: &mut State, f: &dyn Fn(&mut ExportChoice)) {
    if let Some(p) = s.export_form.panel.as_mut() {
        f(&mut p.choice);
    }
}

fn export_the_photo_as(s: &mut State, range: DynamicRange) {
    crate::dynamic_range::set(s, range);
    let default = choice_for(s, range);
    apply_panel(s, &|c| {
        c.format = default.format;
        c.space = default.space;
    });
}

fn blocked(s: &State) -> Option<&'static str> {
    if s.export_running() {
        return Some("An export is still running");
    }
    s.export_form
        .edge
        .as_ref()
        .and_then(|e| edge_error(&e.text))
}

fn export(s: &mut State) {
    if blocked(s).is_some() {
        return;
    }
    if missing(s) > 0
        && let Some(p) = s.export_form.panel.as_mut().filter(|p| !p.warned)
    {
        p.warned = true;
        return;
    }
    commit_edge(s, EdgeEntry::ExportPanel, apply_panel);
    let Some(p) = s.export_form.panel.take() else {
        return;
    };
    s.export_form.edge = None;
    let name = s.export_form.name.text.clone();
    s.export(p.choice, &name);
}

pub(crate) const LONG_EDGE_PRESETS: [u32; 3] = [4096, 2048, 1080];
const MIN_LONG_EDGE: u32 = 16;
const MAX_LONG_EDGE: u32 = 65535;

pub(crate) fn is_custom(size: ExportSize) -> bool {
    matches!(size, ExportSize::LongEdge(px) if !LONG_EDGE_PRESETS.contains(&px))
}

pub(crate) fn edge_error(text: &str) -> Option<&'static str> {
    let t = text.trim();
    if t.is_empty() {
        return Some("Type the long edge in pixels");
    }
    match t.parse::<u32>() {
        Ok(px) if (MIN_LONG_EDGE..=MAX_LONG_EDGE).contains(&px) => None,
        Ok(_) => Some("The long edge is 16 to 65535 pixels"),
        Err(_) => Some("Whole pixels only, like 3000"),
    }
}

pub(crate) fn commit_edge(s: &mut State, entry: EdgeEntry, apply: Apply) {
    let Some(px) = entry
        .of(s)
        .filter(|e| edge_error(&e.text).is_none())
        .and_then(|e| e.text.trim().parse::<u32>().ok())
    else {
        return;
    };
    apply(s, &|c| c.size = ExportSize::LongEdge(px));
    if let Some(e) = entry.of_mut(s) {
        *e = TextEdit::new(px.to_string());
    }
}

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
        .children(hint.map(|h| text(h).font(type_::LABEL).color(t.text_secondary).wrap()))
        .children(why.map(|w| {
            text(w)
                .key(crate::settings_ui::keys::na(&key))
                .font(type_::LABEL)
                .color(t.text_secondary)
                .role("note")
                .wrap()
        }))
        .children(control)
}

const SHARPENING_MEDIUMS_PER_ROW: usize = 2;
const COLOUR_SPACES_PER_ROW: usize = 3;

fn segments(buttons: Vec<El>, per_row: usize) -> El {
    let mut rows = Vec::new();
    let mut it = buttons.into_iter().peekable();
    while it.peek().is_some() {
        rows.push(segmented_control(it.by_ref().take(per_row).collect()));
    }
    col().w_full().gap(4.0).children(rows)
}

pub(crate) struct Qualities {
    pub(crate) offered: Vec<ExportQuality>,
    pub(crate) shown: ExportQuality,
}

pub(crate) struct Spaces {
    pub(crate) offered: Vec<ExportSpace>,
    pub(crate) shown: ExportSpace,
}

pub(crate) struct ExportRules {
    pub(crate) formats: Vec<FileFormat>,
    pub(crate) quality: Result<Qualities, String>,
    pub(crate) high_depth: Result<&'static str, String>,
    pub(crate) space: Result<Spaces, &'static str>,
    pub(crate) sharpening: Option<(SharpenMedium, SharpenAmount)>,
}

pub(crate) const HEIC_IS_SRGB: &str = "HEIC is exported in sRGB.";
pub(crate) const SHARPENING_IS_OFF: &str = "Output sharpening is off.";

impl ExportRules {
    pub(crate) fn of(c: &ExportChoice, heic_supported: bool) -> Self {
        let fmt = c.format;
        let range = c.dynamic_range();
        let high_depth = fmt
            .high_depth()
            .ok_or_else(|| format!("{} is 8-bit only.", fmt.label()));
        let quality = match fmt.lossy() {
            true => Ok(Qualities {
                offered: ExportQuality::ALL
                    .into_iter()
                    .filter(|&q| q != ExportQuality::Lossless || fmt.has_lossless())
                    .collect(),
                shown: match c.quality {
                    ExportQuality::Lossless if !fmt.has_lossless() => ExportQuality::Maximum,
                    q => q,
                },
            }),
            false => Err(format!(
                "{} is lossless: quality doesn't apply.",
                fmt.label()
            )),
        };
        Self {
            formats: FileFormat::ALL
                .into_iter()
                .filter(|&f| f != FileFormat::Heic || heic_supported)
                .filter(|f| f.holds(range))
                .collect(),
            quality,
            high_depth: high_depth.and_then(|high| match range {
                DynamicRange::Sdr => Ok(high),
                DynamicRange::Hdr => Err(format!("HDR is exported at {high}.")),
            }),
            space: match fmt {
                FileFormat::Heic => Err(HEIC_IS_SRGB),
                _ => Ok(Spaces {
                    offered: ExportSpace::ALL
                        .into_iter()
                        .filter(|sp| sp.dynamic_range() == range && fmt.supports(*sp))
                        .collect(),
                    shown: c.effective_space(),
                }),
            },
            sharpening: match c.sharpen {
                SharpenChoice::Off => None,
                SharpenChoice::On(m, a) => Some((m, a)),
            },
        }
    }
}

pub(crate) fn options(
    s: &State,
    c: &ExportChoice,
    heic: bool,
    prefix: &str,
    apply: Apply,
) -> Vec<El> {
    let k = |name: &str| format!("{prefix}-{name}");
    let fmt = c.format;
    let rules = ExportRules::of(c, heic);

    let formats = rules
        .formats
        .iter()
        .map(|&f| {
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

    let quality = rules.quality.map(|q| {
        let buttons = q
            .offered
            .iter()
            .map(|&quality| {
                segment_button(
                    k(&format!("quality-{}", quality_key(quality))),
                    quality.label(),
                    q.shown == quality,
                )
                .on_press(move |s: &mut State| apply(s, &|c| c.quality = quality))
            })
            .collect();
        segmented_control(buttons)
    });
    let quality = group(k("quality"), "Quality", None, quality);

    let depth = rules.high_depth.map(|high| {
        segmented_control(vec![
            segment_button(k("depth-8"), "8-bit", c.depth == BitDepthChoice::Eight)
                .on_press(move |s: &mut State| apply(s, &|c| c.depth = BitDepthChoice::Eight)),
            segment_button(k("depth-high"), high, c.depth == BitDepthChoice::High)
                .on_press(move |s: &mut State| apply(s, &|c| c.depth = BitDepthChoice::High)),
        ])
    });
    let depth = group(k("depth"), "Bit depth", None, depth);

    let size = group(
        k("size"),
        "Size",
        Some("Long edge in pixels. Photos are never enlarged.".into()),
        Ok(size_control(s, c, prefix, apply)),
    );

    let space = rules.space.map_err(String::from).map(|spaces| {
        segments(
            spaces
                .offered
                .iter()
                .map(|&sp| {
                    segment_button(
                        k(&format!("space-{}", space_key(sp))),
                        space_label(sp),
                        spaces.shown == sp,
                    )
                    .on_press(move |s: &mut State| apply(s, &|c| c.space = sp))
                })
                .collect(),
            COLOUR_SPACES_PER_ROW,
        )
    });
    let space = group(k("space"), "Colour space", None, space);

    let medium = rules.sharpening.map(|(m, _)| m);
    let amount = rules.sharpening.map_or(SharpenAmount::Standard, |(_, a)| a);
    let mut mediums = vec![
        segment_button(k("sharpen-off"), "Off", medium.is_none())
            .on_press(move |s: &mut State| apply(s, &|c| c.sharpen = SharpenChoice::Off)),
    ];
    mediums.extend(SharpenMedium::ALL.into_iter().map(|m| {
        segment_button(
            k(&format!("sharpen-{}", medium_key(m))),
            medium_label(m),
            medium == Some(m),
        )
        .on_press(move |s: &mut State| {
            apply(s, &|c| {
                let a = match c.sharpen {
                    SharpenChoice::On(_, a) => a,
                    SharpenChoice::Off => SharpenAmount::Standard,
                };
                c.sharpen = SharpenChoice::On(m, a)
            })
        })
    }));
    let amounts = medium.map(|m| {
        segmented_control(
            SharpenAmount::ALL
                .into_iter()
                .map(|a| {
                    segment_button(
                        k(&format!("amount-{}", amount_key(a))),
                        amount_label(a),
                        amount == a,
                    )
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
            .child(segments(mediums, SHARPENING_MEDIUMS_PER_ROW))
            .children(amounts)),
    );

    let location = group(
        k("location"),
        "Keep location",
        Some("Keep the original's GPS position in the file.".into()),
        Ok(switch(k("location"), c.keep_location, move |s, on| {
            apply(s, &|c| c.keep_location = on)
        })),
    );
    vec![format, quality, depth, size, space, sharpen, location]
}

pub(crate) fn edge_field(s: &State, prefix: &str, entry: EdgeEntry, apply: Apply) -> Vec<El> {
    let t = tok::theme(true);
    let error = entry.of(s).and_then(|e| edge_error(&e.text));
    let field = entry.of(s).map(|edge| {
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
            .on_edit(move |s: &mut State| entry.of_mut(s).get_or_insert_default())
            .on_submit(move |s: &mut State, _| commit_edge(s, entry, apply));
        dialog_field(crate::Look::of(s), input, valid)
    });
    let error = error.map(|e| {
        text(e)
            .key(format!("{prefix}-size-error"))
            .font(type_::LABEL)
            .color(crate::DANGER)
            .role("alert")
            .wrap()
    });
    field.into_iter().chain(error).collect()
}

fn size_control(s: &State, c: &ExportChoice, prefix: &str, apply: Apply) -> El {
    let custom_open = s.export_form.edge.is_some();
    let current = c.size;
    let preset = |px| !custom_open && c.size == ExportSize::LongEdge(px);
    let mut buttons = vec![
        segment_button(
            format!("{prefix}-size-original"),
            "Original",
            !custom_open && c.size == ExportSize::Original,
        )
        .on_press(move |s: &mut State| {
            s.export_form.edge = None;
            apply(s, &|c| c.size = ExportSize::Original)
        }),
    ];
    buttons.extend(LONG_EDGE_PRESETS.into_iter().map(|px| {
        segment_button(format!("{prefix}-size-{px}"), &px.to_string(), preset(px)).on_press(
            move |s: &mut State| {
                s.export_form.edge = None;
                apply(s, &|c| c.size = ExportSize::LongEdge(px))
            },
        )
    }));
    buttons.push(
        segment_button(
            format!("{prefix}-size-custom"),
            "Custom",
            custom_open || is_custom(c.size),
        )
        .on_press(move |s: &mut State| {
            if s.export_form.edge.is_none() {
                let start = match current {
                    ExportSize::LongEdge(px) => px.to_string(),
                    ExportSize::Original => String::new(),
                };
                s.export_form.edge = Some(TextEdit::new(start));
            }
        }),
    );
    col()
        .w_full()
        .gap(6.0)
        .child(segments(buttons, 3))
        .children(edge_field(s, prefix, EdgeEntry::ExportPanel, apply))
}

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

pub(crate) fn space_key(s: ExportSpace) -> &'static str {
    match s {
        ExportSpace::Srgb => "srgb",
        ExportSpace::Rec709Gamma22 => "rec709-22",
        ExportSpace::Rec709Gamma24 => "rec709-24",
        ExportSpace::DisplayP3 => "p3",
        ExportSpace::Rec2020 => "rec2020",
        ExportSpace::Rec2100Pq => "pq",
        ExportSpace::Rec2100Hlg => "hlg",
    }
}

pub(crate) fn space_label(s: ExportSpace) -> &'static str {
    match s {
        ExportSpace::Srgb => "sRGB",
        ExportSpace::Rec709Gamma22 => "Rec. 709 (2.2)",
        ExportSpace::Rec709Gamma24 => "Rec. 709 (2.4)",
        ExportSpace::DisplayP3 => "Display P3",
        ExportSpace::Rec2020 => "Rec. 2020",
        ExportSpace::Rec2100Pq => "Rec. 2100 PQ",
        ExportSpace::Rec2100Hlg => "Rec. 2100 HLG",
    }
}

pub(crate) fn medium_key(m: SharpenMedium) -> &'static str {
    match m {
        SharpenMedium::Screen => "screen",
        SharpenMedium::MattePaper => "matte",
        SharpenMedium::GlossyPaper => "glossy",
    }
}

pub(crate) fn medium_label(m: SharpenMedium) -> &'static str {
    match m {
        SharpenMedium::Screen => "Screen",
        SharpenMedium::MattePaper => "Matte paper",
        SharpenMedium::GlossyPaper => "Glossy paper",
    }
}

pub(crate) fn amount_key(a: SharpenAmount) -> &'static str {
    match a {
        SharpenAmount::Low => "low",
        SharpenAmount::Standard => "standard",
        SharpenAmount::High => "high",
    }
}

pub(crate) fn amount_label(a: SharpenAmount) -> &'static str {
    match a {
        SharpenAmount::Low => "Low",
        SharpenAmount::Standard => "Standard",
        SharpenAmount::High => "High",
    }
}

pub(crate) fn panel(s: &State, avoid: [f32; 2]) -> Option<[El; 2]> {
    let p = s.export_form.panel.as_ref()?;
    let t = tok::theme(true);
    let scrim = crate::scrim(crate::Look::of(s), "export", crate::Scrim::Sheet);
    let header = row()
        .w_full()
        .h(48.0)
        .center_y()
        .child(text("Export").font(type_::TITLE).color(t.text).grow(1.0))
        .child(
            el().size(44.0, 44.0)
                .radius(12.0)
                .center()
                .hover(t.hover)
                .press(t.press)
                .into_button("export-close", "Close", ButtonFeel::Plain)
                .el()
                .child(icon(s, UiIcon::Close, 20.0))
                .on_press(|s: &mut State| {
                    close(s);
                }),
        );
    let Form {
        options,
        name,
        footer,
    } = form(s, p);
    let body = col()
        .key(crate::export_ui::keys::EXPORT_OPTIONS)
        .w_full()
        .shrink()
        .min_h(0.0)
        .children(options)
        .child(name)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let card = takes_presses(col())
        .key(crate::export_ui::keys::EXPORT_PANEL)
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
        .child(
            el().w_full()
                .grow(1.0)
                .into_button("export-outside", "Close export", ButtonFeel::Plain)
                .el()
                .on_press(|s: &mut State| {
                    close(s);
                }),
        );
    Some([scrim, layer])
}

fn dynamic_range_group(s: &State, shown: DynamicRange) -> El {
    let button = |range, key: &str, label| {
        segment_button(format!("export-range-{key}"), label, shown == range)
            .on_press(move |s: &mut State| export_the_photo_as(s, range))
    };
    let previewed_in_sdr =
        shown == DynamicRange::Hdr && !crate::dynamic_range::the_screen_shows_hdr(s);
    group(
        "export-range".into(),
        "Dynamic range",
        previewed_in_sdr.then(|| HDR_IS_ONLY_IN_THE_FILE.into()),
        Ok(segmented_control(vec![
            button(DynamicRange::Sdr, "sdr", "SDR"),
            button(DynamicRange::Hdr, "hdr", "HDR"),
        ])),
    )
}

pub(crate) const HDR_IS_ONLY_IN_THE_FILE: &str =
    "This screen shows the photo in SDR. The exported file is HDR.";

struct Form {
    options: Vec<El>,
    name: El,
    footer: El,
}

fn form(s: &State, p: &Panel) -> Form {
    let t = tok::theme(true);
    let heic = s.lib.media.heic_supported();
    let ext = p.choice.format.extension();
    let name = text_input(&s.export_form.name, TextStyle::new(17.0, 500.0))
        .key("export-name-field")
        .single_line()
        .label("File name")
        .placeholder("photo".to_string(), t.text_secondary)
        .color(t.text)
        .grow(1.0)
        .on_edit(|s: &mut State| &mut s.export_form.name)
        .on_submit(|s: &mut State, _| export(s));
    let name = col()
        .key("export-name")
        .w_full()
        .gap(6.0)
        .py(8.0)
        .child(text("File name").font(type_::TITLE).color(t.text))
        .child(dialog_field(
            crate::Look::of(s),
            row().w_full().center_y().gap(4.0).child(name).child(
                text(format!(".{ext}"))
                    .font(type_::BODY)
                    .color(t.text_secondary),
            ),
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
    let missing = missing(s);
    let warned = p.warned && missing > 0;
    let why = match blocked(s) {
        Some(b) => Some(("export-blocked", b.to_string())),
        None => warned.then(|| ("export-missing", missing_text(missing))),
    };
    let go = dialog_button(
        crate::Look::of(s),
        "export-go",
        if warned { "Export anyway" } else { "Export" },
        DialogTone::Primary,
    );
    let go = match blocked(s) {
        Some(_) => go.unavailable(),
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
    let mut choices = vec![dynamic_range_group(s, p.choice.dynamic_range())];
    choices.extend(options(s, &p.choice, heic, "export", apply_panel));
    Form {
        options: choices,
        name,
        footer,
    }
}

pub(crate) fn sidebar(s: &State) -> Option<El> {
    let p = s.export_form.panel.as_ref()?;
    let Form {
        options,
        name,
        footer,
    } = form(s, p);
    Some(
        col()
            .key(crate::export_ui::keys::EXPORT_OPTIONS)
            .w_full()
            .children(options)
            .child(name)
            .child(footer),
    )
}

#[cfg(test)]
mod tests;

pub(crate) fn poll(s: &mut State) -> crate::needs::Needs {
    let Some(r) = s.exporting.take_finished() else {
        return crate::needs::Needs::NOTHING;
    };
    match r {
        Ok(out) => {
            let saved = format!("Exported {} to {}", out.name, out.location);
            match out.warning {
                Some(w) => s.toast_what_happened(format!("{saved}. {w}"), crate::ToastKind::Error),
                None => {
                    s.feel(Feel::Done);
                    s.toast_what_happened(saved, crate::ToastKind::Info);
                }
            }
        }
        Err(e) => {
            if s.gpu_lost() {
                s.engine_lost();
            } else if s.engine.get().is_some() {
                s.toast_what_happened(format!("Export failed: {e}"), crate::ToastKind::Error);
            }
        }
    }
    crate::needs::Needs::REBUILD
}

pub(crate) mod keys {
    pub(crate) const EXPORT_OPTIONS: &str = "export-options";
    pub(crate) const EXPORT_PANEL: &str = "export-panel";
}
