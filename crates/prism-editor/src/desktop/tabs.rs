use crate::{IconId, UiIcon};
use crate::Unavailable;
use super::*;
use crate::tool_row::open_cell;

const TAB_H: f32 = 34.0;
const TAB_ICON: f32 = 17.0;
const UNDERLINE_H: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Geometry,
    Edit,
    Masks,
    Export,
}

impl Tab {
    pub(crate) const ALL: [Tab; 4] = [Tab::Geometry, Tab::Edit, Tab::Masks, Tab::Export];

    pub(crate) fn of(s: &State) -> Tab {
        if s.export_form.is_open() {
            Tab::Export
        } else if s.masks.open() {
            Tab::Masks
        } else {
            match panel_view(s) {
                PanelView::Tool(id) if tool_list::crops(s, id) => Tab::Geometry,
                PanelView::Hidden
                | PanelView::Tool(_)
                | PanelView::Stack
                | PanelView::Raw
                | PanelView::Layer(_)
                | PanelView::MaskFeather(_)
                | PanelView::MaskLayers(_)
                | PanelView::Tools => Tab::Edit,
            }
        }
    }

    fn title(self) -> &'static str {
        match self {
            Tab::Geometry => "Geometry",
            Tab::Edit => "Edit",
            Tab::Masks => "Masks",
            Tab::Export => "Export",
        }
    }

    fn icon(self, s: &State) -> El {
        let icon = |id| crate::icon(s, id, TAB_ICON);
        match self {
            Tab::Geometry => match crate::editor::cropping_tool_id(s) {
                Some(tool) => icon(IconId::Tool(&tool)),
                None => icon(IconId::Ui(crate::icons::A_TOOL_WITHOUT_ITS_ICON)),
            },
            Tab::Edit => icon(UiIcon::Adjust.into()),
            Tab::Masks => icon(UiIcon::Mask.into()),
            Tab::Export => icon(UiIcon::Export.into()),
        }
    }

    fn shortcut(self) -> &'static str {
        match self {
            Tab::Geometry => "R",
            Tab::Edit => "D",
            Tab::Masks => "M",
            Tab::Export => "Ctrl+E",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Tab::Geometry => "desk-tab-geometry",
            Tab::Edit => "desk-tab-edit",
            Tab::Masks => "desk-tab-masks",
            Tab::Export => "desk-tab-export",
        }
    }

    pub(crate) fn go(self, s: &mut State) {
        let from = Tab::of(s);
        if from == self {
            return;
        }
        match from {
            Tab::Export => {
                export_ui::close(s);
            }
            Tab::Masks => {
                masks::leave(s);
            }
            Tab::Geometry => s.close_panels(),
            Tab::Edit => {}
        }
        match self {
            Tab::Geometry => {
                s.close_panels();
                if let Some(tool) = crate::editor::cropping_tool_id(s) {
                    open_cell(s, &tool.0);
                }
            }
            Tab::Masks => {
                s.close_panels();
                masks::enter(s, None);
            }
            Tab::Export => s.open_export_panel(),
            Tab::Edit => {}
        }
    }
}

pub(super) fn bar(s: &State) -> El {
    let accent = tok::accent(0, true);
    let now = Tab::of(s);
    let editing = s.session.doc.rec().is_some() && s.engine.get().is_some();
    Tab::ALL.into_iter().fold(
        row()
            .key("desk-tabs")
            .w_full()
            .h(TAB_H)
            .px(SIDE_PAD)
            .role("tablist"),
        |bar, tab| {
            let on = tab == now;
            let b = col()
                .key(tab.key())
                .grow(1.0)
                .h_full()
                .center()
                .hover(hover_fill())
                .press(press_fill())
                .role("tab")
                .checked(on)
                .label(tab.title())
                .help(format!("{} ({})", tab.title(), tab.shortcut()))
                .child(
                    tab.icon(s)
                        .opacity(if on { 1.0 } else { 0.55 })
                        .a11y_hidden(),
                )
                .child(
                    el().size(0.0, UNDERLINE_H)
                        .w_full()
                        .absolute(0.0, TAB_H - UNDERLINE_H)
                        .fill(if on { accent } else { Color::TRANSPARENT })
                        .a11y_hidden(),
                );
            bar.child(if editing {
                b.on_press(move |s: &mut State| tab.go(s))
            } else {
                b.unavailable()
            })
        },
    )
}
