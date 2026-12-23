use crate::masks::menu_item;
use crate::settings_ui::{Choices, close_dialog};
use crate::shelf_ui::{name_field, ok_once_named, open_with_field, typed_name};
use crate::snapshots::{self, StackTab};
use crate::value_entry::{dialog_button, popup_card};
use crate::variations::Variation;
use crate::{
    ButtonFeel, DialogTone, IntoButton, Look, PanelParts, Scrim, State, UiIcon, dropdown,
    entry_button, modal_layers, segment_button, segmented_control,
};
use chrono::{DateTime, Datelike, Local, NaiveDateTime};
use prism_core::edit::{EditRecord, Snapshot, UnixSeconds};
use rune::tok::{self, TextStyle, type_};
use rune::{Color, El, SurfaceFit, Tx, col, el, row, text};

pub(crate) const TITLE: &str = "Snapshots";
pub(crate) const SAVE: &str = "Save current edit as snapshot";
const NONE_YET: &str = "No snapshots yet. Save one with the camera button in the top bar.";

struct Metrics {
    picture: [f32; 2],
    row_h: f32,
    row_gap: f32,
    radius: f32,
    name: TextStyle,
    time: TextStyle,
}

const TOUCH: Metrics = Metrics {
    picture: [58.0, 42.0],
    row_h: 58.0,
    row_gap: 4.0,
    radius: 12.0,
    name: type_::BODY,
    time: TextStyle::new(12.0, 400.0),
};

const POINTER: Metrics = Metrics {
    picture: [44.0, 32.0],
    row_h: 42.0,
    row_gap: 1.0,
    radius: 5.0,
    name: TextStyle::new(12.5, 500.0),
    time: TextStyle::new(11.0, 400.0),
};

const PICTURE_RADIUS: f32 = 6.0;
const ROW_PAD_X: f32 = 8.0;

impl Metrics {
    fn of(s: &State) -> &'static Self {
        match Look::of(s) {
            Look::Touch => &TOUCH,
            Look::Pointer => &POINTER,
        }
    }
}

pub(crate) fn tabs(s: &State) -> El {
    let tab = |tab: StackTab, label: &str| {
        segment_button(keys::tab(tab), label, s.snapshots.tab == tab)
            .on_press(move |s: &mut State| s.snapshots.tab = tab)
    };
    row()
        .key(crate::stack_panel::keys::STACK_HEADER)
        .w_full()
        .child(segmented_control(vec![
            tab(StackTab::Stack, "Stack"),
            tab(StackTab::Snapshots, TITLE),
        ]))
}

pub(crate) fn panel(s: &State, rec: &EditRecord) -> PanelParts {
    PanelParts::new(tabs(s), list(s, rec).pt(4.0))
}

pub(crate) fn list(s: &State, rec: &EditRecord) -> El {
    let m = Metrics::of(s);
    let list = col().key(keys::LIST).w_full().gap(m.row_gap);
    if rec.snapshots().is_empty() {
        return list.child(
            text(NONE_YET)
                .key(keys::NONE_YET)
                .font(m.name)
                .color(tok::theme(true).text_secondary)
                .wrap()
                .py(4.0),
        );
    }
    let newest_first = rec.snapshots().iter().rev();
    list.children(newest_first.map(|snapshot| snapshot_row(s, m, rec, snapshot)))
}

fn snapshot_row(s: &State, m: &Metrics, rec: &EditRecord, snapshot: &Snapshot) -> El {
    let t = tok::theme(true);
    let id = snapshot.id();
    let name = snapshot.name().to_string();
    let taken = when(local(snapshot.taken_at()), local(snapshots::now()));
    let shown_now = snapshot.is_what_the_photo_shows(rec);
    let [w, h] = m.picture;
    let picture = el()
        .size(w, h)
        .radius(PICTURE_RADIUS)
        .fill(t.bg)
        .pixels_fit(&s.picture_of(Variation::Snapshot(id)), SurfaceFit::Fill)
        .a11y_hidden();
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(name.clone())
                .font(m.name)
                .color(t.text)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            text(taken.clone())
                .font(m.time)
                .color(t.text_secondary)
                .truncate()
                .a11y_hidden(),
        );
    let label = format!("Go back to {name}, {taken}");
    let go_back = row()
        .grow(1.0)
        .min_w(0.0)
        .h(m.row_h)
        .pl(ROW_PAD_X)
        .gap(10.0)
        .center_y()
        .radius(m.radius)
        .into_button(keys::snapshot(id), label, ButtonFeel::Row)
        .el()
        .child(picture)
        .child(words)
        .on_press(move |s: &mut State| snapshots::go_back_to(s, id));
    let more = format!("More for {name}");
    let dots = match Look::of(s) {
        Look::Touch => entry_button(s, keys::more(id), UiIcon::More, &more),
        Look::Pointer => dropdown::icon_button(s, keys::more(id), UiIcon::More, &more),
    };
    let fill = match (Look::of(s), shown_now) {
        (_, true) => t.control_off,
        (Look::Touch, false) => t.bg.alpha(0.55),
        (Look::Pointer, false) => Color::TRANSPARENT,
    };
    row()
        .key(keys::row(id))
        .w_full()
        .h(m.row_h)
        .pr(4.0)
        .center_y()
        .radius(m.radius)
        .fill(fill)
        .child(go_back)
        .child(dots.on_press(move |s: &mut State| s.snapshots.menu = Some(id)))
}

