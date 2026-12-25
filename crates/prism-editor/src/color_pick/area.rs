use super::{
    AreaIs, Shown, close_with_its_tool, keys, react_to_a_change_of_the_selected,
    tool_showing_its_picked_colors,
};
use crate::document::DrawnVersion;
use crate::eyedropper::MIN_SECS_BETWEEN_PREVIEW_STARTS;
use crate::fit_size::FitRoom;
use crate::gpu_image::GpuImage;
use crate::jobs::{AppWake, Background};
use crate::needs::Needs;
use crate::session::SessionId;
use crate::stage::StageLayout;
use crate::{State, ToastKind, guard, masks};
use prism_core::Engine;
use prism_core::edit::{Combine, EditRecord, InstanceId, Mask, MaskLayer, StackEntry};
use prism_core::params::{ParamError, ParamPath};
use prism_core::render::Cancel;
use prism_core::tool::ToolId;
use rune::{El, Transition, Tx, el};
use std::time::Duration;

pub(crate) const AREA_TOOL: &str = "bitmvk.mask.picked_color";

const SECS_SHOWN_FOR_A_WHILE: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Selected {
    color: [f32; 3],
    tolerance: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Detail {
    QuickUnderTheFinger,
    LongEdge(f32),
}

impl Detail {
    fn long_edge(self) -> f32 {
        match self {
            Self::QuickUnderTheFinger => masks::PICK_PREVIEW_LONG_EDGE_PX,
            Self::LongEdge(px) => px,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct OverlayKey {
    session: SessionId,
    tool: InstanceId,
    drawn: DrawnVersion,
    selected: Selected,
    detail: Detail,
}

pub(super) struct AreaOverlay {
    req: Background<(OverlayKey, Result<GpuImage, String>)>,
    image: GpuImage,
    shown: Option<OverlayKey>,
    failed: Option<OverlayKey>,
    last_start_under_the_finger: Option<f64>,
}

impl AreaOverlay {
    pub(super) fn new(wake: &AppWake) -> Self {
        Self {
            req: wake.background(),
            image: GpuImage::new(),
            shown: None,
            failed: None,
            last_start_under_the_finger: None,
        }
    }

    pub(super) fn in_flight(&self) -> bool {
        self.req.in_flight()
    }
}

fn wanted(s: &State) -> Option<OverlayKey> {
    if s.open_in_flight() || !s.has_preview || s.session.original.holding() {
        return None;
    }
    let tool = tool_showing_its_picked_colors(s)?;
    s.find_instance(tool).filter(|inst| inst.enabled())?;
    let shown = Shown::now(s, tool)?;
    let changes_the_color = [keys::field(tool), keys::strip(tool)]
        .iter()
        .any(|control| s.drag_moved.contains(control));
    let is_shown = s.color_pick.area_is != AreaIs::Hidden && !changes_the_color;
    if !shown.follows_the_finger && !is_shown {
        return None;
    }
    let color = shown.picks.selected()?;
    Some(OverlayKey {
        session: s.session.id(),
        tool,
        drawn: s.session.doc.drawn_version(),
        selected: Selected {
            color: color.color,
            tolerance: color.tolerance,
        },
        detail: if shown.follows_the_finger {
            Detail::QuickUnderTheFinger
        } else if s.session.doc.history().in_gesture() {
            Detail::LongEdge(s.drag_long_edge())
        } else {
            let frame = s.session.shown.base_frame_px;
            Detail::LongEdge(s.fit_room().develop_long_edge_of(frame))
        },
    })
}

fn render_area(
    eng: &Engine,
    mut rec: EditRecord,
    key: OverlayKey,
    fit: FitRoom,
    binned: bool,
    stale: Cancel,
) -> Result<GpuImage, String> {
    let def = (eng.registry().tool(&ToolId::new(AREA_TOOL)))
        .expect("the tool that covers a picked color is built in");
    let (place, at) =
        crate::stack::place_of(&rec, key.tool).ok_or("The tool is not in the stack")?;
    let mask = rec.edit(eng.registry(), |rec| {
        let mut source = rec.instance(def);
        source.write_param(def, &ParamPath::key(super::COLOR), key.selected.color)?;
        source.write_param(
            def,
            &ParamPath::key(super::TOLERANCE),
            key.selected.tolerance,
        )?;
        let area = MaskLayer {
            source,
            combine: Combine::Add,
            density: 1.0,
            invert: false,
        };
        let mask = Mask {
            layers: vec![area],
            ..Mask::default()
        };
        let stack = rec.mask_stack("", mask);
        let id = stack.id();
        rec.insert(place, at, StackEntry::Masked(stack));
        Ok::<_, ParamError>(id)
    });
    let mask = mask.map_err(|e| e.to_string())?;
    let overlay = masks::overlay_of(mask);
    let long_edge = key.detail.long_edge();
    masks::render_at(eng, &rec, overlay, long_edge, fit, binned, stale)
}

pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> Needs {
    close_with_its_tool(s);
    let mut changed = match tool_showing_its_picked_colors(s) {
        Some(id) => react_to_a_change_of_the_selected(s, id),
        None => s.color_pick.watched.take().is_some(),
    };
    if let Some((key, area)) = s.color_pick.area.req.take()
        && key.session == s.session.id()
    {
        changed = true;
        match area {
            Ok(image) => {
                s.color_pick.area.image = image;
                s.color_pick.area.shown = Some(key);
            }
            Err(_) if s.gpu_lost() => {
                s.engine_lost();
                return Needs::REBUILD;
            }
            Err(e) => {
                s.color_pick.area.failed = Some(key);
                s.toast_what_happened(format!("Could not show the area: {e}"), ToastKind::Error);
            }
        }
    }
    changed |= hide_after_a_while(s, tx);
    let Some(key) = wanted(s) else {
        s.color_pick.area.failed = None;
        if s.color_pick.area.shown.take().is_some() {
            s.color_pick.area.image = GpuImage::new();
            changed = true;
        }
        return Needs::rebuild_if(changed);
    };
    let area = &s.color_pick.area;
    if !area.req.is_pending() && area.shown != Some(key) && area.failed != Some(key) {
        match secs_until_the_finger_may_ask_again(s, key) {
            Some(wait) => tx.wake_after(Duration::from_secs_f64(wait)),
            None => request(s, key),
        }
    }
    Needs::rebuild_if(changed)
}

fn hide_after_a_while(s: &mut State, tx: &mut Tx) -> bool {
    let clock = s.clock;
    match s.color_pick.area_is {
        AreaIs::ShownForAWhileOnceDrawn => {
            let (drawn, wanted) = (s.color_pick.area.shown, wanted(s));
            let is_done = drawn.is_some() && drawn == wanted;
            if is_done && !s.session.doc.history().in_gesture() {
                s.color_pick.area_is = AreaIs::ShownUntil(clock + SECS_SHOWN_FOR_A_WHILE);
                tx.wake_after(Duration::from_secs_f64(SECS_SHOWN_FOR_A_WHILE));
            }
            false
        }
        AreaIs::ShownUntil(end) if clock >= end => {
            s.color_pick.area_is = AreaIs::Hidden;
            true
        }
        AreaIs::ShownUntil(end) => {
            tx.wake_after(Duration::from_secs_f64(end - clock));
            false
        }
        AreaIs::Hidden | AreaIs::KeptOn => false,
    }
}

fn secs_until_the_finger_may_ask_again(s: &State, key: OverlayKey) -> Option<f64> {
    if key.detail != Detail::QuickUnderTheFinger {
        return None;
    }
    let last = s.color_pick.area.last_start_under_the_finger?;
    let wait = MIN_SECS_BETWEEN_PREVIEW_STARTS - (s.clock - last);
    (wait > 0.0).then_some(wait)
}

fn request(s: &mut State, key: OverlayKey) {
    let Some(eng) = s.engine.cloned() else { return };
    let Some(rec) = s.session.doc.snapshot_with(key.tool, eng.registry()) else {
        return;
    };
    let (life, fit) = (s.session.life(), s.fit_room());
    let binned = s.session.shown.uses_binned_stage;
    if key.detail == Detail::QuickUnderTheFinger {
        s.color_pick.area.last_start_under_the_finger = Some(s.clock);
    }
    s.color_pick.area.req.request(move || {
        let area = guard(
            move || render_area(&eng, (*rec).clone(), key, fit, binned, &|| life.ended()),
            |e| e,
        );
        (key, area)
    });
}

pub(crate) fn area_shown(s: &State) -> Option<&GpuImage> {
    let (now, area) = (wanted(s)?, &s.color_pick.area);
    let shown = area.shown?;
    (now.session == shown.session && now.tool == shown.tool).then_some(&area.image)
}

pub(crate) fn area(s: &State, lay: &StageLayout) -> Option<El> {
    let [x, y, w, h] = lay.baked.image_rect(lay.size, lay.aspect).to_xywh();
    Some(
        area_shown(s)?.paint_over(
            el().key(keys::AREA)
                .absolute(x, y)
                .size(w, h)
                .transition(Transition::none())
                .a11y_hidden(),
        ),
    )
}
