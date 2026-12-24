use super::tool_list::{Head, action};
use super::*;
use crate::raw_panel::{
    NO_LENS_PROFILES, how_many_lens_profiles, pick_a_lens_profile, raw_lens_warp_rows,
    raw_noise_reduction_controls, raw_vignette_row, what_it_calibrates,
};
use crate::{ButtonFeel, IntoButton, UiIcon};

const HEAD_ID: &str = "raw";
const TITLE: &str = "RAW";
const PROFILE_DETAIL_FONT: TextStyle = TextStyle::new(11.5, 400.0);

pub(super) fn open(s: &mut State, tx: &mut Tx) {
    tabs::Tab::Edit.go(s);
    SectionId::Raw.set_open(s, true);
    tx.scroll_into_view(SectionId::Raw.key());
}

fn toggle(s: &mut State, section: &SectionId) {
    let open = section.is_open(s);
    section.set_open(s, !open);
}

pub(super) fn view(
    s: &State,
    k: &Kit,
    eng: &Engine,
    rec: &EditRecord,
    width: f32,
    scale: f32,
) -> Option<El> {
    rec.raw()?;
    let open = SectionId::Raw.is_open(s);
    let head = Head {
        id: HEAD_ID,
        icon: UiIcon::Raw.into(),
        name: TITLE,
        title: TITLE.into(),
        open,
        used: false,
        actions: Vec::new(),
    };
    let body = || {
        fold::body(col())
            .key(crate::desktop::keys::DESK_OPEN_RAW)
            .w_full()
            .pt(4.0)
            .pb(10.0)
            .children(crate::option_dropdown::demosaic_control(s, "Demosaic"))
            .children(raw_noise_reduction_controls(s, eng, rec, k, width, scale))
            .children(raw_vignette_row(s, rec))
            .children(raw_lens_warp_rows(s, rec))
            .child(lens_profiles(s))
    };
    Some(
        fold::row(col())
            .key(SectionId::Raw.key())
            .w_full()
            .clip_rounded(0.0)
            .child(
                head.el(s)
                    .on_press(|s: &mut State| toggle(s, &SectionId::Raw)),
            )
            .children(open.then(body)),
    )
}

fn lens_profiles(s: &State) -> El {
    let t = tok::theme(true);
    let open = SectionId::LensProfiles.is_open(s);
    let head = row()
        .w_full()
        .h(ROW_H)
        .gap(6.0)
        .center_y()
        .radius(5.0)
        .expanded(open)
        .into_button(
            crate::raw_panel::keys::RAW_LENS_PROFILES,
            format!("Lens profiles, {}", how_many_lens_profiles(s)),
            ButtonFeel::Action,
        )
        .el()
        .child(fold::chevron(s, open))
        .child(
            text("Lens profiles")
                .font(type_::BODY)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            text(how_many_lens_profiles(s))
                .font(PROFILE_DETAIL_FONT)
                .color(t.text_secondary)
                .nowrap()
                .a11y_hidden(),
        )
        .child(
            action(
                s,
                crate::raw_panel::keys::ADD_LENS_PROFILE.into(),
                UiIcon::Add,
                "Add lens profile",
            )
            .on_press(|s: &mut State, tx: &mut Tx| {
                SectionId::LensProfiles.set_open(s, true);
                pick_a_lens_profile(s, tx);
            }),
        )
        .on_press(|s: &mut State| toggle(s, &SectionId::LensProfiles));
    col()
        .key(SectionId::LensProfiles.key())
        .w_full()
        .pt(6.0)
        .child(head)
        .children(open.then(|| imported_profiles(s)))
}

fn imported_profiles(s: &State) -> El {
    let t = tok::theme(true);
    let files = s.app_data.lens_profiles();
    let detail = |words: String| {
        text(words)
            .font(PROFILE_DETAIL_FONT)
            .color(t.text_secondary)
    };
    let list = fold::body(col()).w_full().gap(4.0).py(4.0);
    if files.is_empty() {
        return list.child(
            detail(NO_LENS_PROFILES.into())
                .key(crate::raw_panel::keys::LENS_PROFILES_EMPTY)
                .wrap(),
        );
    }
    list.children(files.iter().enumerate().map(|(at, file)| {
        let name = file.name.clone();
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(file.name.clone())
                            .font(ROW_FONT)
                            .color(t.text)
                            .truncate(),
                    )
                    .child(detail(what_it_calibrates(file)).truncate()),
            )
            .child(
                action(
                    s,
                    crate::raw_panel::keys::delete_lens_profile(at),
                    UiIcon::Remove,
                    &format!("Delete {}", file.name),
                )
                .on_press(move |s: &mut State| s.remove_lens_profile(&name)),
            )
    }))
}
