use super::*;
use crate::UiIcon;
use crate::{Button, ButtonStyle};
use crate::{ButtonFeel, IntoButton};

pub(super) const INITIAL_LIBRARY_WIDTH: f32 = 390.0;
pub(super) const GRID_GAP: f32 = 2.0;
pub(super) const LIBRARY_GRID_ROOM_FOR_ADD_BUTTON: f32 = 96.0;
pub(super) const COULD_NOT_LOAD_ICON_PX: f32 = 20.0;
pub(super) const COULD_NOT_LOAD_ICON_OPACITY: f32 = 0.6;

pub(super) fn thumb_in(s: &State, frame: El, image: &TileImage, fit: SurfaceFit) -> El {
    let framed = frame.pixels_fit(&image.pixels, fit);
    if !image.could_not_load {
        return framed;
    }
    framed.center().child(
        icon(s, UiIcon::Alert, COULD_NOT_LOAD_ICON_PX)
            .key(crate::library_ui::keys::COULD_NOT_LOAD)
            .opacity(COULD_NOT_LOAD_ICON_OPACITY),
    )
}
pub(super) fn page(cx_area: [f32; 4], bar: El, body: El) -> El {
    let t = tok::theme(true);
    let [top, right, bottom, left] = cx_area;
    col()
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pl(left)
        .pb(bottom)
        .fill(t.bg)
        .child(bar)
        .child(body)
}

pub(super) fn top_bar(children: Vec<El>) -> El {
    row()
        .w_full()
        .px(4.0)
        .h(crate::HEADER_H)
        .center_y()
        .gap(2.0)
        .children(children)
}

pub(super) fn title(s: &str) -> El {
    text(s.to_string())
        .font(TextStyle::new(18.0, 600.0))
        .color(tok::theme(true).text)
        .role("heading")
        .nowrap()
}

pub(super) fn spacer() -> El {
    el().grow(1.0)
}

pub(super) fn cell(s: &State, key: String, cols: usize, image: &TileImage) -> El {
    let t = tok::theme(true);
    el().key(key)
        .w_frac(1.0 / cols as f32)
        .aspect_ratio(1.0)
        .padding(GRID_GAP / 2.0)
        .child(
            thumb_in(
                s,
                el().w_full().h_full().fill(t.card),
                image,
                SurfaceFit::Fill,
            )
            .a11y_hidden(),
        )
}

pub(super) fn grid<S: 'static>(
    key: &str,
    version: kept::Version,
    count: usize,
    cols: usize,
    bottom: f32,
    row_key: impl Fn(&S, usize) -> String + 'static,
    build_cell: impl Fn(&S, usize) -> El + 'static,
) -> El {
    let rows = count.div_ceil(cols);
    let est = crate::panel_width() / cols as f32;
    let build_cell = std::rc::Rc::new(build_cell);
    col()
        .w_full()
        .h_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .key(key.to_string())
                .w_full()
                .pb(bottom)
                .growth(GrowthSpec::default())
                .virtual_rows(
                    rows,
                    est,
                    move |s: &S, i| row_key(s, i).into(),
                    move |s: &S, i| {
                        let mut r = row().w_full();
                        for at in (i * cols)..((i + 1) * cols).min(count) {
                            r = r.child(build_cell(s, at));
                        }
                        r
                    },
                )
                .virtual_rows_version(version),
        )
}

pub(super) fn accent_button(key: &str, label: &str) -> El {
    value_entry::dialog_button(crate::Look::Touch, key, label, true)
}