fn local(at: UnixSeconds) -> NaiveDateTime {
    let at = DateTime::from_timestamp(at.0, 0).unwrap_or_default();
    at.with_timezone(&Local).naive_local()
}

fn when(taken: NaiveDateTime, now: NaiveDateTime) -> String {
    let day = match now.date().signed_duration_since(taken.date()).num_days() {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        _ if taken.year() == now.year() => taken.format("%-d %b").to_string(),
        _ => taken.format("%-d %b %Y").to_string(),
    };
    format!("{day}, {}", taken.format("%H:%M"))
}

pub(crate) fn menu(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    let id = s.snapshots.menu?;
    let name = s.session.doc.rec()?.snapshot(id)?.name().to_string();
    let close = |s: &mut State| {
        snapshots::close_menu(s);
    };
    let ask = move |ask: fn(&mut State, String)| {
        let name = name.clone();
        move |s: &mut State, _: &mut Tx| {
            close(s);
            s.snapshots.asked_about = Some(id);
            ask(s, name.clone());
        }
    };
    let title = s.session.doc.rec()?.snapshot(id)?.name().to_string();
    let rename = menu_item(s, keys::RENAME, UiIcon::Edit, "Rename")
        .on_press(ask(|s, name| open_with_field(s, &name, rename_choices)));
    let delete = menu_item(s, keys::DELETE, UiIcon::Remove, "Delete").on_press(ask(|s, _| {
        crate::settings_ui::open_dialog(s, delete_choices)
    }));
    let items = col().w_full().gap(2.0).child(rename).child(delete);
    if dropdown::opens_anchored(s) {
        let below = dropdown::Anchor::below_end(keys::more(id));
        let card = dropdown::card(keys::MENU, title, below, close, items);
        return Some(dropdown::layer(card));
    }
    let card = popup_card(s, keys::MENU, title.clone(), title, close, items);
    Some(modal_layers(
        Look::of(s),
        keys::MENU,
        Scrim::Sheet,
        card.max_w(crate::masks::MENU_W),
        avoid,
    ))
}

fn rename_choices(s: &State) -> Choices {
    let rename = |s: &mut State| {
        if let (Some(id), Some(name)) = (s.snapshots.asked_about, typed_name(s)) {
            snapshots::rename(s, id, name);
        }
        close_dialog(s);
    };
    Choices {
        extra: vec![name_field(s, "Name", rename)],
        ok: Some(ok_once_named(s, "Rename", rename)),
        ..Choices::empty("Rename snapshot")
    }
}

fn delete_choices(s: &State) -> Choices {
    let delete = |s: &mut State| {
        if let Some(id) = s.snapshots.asked_about {
            snapshots::delete(s, id);
        }
        close_dialog(s);
    };
    Choices {
        message: Some("The photo keeps its current edit. This can't be undone.".into()),
        ok: Some(
            dialog_button(Look::of(s), keys::DELETE_OK, "Delete", DialogTone::Danger)
                .on_press(delete),
        ),
        ..Choices::empty("Delete this snapshot?")
    }
}

pub(crate) mod keys {
    use crate::snapshots::StackTab;
    use prism_core::edit::SnapshotId;

    pub(crate) const SAVE_BUTTON: &str = "save-snapshot";
    pub(crate) const LIST: &str = "snapshots-list";
    pub(crate) const NONE_YET: &str = "snapshots-none-yet";
    pub(crate) const MENU: &str = "snapshot-menu";
    pub(crate) const RENAME: &str = "snapshot-rename";
    pub(crate) const DELETE: &str = "snapshot-delete";
    pub(crate) const DELETE_OK: &str = "snapshot-delete-ok";

    pub(crate) fn tab(tab: StackTab) -> String {
        format!("stack-tab-{tab:?}")
    }

    pub(crate) fn row(id: SnapshotId) -> String {
        format!("snapshot-row-{}", id.number())
    }

    pub(crate) fn snapshot(id: SnapshotId) -> String {
        format!("snapshot-{}", id.number())
    }

    pub(crate) fn more(id: SnapshotId) -> String {
        format!("snapshot-more-{}", id.number())
    }
}

#[cfg(test)]
mod tests {
    use super::when;
    use chrono::{NaiveDate, NaiveDateTime};

    fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        let date = NaiveDate::from_ymd_opt(year, month, day).unwrap();
        date.and_hms_opt(hour, minute, 0).unwrap()
    }

    #[test]
    fn a_snapshots_time_says_the_day_as_a_person_would() {
        let now = at(2026, 3, 1, 8, 0);
        for (taken, said) in [
            (at(2026, 3, 1, 7, 5), "Today, 07:05"),
            (at(2026, 2, 28, 23, 59), "Yesterday, 23:59"),
            (at(2026, 2, 3, 14, 20), "3 Feb, 14:20"),
            (at(2025, 12, 31, 14, 20), "31 Dec 2025, 14:20"),
        ] {
            assert_eq!(when(taken, now), said);
        }
    }
}
