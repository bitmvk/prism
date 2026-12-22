use super::*;
use crate::DialogTone;
use crate::UiIcon;
use crate::library::PickThumb;
use crate::{ButtonFeel, IntoButton};

pub(super) const PICKER_COLS: usize = 4;
pub(super) const DAY_SECS: i64 = 24 * 60 * 60;
pub(super) const SMALLEST_BUCKET_ON_SCREEN_PX: f32 = 0.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Within {
    #[default]
    Any,
    Days30,
    Year,
}

impl Within {
    pub(super) const ALL: [Within; 3] = [Self::Any, Self::Days30, Self::Year];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Any => "Any time",
            Self::Days30 => "Last 30 days",
            Self::Year => "Last 12 months",
        }
    }

    pub(super) fn secs(self) -> Option<i64> {
        match self {
            Self::Any => None,
            Self::Days30 => Some(30 * DAY_SECS),
            Self::Year => Some(365 * DAY_SECS),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Listing {
    access: Access,
    items_revision: u64,
}

impl Listing {
    fn current(media: &dyn Media) -> Option<Self> {
        Some(Self {
            access: media.access(),
            items_revision: media.items_revision()?,
        })
    }
}

type Listed = (Option<Listing>, Result<Vec<MediaItem>, String>);

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Filter {
    pub(crate) kinds: BTreeSet<MediaKind>,
    pub(crate) not_imported: bool,
    pub(crate) within: Within,
}

impl Filter {
    pub(super) fn is_active(&self) -> bool {
        *self != Filter::default()
    }
}

pub(crate) struct Picker {
    pub(crate) items: Option<Vec<MediaItem>>,
    pub(super) by_uri: HashMap<String, usize>,
    pub(crate) albums: Vec<Album>,
    pub(super) loading: Background<Listed>,
    pub(super) listed: Option<Listing>,
    pub(crate) error: Option<String>,
    pub(super) asked: bool,
    pub(crate) album: Option<String>,
    pub(crate) sheet: Option<PickerSheet>,
    pub(crate) filter: Filter,
    pub(crate) visible: Versioned<Vec<usize>>,
    pub(crate) selected: Vec<String>,
    pub(crate) copied: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickerSheet {
    Albums,
    Filter,
}

impl Picker {
    pub(super) fn toggle_sheet(&mut self, sheet: PickerSheet) {
        self.sheet = (self.sheet != Some(sheet)).then_some(sheet);
    }

    pub(super) fn close_albums(&mut self) {
        if self.sheet == Some(PickerSheet::Albums) {
            self.sheet = None;
        }
    }

    pub(super) fn new(wake: &AppWake) -> Self {
        Self {
            items: None,
            by_uri: HashMap::new(),
            albums: Vec::new(),
            loading: wake.background(),
            listed: None,
            error: None,
            asked: false,
            album: None,
            sheet: None,
            filter: Filter::default(),
            visible: Versioned::default(),
            selected: Vec::new(),
            copied: Vec::new(),
        }
    }
}

pub(super) fn pick_thumb_job(
    media: Arc<dyn Media>,
    uri: String,
    kind: MediaKind,
    listed: bool,
    cache: Option<PickThumb>,
    bucket: u32,
    need: u32,
) -> Job<Loaded> {
    Box::new(move || {
        let kept = cache.as_ref().and_then(PickThumb::read);
        if let Some(t) = kept.filter(|t| t.width.max(t.height) >= need) {
            return Ok(Loaded::Done(t));
        }
        let keep = |t: &Thumb| {
            if let Some(cache) = &cache {
                cache.keep(t);
            }
        };
        let raw = match listed {
            true => kind == MediaKind::Raw,
            false => media::is_raw(kind, &media.open(&uri, "")?),
        };
        let mut small = None;
        if !raw {
            match system_thumb(media.as_ref(), &uri, bucket, need)? {
                Ok(t) => {
                    keep(&t);
                    return Ok(Loaded::Done(t));
                }
                Err(s) => small = s,
            }
        }
        let file = media.open(&uri, "")?;
        let t = match raw {
            true => match media::decode_thumbnail(&file, bucket) {
                Ok(t) => t,
                Err(e) => return media.thumbnail(&uri, bucket)?.map(Loaded::Done).ok_or(e),
            },
            false => decode_non_raw_thumb(media.as_ref(), &file, bucket, small)?,
        };
        keep(&t);
        Ok(Loaded::Done(t))
    })
}

pub(crate) fn open_picker(s: &mut State) {
    s.lib.show(Screen::Picker);
    let current = Listing::current(s.lib.media.as_ref());
    let p = &mut s.lib.picker;
    p.selected.clear();
    p.copied.clear();
    p.sheet = None;
    p.asked = false;
    let holds_the_current_list = p.items.is_some() && current.is_some() && p.listed == current;
    if holds_the_current_list {
        p.error = None;
        s.lib.refilter();
    } else {
        load_items(s);
    }
}

pub(super) fn load_items(s: &mut State) {
    if !s.lib.media.access().any() {
        return;
    }
    s.lib.picker.error = None;
    let media = s.lib.media.clone();
    let listing = Listing::current(media.as_ref());
    s.lib.picker.loading.request(move || {
        let items = crate::guard(move || media.items(), |p| p);
        (listing, items)
    });
}

pub(super) fn toggle_pick(s: &mut State, uri: &str) {
    let sel = &mut s.lib.picker.selected;
    match sel.iter().position(|u| u == uri) {
        Some(at) => {
            sel.remove(at);
        }
        None => sel.push(uri.to_string()),
    }
}

pub(super) fn import_count(p: &Picker) -> usize {
    p.selected.len() + p.copied.len()
}

pub(super) fn import_picked(s: &mut State) {
    let p = &mut s.lib.picker;
    let mut picked: Vec<(String, String)> = p
        .selected
        .iter()
        .filter_map(|uri| {
            let items = p.items.as_ref()?;
            items.get(*p.by_uri.get(uri)?)
        })
        .map(|it| (it.uri.clone(), it.name.clone()))
        .collect();
    picked.append(&mut p.copied);
    p.selected.clear();
    import(s, &picked, true);
}

pub(crate) fn picker_view(s: &State, area: [f32; 4]) -> El {
    let t = tok::theme(true);
    let p = &s.lib.picker;
    let location = p
        .album
        .as_ref()
        .and_then(|a| p.albums.iter().find(|x| x.id == *a))
        .map_or("All photos", |a| a.name.as_str());
    let location = row()
        .h(44.0)
        .px(10.0)
        .gap(4.0)
        .radius(12.0)
        .center_y()
        .hover(t.hover)
        .press(t.press)
        .into_button(
            crate::library_ui::keys::PICKER_LOCATION,
            format!("Location: {location}"),
            ButtonFeel::Plain,
        )
        .el()
        .child(
            text(location.to_string())
                .font(TextStyle::new(17.0, 600.0))
                .color(t.text)
                .nowrap()
                .truncate()
                .max_w(200.0)
                .a11y_hidden(),
        )
        .child(icon(s, UiIcon::Chevron, 18.0).a11y_hidden())
        .on_press(|s: &mut State| s.lib.picker.toggle_sheet(PickerSheet::Albums));
    let bar = top_bar(vec![
        header_button(s, "picker-close", UiIcon::Close, "Close", false).on_press(show_library),
        location,
        spacer(),
        header_button(
            s,
            "picker-filter",
            UiIcon::Filter,
            "Filter",
            p.filter.is_active() || p.sheet == Some(PickerSheet::Filter),
        )
        .on_press(|s: &mut State| s.lib.picker.toggle_sheet(PickerSheet::Filter)),
    ]);
    let access = s.lib.media.access();
    let body = if !access.any() {
        access_card(s)
    } else if let Some(e) = &p.error {
        message_card("picker-error", "Can't read your photos", e).child(
            accent_button("picker-retry", "Try again").on_press(|s: &mut State| {
                s.lib.picker.error = None;
                load_items(s);
            }),
        )
    } else if p.items.is_none() {
        message_card("picker-loading", "Loading photos…", "")
    } else if p.visible.is_empty() {
        message_card(
            "picker-none",
            "No photos here",
            if p.filter.is_active() {
                "Try other filters."
            } else {
                ""
            },
        )
    } else {
        grid(
            "picker-grid",
            p.visible.version(),
            p.visible.len(),
            PICKER_COLS,
            GRID_GAP,
            |s: &State, i| {
                let p = &s.lib.picker;
                let first = p.visible[i * PICKER_COLS];
                format!("pick-row-{}", p.items.as_ref().expect("items")[first].uri)
            },
            |s: &State, at, spot| {
                let p = &s.lib.picker;
                let item = &p.items.as_ref().expect("items")[p.visible[at]];
                pick_cell(s, item, spot)
            },
        )
    };
    let n = import_count(p);
    let done = row()
        .w_full()
        .h(64.0)
        .px(16.0)
        .gap(12.0)
        .center_y()
        .fill(t.card)
        .child(
            text(if n == 0 {
                "Select photos to import".to_string()
            } else {
                format!("{n} selected")
            })
            .key("picker-count")
            .font(type_::BODY)
            .color(t.text_secondary)
            .grow(1.0),
        )
        .children((n > 0).then(|| {
            value_entry::dialog_button(
                crate::Look::of(s),
                "picker-clear",
                "Clear",
                DialogTone::Secondary,
            )
            .on_press(|s: &mut State| {
                s.lib.picker.selected.clear();
                s.lib.picker.copied.clear();
            })
        }))
        .child(
            accent_button("picker-done", "Done")
                .opacity(if n == 0 { 0.4 } else { 1.0 })
                .on_press(|s: &mut State| {
                    if import_count(&s.lib.picker) > 0 {
                        import_picked(s);
                    }
                }),
        );
    let stack = el().w_full().grow(1.0).min_h(0.0).child(body);
    let mut content = col().w_full().grow(1.0).min_h(0.0);
    if access == Access::Partial {
        content = content.child(partial_access_banner());
    }
    let mut out = page(area, bar, content.child(stack).child(done));
    match p.sheet {
        Some(PickerSheet::Albums) => {
            out = out.children(sheet(
                crate::Look::of(s),
                "albums",
                albums_sheet(s),
                area[2],
            ))
        }
        Some(PickerSheet::Filter) => {
            out = out.children(sheet(
                crate::Look::of(s),
                "filters",
                filter_sheet(s),
                area[2],
            ))
        }
        None => {}
    }
    out
}

pub(super) fn pick_cell(s: &State, item: &MediaItem, spot: TileSpot) -> El {
    let image = s.lib.thumbs.record_demand(
        &ThumbKey::Media(item.uri.clone()),
        SMALLEST_BUCKET_ON_SCREEN_PX,
        spot,
    );
    let order = s.lib.picker.selected.iter().position(|u| *u == item.uri);
    let uri = item.uri.clone();
    let imported = s.lib.library.contains_uri(&item.uri);
    let mut c = cell(
        s,
        ThumbKey::Media(item.uri.clone()).cell_key(),
        PICKER_COLS,
        &image,
    )
    .label(image.label_for(&item.name))
    .role("checkbox")
    .checked(order.is_some())
    .on_press(move |s: &mut State| toggle_pick(s, &uri))
    .child(check_mark(s, order.is_some(), order.map(|n| n + 1)));
    if order.is_some() {
        c = c.border(3.0, tok::accent(0, true));
    }
    if imported {
        c = c.child(
            text("In library")
                .pin(Some(6.0), None, None, Some(4.0))
                .font(TextStyle::new(10.0, 600.0))
                .color(Color::WHITE)
                .a11y_hidden(),
        );
    }
    if item.kind == MediaKind::Raw {
        c = c.child(
            text("RAW")
                .pin(None, None, Some(6.0), Some(4.0))
                .font(TextStyle::new(10.0, 700.0))
                .color(Color::WHITE)
                .a11y_hidden(),
        );
    }
    c
}

pub(super) fn access_card(s: &State) -> El {
    let t = tok::theme(true);
    let asked = s.lib.picker.asked;
    col()
        .key(crate::library_ui::keys::PICKER_ACCESS)
        .w_full()
        .grow(1.0)
        .center()
        .gap(12.0)
        .px(32.0)
        .child(
            text("Allow Prism to see your photos")
                .font(TextStyle::new(16.0, 600.0))
                .color(t.text),
        )
        .child(
            text(if asked {
                "Access was not given. If no dialog appears, allow Photos for Prism in the system settings."
            } else {
                "Prism lists your albums here so you can pick photos to edit. Your originals are never changed."
            })
            .font(type_::BODY)
            .color(t.text_secondary)
            .wrap(),
        )
        .child(accent_button("picker-allow", "Allow access").on_press(|s: &mut State| {
            s.lib.picker.asked = true;
            s.lib.media.request_access();
        }))
        .children(asked.then(|| {
            value_entry::dialog_button(crate::Look::of(s), "picker-settings", "Open settings", DialogTone::Secondary).on_press(
                |s: &mut State| {
                    if !s.lib.media.open_app_settings() {
                        s.toast_what_happened("Can't open the settings", ToastKind::Error);
                    }
                },
            )
        }))
}

pub(super) fn partial_access_banner() -> El {
    let t = tok::theme(true);
    row()
        .key("picker-partial")
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .fill(t.card)
        .child(
            text("Showing only the photos you allowed.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap()
                .grow(1.0),
        )
        .child(
            value_entry::dialog_button(
                crate::Look::Touch,
                "picker-allow-more",
                "Allow more",
                DialogTone::Secondary,
            )
            .on_press(|s: &mut State| s.lib.media.request_access()),
        )
}

pub(super) fn sheet(look: crate::Look, key: &str, content: El, bottom: f32) -> [El; 2] {
    let t = tok::theme(true);
    let close = |s: &mut State| s.lib.picker.sheet = None;
    let scrim = crate::scrim(look, key, crate::Scrim::Sheet).on_press(close);
    let card = col()
        .key(format!("{key}-sheet"))
        .role("dialog")
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .max_h(560.0)
        .pt(8.0)
        .pb(16.0 + bottom)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, close)
        .child(
            el().w(36.0)
                .h(4.0)
                .radius(2.0)
                .fill(t.text_secondary.alpha(0.4))
                .a11y_hidden(),
        )
        .child(content);
    [scrim, card]
}

pub(super) fn albums_sheet(s: &State) -> El {
    let p = &s.lib.picker;
    let total = p.items.as_ref().map_or(0, Vec::len);
    let newest = p
        .items
        .as_ref()
        .and_then(|i| i.first())
        .map(|i| i.uri.clone());
    let mut list = col().w_full().px(8.0).child(album_row(
        s,
        "album-all".into(),
        "All photos",
        total,
        newest.as_deref(),
        p.album.is_none(),
        None,
    ));
    for a in &p.albums {
        list = list.child(album_row(
            s,
            format!("album-{}", a.id),
            &a.name,
            a.count,
            Some(&a.cover),
            p.album.as_deref() == Some(a.id.as_str()),
            Some(a.id.clone()),
        ));
    }
    let t = tok::theme(true);
    let files = row()
        .w_full()
        .h(56.0)
        .px(12.0)
        .gap(12.0)
        .radius(12.0)
        .center_y()
        .hover(t.hover)
        .press(t.press)
        .into_button(
            crate::library_ui::keys::ALBUM_FILES,
            "Other files",
            ButtonFeel::Plain,
        )
        .el()
        .child(
            el().size(44.0, 44.0)
                .radius(8.0)
                .center()
                .fill(t.bg)
                .child(icon(s, UiIcon::Open, 20.0))
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .child(text("Other files…").font(type_::TITLE).color(t.text))
                .child(
                    text("Copied into Prism")
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                )
                .a11y_hidden(),
        )
        .on_press(pick_files);
    col()
        .w_full()
        .child(
            text("Location")
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(20.0)
                .py(8.0),
        )
        .child(
            col()
                .w_full()
                .max_h(440.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list.child(files)),
        )
}

pub(crate) fn copy_picked(s: &mut State, handles: Vec<FileHandle>) {
    let Some(dir) = s.lib.library.originals_dir() else {
        s.toast_what_happened("No app storage to copy the files into", ToastKind::Error);
        return;
    };
    let n = handles.len();
    s.lib.copy_batches += 1;
    s.lib.copying.push_back(
        format!("copy-{}", s.lib.copy_batches),
        Box::new(move || library::copy_originals(&dir, &handles)),
    );
    s.toast_work_going_on(format!("Copying {n} file{}…", plural(n)));
}

pub(super) fn pick_files(s: &mut State, tx: &mut Tx) {
    s.lib.picker.close_albums();
    let options = FileDialogOptions {
        title: "Import photos".into(),
        ..Default::default()
    };
    tx.pick_files(options, |s: &mut State, res, _tx: &mut Tx| match res {
        Ok(Some(handles)) if !handles.is_empty() => copy_picked(s, handles),
        Ok(_) => {}
        Err(e) => s.toast_what_happened(format!("Picker failed: {e}"), ToastKind::Error),
    });
}

pub(super) fn album_row(
    s: &State,
    key: String,
    name: &str,
    count: usize,
    cover: Option<&str>,
    current: bool,
    id: Option<String>,
) -> El {
    let t = tok::theme(true);
    let mut thumb = el().size(44.0, 44.0).radius(8.0).fill(t.bg).a11y_hidden();
    if let Some(uri) = cover {
        let image = s.lib.thumbs.record_demand(
            &ThumbKey::Media(uri.to_string()),
            SMALLEST_BUCKET_ON_SCREEN_PX,
            TileSpot::AlwaysOnScreen,
        );
        thumb = thumb_in(s, thumb, &image, SurfaceFit::Fill);
    }
    row()
        .w_full()
        .h(56.0)
        .px(12.0)
        .gap(12.0)
        .radius(12.0)
        .center_y()
        .fill(if current {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .into_button(key, format!("{name}, {count} photos"), ButtonFeel::Plain)
        .el()
        .child(thumb)
        .child(
            col()
                .grow(1.0)
                .child(
                    text(name.to_string())
                        .font(type_::TITLE)
                        .color(t.text)
                        .nowrap()
                        .truncate(),
                )
                .child(
                    text(count.to_string())
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                )
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| {
            s.lib.picker.album = id.clone();
            s.lib.picker.close_albums();
            s.lib.refilter();
        })
}

pub(super) fn filter_sheet(s: &State) -> El {
    let t = tok::theme(true);
    let p = &s.lib.picker;
    let present: BTreeSet<MediaKind> = p.items.iter().flatten().map(|i| i.kind).collect();
    let mut kinds = row().w_full().gap(6.0).flex_wrap();
    for k in MediaKind::ALL.into_iter().filter(|k| present.contains(k)) {
        kinds = kinds.child(
            pill_button(
                format!("filter-kind-{}", k.label()),
                k.label(),
                p.filter.kinds.contains(&k),
            )
            .on_press(move |s: &mut State| {
                let kinds = &mut s.lib.picker.filter.kinds;
                if !kinds.remove(&k) {
                    kinds.insert(k);
                }
                s.lib.refilter();
            }),
        );
    }
    let mut dates = row().w_full().gap(6.0).flex_wrap();
    for (i, w) in Within::ALL.into_iter().enumerate() {
        dates = dates.child(
            pill_button(format!("filter-date-{i}"), w.label(), p.filter.within == w).on_press(
                move |s: &mut State| {
                    s.lib.picker.filter.within = w;
                    s.lib.refilter();
                },
            ),
        );
    }
    let new = pill_button(
        "filter-new".into(),
        "Not yet imported",
        p.filter.not_imported,
    )
    .on_press(|s: &mut State| {
        let f = &mut s.lib.picker.filter;
        f.not_imported = !f.not_imported;
        s.lib.refilter();
    });
    let section = |label: &str| {
        text(label.to_string())
            .font(type_::SECTION)
            .color(t.text_secondary)
            .pt(8.0)
    };
    col()
        .w_full()
        .px(20.0)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text("Filter")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(t.text),
                )
                .child(spacer())
                .child(
                    value_entry::dialog_button(
                        crate::Look::of(s),
                        "filter-reset",
                        "Reset",
                        DialogTone::Secondary,
                    )
                    .on_press(|s: &mut State| {
                        s.lib.picker.filter = Filter::default();
                        s.lib.refilter();
                    }),
                ),
        )
        .child(section("Type"))
        .child(kinds)
        .child(section("Show"))
        .child(row().w_full().child(new))
        .child(section("Date"))
        .child(dates)
}