pub(crate) fn library_view(s: &State, area: [f32; 4], scale: f32) -> El {
    let t = tok::theme(true);
    let lib = &s.lib;
    let shown = lib.shown(ShownQuery::EveryPlacedPhoto);
    let reading = lib.reading(ShownQuery::EveryPlacedPhoto);
    let mut bar = vec![el().w(12.0), title("Library"), spacer()];
    if lib.selecting {
        bar = vec![
            header_button(
                s,
                "library-select-done",
                UiIcon::Close,
                "Stop selecting",
                false,
            )
            .on_press(stop_selecting),
            title(&format!("{} selected", lib.selection.len())),
            spacer(),
            text_button("library-select-all", "Select all").on_press(select_all),
        ];
    } else {
        if !shown.photos.is_empty() && lib.batch.is_none() {
            bar.push(
                header_button(s, "library-select", UiIcon::Select, "Select photos", false)
                    .on_press(|s: &mut State| {
                        s.lib.selecting = true;
                        s.lib.selection.clear();
                    }),
            );
        }
        let updates = crate::tool_sources::has_updates(s);
        let label = if updates {
            "Settings, tool updates available"
        } else {
            "Settings"
        };
        bar.push(
            header_button(
                s,
                crate::library_ui::keys::LIBRARY_SETTINGS,
                UiIcon::Settings,
                label,
                false,
            )
            .children(updates.then(|| {
                el().key(crate::library_ui::keys::LIBRARY_SETTINGS_DOT)
                    .size(9.0, 9.0)
                    .radius(4.5)
                    .absolute(crate::HEADER_H - 16.0, 9.0)
                    .fill(tok::accent(0, true))
                    .a11y_hidden()
            }))
            .on_press(crate::settings_ui::open),
        );
    }
    let body = if shown.photos.is_empty() && reading > 0 {
        col()
            .key(crate::library_ui::keys::LIBRARY_EMPTY)
            .w_full()
            .grow(1.0)
            .center()
            .child(reading_line(reading))
    } else if shown.photos.is_empty() {
        col()
            .key(crate::library_ui::keys::LIBRARY_EMPTY)
            .w_full()
            .grow(1.0)
            .center()
            .gap(16.0)
            .px(32.0)
            .child(
                text("No photos yet")
                    .font(TextStyle::new(17.0, 600.0))
                    .color(t.text),
            )
            .child(
                text("Add photos from your phone to start editing.")
                    .font(type_::BODY)
                    .color(t.text_secondary)
                    .wrap(),
            )
    } else {
        el().w_full()
            .h_full()
            .child(bands_view(s, scale))
            .children((reading > 0).then(|| {
                reading_line(reading)
                    .px(16.0)
                    .py(6.0)
                    .fill(t.bg)
                    .pin(Some(0.0), Some(0.0), Some(0.0), None)
                    .paint_order(10)
            }))
    };
    let add = row()
        .pin(Some(16.0), None, Some(16.0), Some(16.0))
        .h(56.0)
        .px(20.0)
        .gap(10.0)
        .radius(18.0)
        .center()
        .fill(tok::accent(0, true))
        .press(t.press)
        .press_scale(0.96)
        .into_button(
            crate::library_ui::keys::LIBRARY_ADD,
            "Add photos",
            ButtonFeel::Plain,
        )
        .el()
        .paint_order(20)
        .child(icon(s, UiIcon::Import, 22.0).a11y_hidden())
        .child(
            text("Add photos")
                .font(TextStyle::new(15.0, 600.0))
                .color(Color::WHITE)
                .a11y_hidden(),
        )
        .on_press(open_picker);
    let mut stack = el().w_full().grow(1.0).min_h(0.0).child(body);
    if let Some(b) = &lib.batch {
        stack = stack.child(batch_bar(b));
    } else if lib.selecting {
        stack = stack.child(action_bar(s));
    } else {
        stack = stack.child(add);
    }
    let mut out_body = col().w_full().grow(1.0).min_h(0.0);
    if access_banner_shown(s) {
        out_body = out_body.child(crate::chrome::measures_toast_area(
            no_access_banner(s),
            crate::chrome::ToastAreaPart::LibraryAccessBanner,
        ));
    }
    let stack = out_body.child(stack);
    page(area, top_bar(bar), stack).children(confirm_layers(s, area))
}

fn reading_line(reading: usize) -> El {
    let t = tok::theme(true);
    text(format!("Reading {reading} photo{}…", plural(reading)))
        .key(crate::library_ui::keys::LIBRARY_READING)
        .font(type_::BODY)
        .color(t.text_secondary)
}

pub(super) fn confirm_layers(s: &State, area: [f32; 4]) -> Vec<El> {
    let lib = &s.lib;
    let n = lib.selection.len();
    let mut out = Vec::new();
    let cancel = |s: &mut State| s.lib.confirm = None;
    match lib.confirm {
        None => {}
        Some(LibraryConfirm::Delete) => {
            let card = dialog(
                "delete-dialog",
                &format!("Remove {n} photo{} from the library?", plural(n)),
                "Their edits are removed too. The originals stay on your phone.",
                "delete-cancel",
                "delete-ok",
                "Remove",
                cancel,
                delete_selected,
            );
            out.extend(modal_layers(
                crate::Look::of(s),
                "delete",
                crate::Scrim::Dialog,
                card,
                [area[0], area[2]],
            ));
        }
        Some(LibraryConfirm::Reset) => {
            let card = dialog(
                "reset-dialog",
                &format!("Reset the edits of {n} photo{}?", plural(n)),
                "Their edits are removed. The photos stay in the library.",
                "reset-cancel",
                "reset-ok",
                "Reset",
                cancel,
                reset_selected,
            );
            out.extend(modal_layers(
                crate::Look::of(s),
                "reset",
                crate::Scrim::Dialog,
                card,
                [area[0], area[2]],
            ));
        }
        Some(LibraryConfirm::Paste { edited: k }) => {
            let card = dialog(
                "paste-dialog",
                &format!("Replace edits on {k} photo{}?", plural(k)),
                "Their edits are replaced by the copied ones.",
                "paste-cancel",
                "paste-ok",
                "Replace",
                cancel,
                |s: &mut State| start_batch(s, BatchKind::Paste),
            );
            out.extend(modal_layers(
                crate::Look::of(s),
                "paste",
                crate::Scrim::Dialog,
                card,
                [area[0], area[2]],
            ));
        }
        Some(LibraryConfirm::Export { missing_tools: k }) => {
            let card = dialog(
                "export-missing-dialog",
                &crate::export_ui::missing_text(k),
                "The photos export without them.",
                "export-missing-cancel",
                "export-missing-ok",
                "Export anyway",
                cancel,
                |s: &mut State| start_batch(s, BatchKind::Export),
            );
            out.extend(modal_layers(
                crate::Look::of(s),
                "export-missing",
                crate::Scrim::Dialog,
                card,
                [area[0], area[2]],
            ));
        }
    }
    out
}

pub(super) fn bands_view(s: &State, scale: f32) -> El {
    let width = rune::memo::layout_size(crate::library_ui::keys::LIBRARY_SCROLL)
        .map(|sz| sz[0])
        .filter(|w| *w > 1.0)
        .unwrap_or(INITIAL_LIBRARY_WIDTH);
    let bands = s.lib.bands(width);
    let (key_bands, build_bands) = (bands.clone(), bands.clone());
    let scroll_y = s.lib.scroll_y.clone();
    col()
        .key(crate::library_ui::keys::LIBRARY_SCROLL)
        .w_full()
        .h_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .on_scroll_offset(move |at| scroll_y.set(at.offset[1]))
        .child(
            col()
                .key("library-grid")
                .w_full()
                .pb(LIBRARY_GRID_ROOM_FOR_ADD_BUTTON)
                .growth(GrowthSpec::default())
                .virtual_rows(
                    bands.bands.len(),
                    width * 0.6,
                    move |_: &State, i| {
                        let band = key_bands.bands.get(i);
                        match band
                            .and_then(|b| Some((b, key_bands.ids.get(b.tiles.first()?.index)?)))
                        {
                            Some((b, first)) => {
                                row_of_tiles_key("lib-band", *first, b.height).into()
                            }
                            None => format!("lib-band-{i}").into(),
                        }
                    },
                    move |s: &State, i| {
                        let Some(b) = build_bands.bands.get(i) else {
                            return el();
                        };
                        let gutter = bento::Limits::default().gutter;
                        let mut band = el().w_full().h(b.height + gutter);
                        for t in &b.tiles {
                            if let Some(p) = build_bands
                                .ids
                                .get(t.index)
                                .and_then(|id| s.lib.library.get(*id))
                            {
                                band = band.child(library_cell(s, p, t, scale));
                            }
                        }
                        band
                    },
                )
                .virtual_rows_version(bands.version()),
        )
}

pub(super) fn text_button(key: &str, label: &str) -> El {
    Button::new(key, label, ButtonStyle::Text).el()
}

pub(super) fn action_bar(s: &State) -> El {
    let t = tok::theme(true);
    let lib = &s.lib;
    let n = lib.selection.len();
    let action = |key: &str, icon_id: Option<UiIcon>, label: &str, enabled: bool| {
        let mut b = col()
            .grow(1.0)
            .h(56.0)
            .gap(2.0)
            .center()
            .radius(12.0)
            .into_button(key.to_string(), label.to_string(), ButtonFeel::Plain)
            .el()
            .opacity(if enabled { 1.0 } else { 0.4 })
            .press(t.press);
        if let Some(i) = icon_id {
            b = b.child(icon(s, i, 20.0).a11y_hidden());
        }
        b.child(
            text(label.to_string())
                .font(type_::LABEL)
                .color(t.text)
                .a11y_hidden()
                .nowrap(),
        )
    };
    row()
        .key(crate::library_ui::keys::LIBRARY_ACTIONS)
        .pin(Some(12.0), None, Some(12.0), Some(16.0))
        .px(4.0)
        .py(4.0)
        .gap(2.0)
        .radius(18.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .paint_order(20)
        .child(
            action(
                "library-export",
                Some(UiIcon::Export),
                "Export",
                n > 0 && !s.export_running(),
            )
            .on_press(ask_export),
        )
        .child(action("library-copy", None, "Copy edits", n == 1).on_press(copy_edits))
        .child(
            action(
                "library-paste",
                None,
                "Paste edits",
                n > 0 && lib.copied.is_some(),
            )
            .on_press(ask_paste),
        )
        .child(
            action("library-reset", Some(UiIcon::Reset), "Reset", n > 0).on_press(
                |s: &mut State| {
                    if !s.lib.selection.is_empty() {
                        s.lib.confirm = Some(LibraryConfirm::Reset);
                    }
                },
            ),
        )
        .child(
            action("library-delete", Some(UiIcon::Remove), "Remove", n > 0).on_press(
                |s: &mut State| {
                    if !s.lib.selection.is_empty() {
                        s.lib.confirm = Some(LibraryConfirm::Delete);
                    }
                },
            ),
        )
}

pub(super) fn tile_px(p: &Photo, tile: &bento::Tile, scale: f32) -> f32 {
    let a = p.aspect.unwrap_or(tile.w / tile.h.max(1.0));
    let (w, h) = (tile.w.max(tile.h * a), tile.h.max(tile.w / a));
    w.max(h) * scale
}

pub(super) fn library_cell(s: &State, p: &Photo, tile: &bento::Tile, scale: f32) -> El {
    let t = tok::theme(true);
    let id = p.id;
    let image = s
        .lib
        .thumbs
        .record_demand(&ThumbKey::Library(id), tile_px(p, tile, scale));
    let missing = s.lib.missing.contains(&id);
    let selected = s.lib.selection.contains(id);
    let mut c = el()
        .pin(Some(tile.x), Some(tile.y), None, None)
        .size(tile.w, tile.h)
        .into_button(
            ThumbKey::Library(id).cell_key(),
            image.label_for(&p.name),
            ButtonFeel::Plain,
        )
        .el()
        .opacity(if missing { 0.45 } else { 1.0 })
        .child(
            thumb_in(
                s,
                el().key(crate::library_ui::keys::lib_image(id))
                    .w_full()
                    .h_full()
                    .fill(t.card),
                &image,
                SurfaceFit::Fill,
            )
            .matched(flight_id(id))
            .matched_motion(flight_curve())
            .a11y_hidden(),
        )
        .on_press(move |s: &mut State| {
            if s.lib.selecting {
                toggle_selected(s, id);
            } else {
                open_photo(s, id);
            }
        })
        .on_secondary_press(move |s: &mut State, _, _| long_press_photo(s, id));
    if missing {
        c = c.child(
            row()
                .pin(Some(6.0), None, None, Some(6.0))
                .px(6.0)
                .py(3.0)
                .gap(4.0)
                .radius(8.0)
                .center_y()
                .fill(Color::BLACK.alpha(0.7))
                .child(icon(s, UiIcon::Alert, 12.0))
                .child(text("Missing").font(type_::LABEL).color(t.text)),
        );
    } else if p.edited {
        c = c.child(
            el().pin(None, None, Some(8.0), Some(8.0))
                .size(8.0, 8.0)
                .radius(4.0)
                .fill(tok::accent(0, true))
                .a11y_hidden(),
        );
    }
    if s.lib.selecting {
        c = c
            .role("checkbox")
            .checked(selected)
            .child(check_mark(s, selected, None));
        if selected {
            c = c.border(3.0, tok::accent(0, true));
        }
    }
    c
}

pub(super) fn check_mark(s: &State, selected: bool, order: Option<usize>) -> El {
    let accent = tok::accent(0, true);
    let mut m = el()
        .pin(None, Some(6.0), Some(6.0), None)
        .size(24.0, 24.0)
        .radius(12.0)
        .center()
        .fill(if selected {
            accent
        } else {
            Color::BLACK.alpha(0.25)
        })
        .border(2.0, Color::WHITE)
        .a11y_hidden();
    if selected {
        m = m.child(match order {
            Some(n) => text(n.to_string())
                .font(TextStyle::new(12.0, 700.0))
                .color(Color::WHITE),
            None => icon(s, UiIcon::Check, 14.0),
        });
    }
    m
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dialog(
    key: &str,
    heading: &str,
    message: &str,
    cancel_key: &str,
    ok_key: &str,
    ok: &str,
    on_cancel: fn(&mut State),
    on_ok: fn(&mut State),
) -> El {
    let t = tok::theme(true);
    col()
        .key(key.to_string())
        .role("dialog")
        .label(heading.to_string())
        .w_full()
        .max_w(360.0)
        .padding(20.0)
        .gap(12.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, on_cancel)
        .child(
            text(heading.to_string())
                .font(type_::TITLE)
                .color(t.text)
                .role("heading")
                .wrap(),
        )
        .child(
            text(message.to_string())
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    value_entry::dialog_button(crate::Look::Touch, cancel_key, "Cancel", false)
                        .on_press(on_cancel),
                )
                .child(
                    value_entry::dialog_button(crate::Look::Touch, ok_key, ok, true)
                        .default_button()
                        .on_press(on_ok),
                ),
        )
}

pub(super) fn message_card(key: &str, heading: &str, body: &str) -> El {
    let t = tok::theme(true);
    col()
        .key(key.to_string())
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .px(32.0)
        .child(
            text(heading.to_string())
                .font(TextStyle::new(16.0, 600.0))
                .color(t.text),
        )
        .children((!body.is_empty()).then(|| {
            text(body.to_string())
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap()
        }))
}

pub(crate) fn access_banner_shown(s: &State) -> bool {
    !s.lib.media.access().any() && s.lib.uses_media()
}

pub(super) fn no_access_banner(s: &State) -> El {
    let t = tok::theme(true);
    row()
        .key(crate::library_ui::keys::LIBRARY_NO_ACCESS)
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .fill(t.card)
        .child(icon(s, UiIcon::Alert, 18.0).a11y_hidden())
        .child(
            text("Prism can't see your photos, so it can't open them.")
                .font(type_::LABEL)
                .color(t.text)
                .wrap()
                .grow(1.0),
        )
        .child(if s.lib.access_asked {
            accent_button("library-allow", "Open settings").on_press(|s: &mut State| {
                if !s.lib.media.open_app_settings() {
                    s.toast_what_happened("Can't open the settings", ToastKind::Error);
                }
            })
        } else {
            accent_button("library-allow", "Allow photo access").on_press(|s: &mut State| {
                s.lib.access_asked = true;
                s.lib.media.request_access();
            })
        })
}
