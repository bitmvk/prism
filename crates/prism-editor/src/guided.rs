//! Guided geometry: the guides on the photo and the Guided panel.

use super::*;

/// How long a guide picked in the Guided panel's list flashes on the photo.
pub(crate) const GUIDE_FLASH_SECS: f64 = 0.6;

/// Dash and gap lengths, in points, of a guide's dotted continuation to the photo's edges.
pub(crate) const GUIDE_DASH: f32 = 6.0;

pub(crate) const GUIDE_GAP: f32 = 5.0;

/// A Guided Upright guide in the geometry tool's input frame (pre-transform). A hidden
/// guide (`enabled` false) stays in the list but is left out of the solve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Guide {
    pub(crate) start: Pt,
    pub(crate) end: Pt,
    pub(crate) enabled: bool,
}

/// What a Guided Upright drag edits.
#[derive(Clone, Copy, Debug)]
pub(crate) enum GuideTarget {
    /// A new guide, created in the local list once the drag crosses the touch slop.
    New,
    /// An existing guide's endpoint (0 = start, 1 = end).
    Endpoint(usize, usize),
}

/// Active Guided Upright drag. The guide list is edited locally and mapped through the
/// params snapshot taken at Down; nothing is written to the tool until Up, so the solve
/// cannot move the transform under the finger.
#[derive(Clone, Debug)]
pub(crate) struct GuideDrag {
    pub(crate) instance: InstanceId,
    pub(crate) target: GuideTarget,
    /// The guide list as it looks during the drag (committed list plus the local edit).
    pub(crate) guides: Vec<Guide>,
    /// The instance params at Down: mapping and drawing stay in this transform.
    pub(crate) params: Params,
    /// Where a new guide started, in input-frame coordinates.
    pub(crate) anchor: Pt,
    /// Whether the drag crossed the touch slop: the new guide has been added to `guides`,
    /// or the dragged endpoint follows the finger. A tap on an endpoint handle (which may
    /// sit where its guide leaves the screen) leaves the guide as it is.
    pub(crate) created: bool,
    /// The displayed image rect `[x, y, w, h]` and output frame the drag maps through.
    pub(crate) img: [f32; 4],
    pub(crate) out_frame: Rect,
}

/// Opens the Guided panel on geometry instance `id`: its guides can be picked and edited,
/// and Add guide arms drawing new ones.
pub(crate) fn open_guided(s: &mut State, id: InstanceId) {
    s.guided_open = Some(id);
    s.guide_armed = false;
    s.guide_selected = None;
    s.guide_flash_until = 0.0;
    s.guide_drag = None;
    s.instance_menu = false;
    s.clear_photo_tap();
}

/// Closes the Guided panel (Back, or the system back key), returning to the Geometry tab.
/// Returns whether it was open.
pub(crate) fn leave_guided(s: &mut State) -> bool {
    if s.guided_open.is_none() {
        return false;
    }
    s.guided_open = None;
    s.guide_armed = false;
    s.guide_selected = None;
    s.guide_flash_until = 0.0;
    s.guide_drag = None;
    true
}

/// Back from the Guided panel, once its unapplied guides are settled
/// ([`pending_guides::then`]). Returns whether it was open.
pub(crate) fn back_from_guided(s: &mut State) -> bool {
    if s.guided_open.is_none() {
        return false;
    }
    pending_guides::then(s, |s| {
        leave_guided(s);
    });
    true
}

/// Selects guide `index` of instance `id` (or none), remembering the list's length so an
/// undo or redo that changes it clears the selection (`State::guide_selected_len`).
pub(crate) fn select_guide(s: &mut State, id: InstanceId, index: Option<usize>) {
    s.guide_selected = index;
    s.guide_selected_len = s
        .find_instance(id)
        .map_or(0, |i| pending_guides::shown(s, i).len());
}

/// Guided Upright's own panel, opened from the Geometry tab: Back to Geometry, a full-width
/// Add guide row, one stack-style row per guide with show/hide and delete, and last the
/// Geometry tab's Constrain crop switch (the same setting). Picking a row selects its
/// guide, which is highlighted (and briefly flashes) on the photo. While it is open,
/// dragging an endpoint edits that guide; after Add guide, a drag on the photo draws a new
/// one. Those two wait for Done, pinned under the rows while any are unapplied
/// ([`pending_guides`]); hide, show and delete apply at once, with whatever was pending.
pub(crate) fn guided_panel(s: &State, inst: &Instance) -> PanelParts {
    let t = tok::theme(true);
    let id = inst.id;
    let guides = pending_guides::shown(s, inst);
    let header = row()
        .key("guided-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            panel_button(
                s,
                format!("guided-back-{}", id.0),
                "ui:back",
                "Back to Geometry",
            )
            .on_press(|s: &mut State| {
                pending_guides::then(s, |s| {
                    leave_guided(s);
                });
            }),
        )
        .child(
            text("Guided Upright")
                .key("guided-title")
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .px(4.0)
                .truncate()
                .role("heading"),
        );
    let full = guides.len() >= GUIDE_MAX;
    // Armed and with room: an undo or redo can reach four guides while armed.
    let drawing = s.guide_armed && !full;
    let add = row()
        .key(format!("guide-add-{}", id.0))
        .w_full()
        .h(STACK_ROW_H)
        .px(4.0)
        .gap(10.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(if full {
            format!("Add guide, at most {GUIDE_MAX}")
        } else {
            "Add guide".to_string()
        })
        .opacity(if full { 0.38 } else { 1.0 })
        .child(icon(s, "ui:add", 20.0).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden()
                .child(text("Add guide").font(type_::BODY).color(t.text))
                .child(
                    text(if drawing {
                        "Drag on the photo along an edge".to_string()
                    } else {
                        format!("{}/{GUIDE_MAX}", guides.len())
                    })
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .truncate(),
                ),
        )
        .on_press(move |s: &mut State| add_guide(s, id));
    let add = if drawing {
        add.fill(t.control_off)
    } else {
        add
    };
    let mut list = col()
        .key(format!("panel-guided-{}", id.0))
        .w_full()
        .gap(STACK_ROW_GAP)
        .pt(STACK_ROW_GAP)
        .child(add);
    // Labels follow how a guide looks on the photo (after rotate 90°, flips and the
    // transform), not its input-frame direction.
    let map = s
        .engine
        .as_ref()
        .zip(s.rec.as_ref())
        .and_then(|(eng, rec)| {
            let forward = eng.registry().tool(&inst.tool)?.callbacks.forward.clone()?;
            let ctx = s.tool_ctx_cached(eng, rec, inst, s.pending_place(id))?;
            Some((forward, ctx, inst.params.clone()))
        });
    for (i, guide) in guides.iter().enumerate() {
        let (a, b) = match &map {
            Some((forward, ctx, params)) => (
                forward(params, ctx, guide.start),
                forward(params, ctx, guide.end),
            ),
            None => (guide.start, guide.end),
        };
        let dx = (b.x - a.x).abs();
        let dy = (b.y - a.y).abs();
        let name = format!(
            "Guide {} · {}",
            i + 1,
            if dy >= dx { "vertical" } else { "horizontal" }
        );
        let select = move |s: &mut State| {
            select_guide(s, id, Some(i));
            s.guide_flash_until = s.clock + GUIDE_FLASH_SECS;
        };
        list = list.child(
            entry_row(format!("guide-row-{i}"), s.guide_selected == Some(i))
                .child(
                    entry_name(name.clone(), guide.enabled)
                        .key(format!("guide-name-{i}"))
                        .role("button")
                        .label(format!("Select {name}"))
                        .on_press(select),
                )
                .child(
                    entry_button(
                        s,
                        format!("guide-toggle-{i}"),
                        if guide.enabled { "ui:on" } else { "ui:off" },
                        if guide.enabled {
                            "Hide guide"
                        } else {
                            "Show guide"
                        },
                    )
                    .on_press(move |s: &mut State| {
                        let Some(mut guides) =
                            s.find_instance(id).map(|i| pending_guides::shown(s, i))
                        else {
                            return;
                        };
                        if let Some(g) = guides.get_mut(i) {
                            g.enabled = !g.enabled;
                            pending_guides::apply(s, id, &guides);
                        }
                    }),
                )
                .child(
                    entry_button(s, format!("guide-delete-{i}"), "ui:remove", "Delete guide")
                        .on_press(move |s: &mut State| {
                            let Some(mut guides) =
                                s.find_instance(id).map(|i| pending_guides::shown(s, i))
                            else {
                                return;
                            };
                            if i < guides.len() {
                                guides.remove(i);
                                let selected = match s.guide_selected {
                                    Some(sel) if sel == i => None,
                                    Some(sel) if sel > i => Some(sel - 1),
                                    other => other,
                                };
                                pending_guides::apply(s, id, &guides);
                                select_guide(s, id, selected);
                            }
                        }),
                ),
        );
    }
    list = list.child(constrain_toggle(s, id, "Constrain crop"));
    PanelParts::new(header, list).with_footer(pending_guides::done_button(s, id))
}

/// Add guide: arms drawing one guide on the photo (press where it starts, drag along the
/// edge, release where it ends), or puts it away when already armed. Drawing that guide
/// puts it away, so each further guide takes another tap; Back puts it away too. At four
/// guides ([`GUIDE_MAX`]) it does not arm.
pub(crate) fn add_guide(s: &mut State, id: InstanceId) {
    let count = s
        .find_instance(id)
        .map_or(GUIDE_MAX, |i| pending_guides::shown(s, i).len());
    s.guide_armed = !s.guide_armed && count < GUIDE_MAX;
    s.clear_photo_tap();
}

/// The guide list stored in a geometry instance's `geometry.guides`, shown and hidden.
pub(crate) fn instance_guides(inst: &Instance) -> Vec<Guide> {
    let Some(ParamValue::List(items)) = inst.params.get_at("geometry.guides") else {
        return Vec::new();
    };
    let field = |v: &ParamValue, key: &str| match v {
        ParamValue::Struct(m) => m.get(key).cloned(),
        _ => None,
    };
    let point = |v: &ParamValue, key: &str| match field(v, key) {
        Some(ParamValue::Point(p)) => Some(p),
        _ => None,
    };
    items
        .iter()
        .filter_map(|v| {
            Some(Guide {
                start: point(v, "start")?,
                end: point(v, "end")?,
                enabled: !matches!(field(v, "enabled"), Some(ParamValue::Bool(false))),
            })
        })
        .take(GUIDE_MAX)
        .collect()
}

pub(crate) fn guides_value(guides: &[Guide]) -> ParamValue {
    ParamValue::List(
        guides
            .iter()
            .map(|guide| {
                ParamValue::Struct(BTreeMap::from([
                    ("start".to_string(), ParamValue::Point(guide.start)),
                    ("end".to_string(), ParamValue::Point(guide.end)),
                    ("enabled".to_string(), ParamValue::Bool(guide.enabled)),
                ]))
            })
            .collect(),
    )
}

/// Writes the whole guide list through the core, so the tool's `on_change` re-solves the
/// hidden Guided Upright offsets.
pub(crate) fn write_guides(s: &mut State, id: InstanceId, guides: &[Guide], quality: Quality) {
    set_param_value(
        s,
        id,
        &[Seg::Key("geometry".into()), Seg::Key("guides".into())],
        guides_value(guides),
        quality,
    );
}

/// A guide's two endpoints on screen (stage points).
pub(crate) type GuideSegment = ([f32; 2], [f32; 2]);

/// Each guide's endpoints on screen, `None` for a hidden guide (it takes no touches).
pub(crate) fn guide_screen_segments(
    guides: &[Guide],
    params: &Params,
    ctx: &Ctx,
    out_frame: Rect,
    img: [f32; 4],
    forward: &MapFn,
) -> Vec<Option<GuideSegment>> {
    guides
        .iter()
        .map(|guide| {
            guide.enabled.then(|| {
                (
                    widgets::image_to_local(forward(params, ctx, guide.start), out_frame, img),
                    widgets::image_to_local(forward(params, ctx, guide.end), out_frame, img),
                )
            })
        })
        .collect()
}

/// Liang–Barsky: the parameter range `(t0, t1)` of the infinite line through `a` (t = 0) and
/// `b` (t = 1) inside the rect `r` (`[x, y, w, h]`); `None` when it misses the rect or the
/// ends coincide.
pub(crate) fn line_range(a: [f32; 2], b: [f32; 2], r: [f32; 4]) -> Option<(f32, f32)> {
    let d = [b[0] - a[0], b[1] - a[1]];
    if d[0].hypot(d[1]) < 1e-3 || r[2] <= 0.0 || r[3] <= 0.0 {
        return None;
    }
    let (mut t0, mut t1) = (f32::NEG_INFINITY, f32::INFINITY);
    for (p, q) in [
        (-d[0], a[0] - r[0]),
        (d[0], r[0] + r[2] - a[0]),
        (-d[1], a[1] - r[1]),
        (d[1], r[1] + r[3] - a[1]),
    ] {
        if p.abs() < 1e-9 {
            if q < 0.0 {
                return None;
            }
        } else if p < 0.0 {
            t0 = t0.max(q / p);
        } else {
            t1 = t1.min(q / p);
        }
    }
    (t0 <= t1).then_some((t0, t1))
}

/// Where guide segments' endpoint handles show and are grabbed: each endpoint where it is
/// when it lies inside `visible` (the photo on screen), else moved along its guide to where
/// the guide leaves `visible`. The Guided panel shows the cropped result, so an endpoint can
/// lie outside it; its guide keeps its true position until that handle is dragged. A guide
/// with nothing on screen has no handles.
pub(crate) fn visible_handles(segments: &[Option<GuideSegment>], visible: [f32; 4]) -> Vec<Option<GuideSegment>> {
    segments
        .iter()
        .map(|seg| {
            let (a, b) = (*seg)?;
            let (t0, t1) = line_range(a, b, visible)?;
            let (t0, t1) = (t0.max(0.0), t1.min(1.0));
            let at = |t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            (t0 <= t1).then(|| (at(t0), at(t1)))
        })
        .collect()
}

/// The intersection of two `[x, y, w, h]` rects (zero-sized when they do not overlap).
pub(crate) fn clip_rect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
}

/// The parts of the infinite line through `a` and `b` that lie inside the rect `img`
/// (`[x, y, w, h]`) beyond each end: `(edge, a)` and `(b, edge)`, each only as far as it
/// stays inside. Empty when the line misses the rect or the ends coincide.
pub(crate) fn guide_extensions(a: [f32; 2], b: [f32; 2], img: [f32; 4]) -> Vec<GuideSegment> {
    let Some((t0, t1)) = line_range(a, b, img) else {
        return Vec::new();
    };
    let d = [b[0] - a[0], b[1] - a[1]];
    let at = |t: f32| [a[0] + d[0] * t, a[1] + d[1] * t];
    let mut out = Vec::new();
    if t0 < 0.0 {
        out.push((at(t0), at(0.0f32.min(t1))));
    }
    if t1 > 1.0 {
        out.push((at(1.0f32.max(t0)), at(t1)));
    }
    out
}

/// The most dashes one extension draws; a longer one gets longer dashes and gaps.
pub(crate) const MAX_DASHES: f32 = 200.0;

/// `from → to` cut into dashes of `dash` points with `gap` points between them, stretched
/// so there are at most [`MAX_DASHES`].
pub(crate) fn dashes(from: [f32; 2], to: [f32; 2], dash: f32, gap: f32) -> Vec<[[f32; 2]; 2]> {
    let len = (to[0] - from[0]).hypot(to[1] - from[1]);
    if len <= 0.0 {
        return Vec::new();
    }
    let dir = [(to[0] - from[0]) / len, (to[1] - from[1]) / len];
    let stretch = (len / ((dash + gap) * MAX_DASHES)).max(1.0);
    let (dash, gap) = (dash * stretch, gap * stretch);
    let at = |t: f32| [from[0] + dir[0] * t, from[1] + dir[1] * t];
    let mut out = Vec::new();
    let mut t = 0.0;
    while t < len {
        out.push([at(t), at((t + dash).min(len))]);
        t += dash + gap;
    }
    out
}

pub(crate) fn segment_distance(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-6 {
        return ((p[0] - a[0]).powi(2) + (p[1] - a[1]).powi(2)).sqrt();
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
    ((p[0] - (a[0] + t * dx)).powi(2) + (p[1] - (a[1] + t * dy)).powi(2)).sqrt()
}

pub(crate) fn nearest_guide(segments: &[Option<GuideSegment>], x: f32, y: f32) -> Option<usize> {
    segments
        .iter()
        .enumerate()
        .filter_map(|(i, seg)| {
            let (a, b) = (*seg)?;
            let d = segment_distance([x, y], a, b);
            (d <= widgets::HIT_R).then_some((i, d))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The nearest guide endpoint within the standard canvas hit radius.
pub(crate) fn nearest_guide_endpoint(
    segments: &[Option<GuideSegment>],
    x: f32,
    y: f32,
) -> Option<(usize, usize)> {
    segments
        .iter()
        .enumerate()
        .filter_map(|(i, seg)| seg.map(|(a, b)| (i, a, b)))
        .flat_map(|(i, a, b)| [(i, 0, a), (i, 1, b)])
        .filter_map(|(i, endpoint, at)| {
            let d = ((at[0] - x).powi(2) + (at[1] - y).powi(2)).sqrt();
            (d <= widgets::HIT_R).then_some((i, endpoint, d))
        })
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(i, endpoint, _)| (i, endpoint))
}

/// The final-output position under a stage point (`img` is the displayed image rect).
pub(crate) fn screen_to_output(x: f32, y: f32, img: [f32; 4], out_frame: Rect) -> Option<Pt> {
    if img[2] <= 0.0 || img[3] <= 0.0 {
        return None;
    }
    Some(Pt::new(
        out_frame.min.x + (x - img[0]) / img[2] * out_frame.width(),
        out_frame.min.y + (y - img[1]) / img[3] * out_frame.height(),
    ))
}

pub(crate) fn clamp_to_frame(p: Pt, frame: Rect) -> Pt {
    Pt::new(
        p.x.clamp(frame.min.x, frame.max.x),
        p.y.clamp(frame.min.y, frame.max.y),
    )
}

/// Guided Upright over the previewed output: guide lines and endpoint handles, plus
/// the input layer that draws new guides and drags endpoints.
pub(crate) fn guide_canvas(
    s: &State,
    id: InstanceId,
    def: &ToolDef,
    inst: &Instance,
    ctx: Ctx,
    lay: &StageLayout,
    hide_visuals: bool,
) -> Option<(El, El)> {
    let aspect = lay.aspect;
    // Unapplied guides draw through the applied transform the photo still shows.
    let guides = pending_guides::shown(s, inst);
    let armed = s.guided_open == Some(id);
    if guides.is_empty() && !armed {
        return None;
    }
    // The selected guide is highlighted while the Guided panel is open, and flashes for a
    // moment after it is picked in the list (`flash` runs 1 → 0).
    let selected = s.guide_selected.filter(|_| armed);
    let flash = ((s.guide_flash_until - s.clock) / GUIDE_FLASH_SECS).clamp(0.0, 1.0) as f32;
    let forward = def.callbacks.forward.clone()?;
    let inverse = def.callbacks.inverse.clone()?;
    // While dragging, draw the local guide list through the params snapshot taken at Down.
    // Reading the live params here would make the solve chase the finger.
    let drag = s.guide_drag.as_ref().filter(|cd| cd.instance == id);
    let (draw_guides, draw_params) = match drag {
        Some(cd) => (cd.guides.clone(), cd.params.clone()),
        None => (guides.clone(), inst.params.clone()),
    };
    // `forward` returns coordinates in the final output (crop undone and re-origined), so
    // the display frame is the effective crop's size, not its position in the pre-crop frame.
    let out_frame = def
        .callbacks
        .bounds
        .as_ref()
        .map(|b| {
            let r = b(&draw_params, &ctx, ctx.frame);
            Rect::from_size(r.width().max(1e-4), r.height().max(1e-4))
        })
        .unwrap_or(ctx.frame);
    // Endpoint handles of the shown guides: separate elements that keep their size while
    // the photo scales live ([`widgets::handle_el`]).
    let lines = s.line_layer(lay);
    let handles: Vec<[f32; 2]> = if hide_visuals {
        Vec::new()
    } else {
        let img = lines.img;
        let segments =
            guide_screen_segments(&draw_guides, &draw_params, &ctx, out_frame, img, &forward);
        let visible = clip_rect(img, [0.0, 0.0, lay.size[0], lay.size[1]]);
        visible_handles(&segments, visible)
            .into_iter()
            .flatten()
            .flat_map(|(a, b)| [a, b])
            .filter(|p| p[0].is_finite() && p[1].is_finite())
            .collect()
    };
    let draw_forward = forward.clone();
    let draw_ctx = ctx.clone();
    let guide_lines = widgets::photo_lines(
        format!("guide-lines-{}", id.0),
        &lines,
        move |img, [w, h], _| {
            if hide_visuals || w <= 0.0 || h <= 0.0 {
                return Shape::new();
            }
            let mut shape = Shape::new();
            let accent = tok::accent(0, true);
            for (i, guide) in draw_guides.iter().enumerate() {
                let a = draw_forward(&draw_params, &draw_ctx, guide.start);
                let b = draw_forward(&draw_params, &draw_ctx, guide.end);
                if !(a.x.is_finite() && a.y.is_finite() && b.x.is_finite() && b.y.is_finite()) {
                    continue;
                }
                let a = widgets::image_to_local(a, out_frame, img);
                let b = widgets::image_to_local(b, out_frame, img);
                let is_selected = selected == Some(i);
                if is_selected && flash > 0.0 {
                    // Two quick pulses of a wide accent glow (dimmer for a hidden guide).
                    let pulse = (flash * std::f32::consts::PI * 4.0).sin().abs() * flash;
                    let strength = if guide.enabled { 0.6 } else { 0.35 };
                    shape = shape.stroke(vec![a, b], 14.0, accent.alpha(strength * pulse));
                }
                if !guide.enabled {
                    // Hidden: a faint line (faint accent when selected), no handles; it is
                    // not in the solve.
                    let line = if is_selected {
                        accent.alpha(0.6)
                    } else {
                        Color::WHITE.alpha(0.35)
                    };
                    shape = shape.stroke(vec![a, b], 1.5, line);
                    continue;
                }
                // Dotted continuation past both ends to the photo's edges, so the guide can
                // be laid along a whole wall or horizon. Clipped to what is on screen.
                let visible = clip_rect(img, [0.0, 0.0, w, h]);
                for (from, to) in guide_extensions(a, b, visible) {
                    for dash in dashes(from, to, GUIDE_DASH, GUIDE_GAP) {
                        shape = shape
                            .stroke(dash.to_vec(), 3.0, Color::BLACK.alpha(0.45))
                            .stroke(dash.to_vec(), 1.5, Color::WHITE.alpha(0.85));
                    }
                }
                let line = if is_selected { accent } else { Color::WHITE };
                shape = shape
                    .stroke(vec![a, b], 4.0, Color::BLACK.alpha(0.55))
                    .stroke(vec![a, b], if is_selected { 3.0 } else { 2.0 }, line);
            }
            shape
        },
    );
    let mut visuals = el()
        .key(format!("guide-canvas-vis-{}", id.0))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(Transition::none())
        .a11y_hidden()
        .child(guide_lines);
    for (i, at) in handles.into_iter().enumerate() {
        visuals = visuals.child(widgets::handle_el(
            format!("guide-handle-{i}"),
            at,
            &lines.counter,
        ));
    }
    let drag_inverse = inverse.clone();
    let drag_ctx = ctx.clone();
    let input = el()
        .key(format!("guide-canvas-{}", id.0))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let img = s.zoom.image_rect(d.w, d.h, aspect);
            match d.phase {
                Phase::Down => {
                    s.guide_drag = None;
                    s.guide_photo_drag = None;
                    let Some(inst) = s.find_instance(id) else {
                        return;
                    };
                    let params = inst.params.clone();
                    let committed = pending_guides::shown(s, inst);
                    let segments = guide_screen_segments(
                        &committed, &params, &drag_ctx, out_frame, img, &forward,
                    );
                    // Double-tapping a shown guide (including one of its endpoint handles)
                    // removes it.
                    if d.clicks >= 2
                        && let Some(i) = nearest_guide(&segments, d.x, d.y)
                    {
                        s.clear_photo_tap();
                        s.cancel_original_speculation();
                        if i < committed.len() {
                            let mut guides = committed;
                            guides.remove(i);
                            pending_guides::apply(s, id, &guides);
                            select_guide(s, id, None);
                        }
                        return;
                    }
                    let visible = clip_rect(img, [0.0, 0.0, d.w, d.h]);
                    if let Some((index, endpoint)) =
                        nearest_guide_endpoint(&visible_handles(&segments, visible), d.x, d.y)
                    {
                        s.clear_photo_tap();
                        s.cancel_original_speculation();
                        select_guide(s, id, Some(index));
                        s.guide_drag = Some(GuideDrag {
                            instance: id,
                            target: GuideTarget::Endpoint(index, endpoint),
                            guides: committed,
                            params,
                            anchor: Pt::default(),
                            created: false,
                            img,
                            out_frame,
                        });
                        return;
                    }
                    let Some(out) = screen_to_output(d.x, d.y, img, out_frame) else {
                        s.guide_photo_drag = Some(id);
                        crate::handle_photo_drag(s, d, aspect, tx);
                        return;
                    };
                    let at = clamp_to_frame(drag_inverse(&params, &drag_ctx, out), drag_ctx.frame);
                    // Drawing is armed by Add guide; at four guides a drag pans instead.
                    if s.guided_open == Some(id) && s.guide_armed && committed.len() < GUIDE_MAX {
                        s.clear_photo_tap();
                        s.cancel_original_speculation();
                        // The guide is added on the first Move, so a tap does not write.
                        s.guide_drag = Some(GuideDrag {
                            instance: id,
                            target: GuideTarget::New,
                            guides: committed,
                            params,
                            anchor: at,
                            created: false,
                            img,
                            out_frame,
                        });
                        return;
                    }
                    s.guide_photo_drag = Some(id);
                    crate::handle_photo_drag(s, d, aspect, tx);
                }
                Phase::Move => {
                    if s.guide_photo_drag == Some(id) {
                        crate::handle_photo_drag(s, d, aspect, tx);
                        return;
                    }
                    let Some(mut cd) = s.guide_drag.clone() else {
                        return;
                    };
                    if cd.instance != id {
                        s.guide_drag = None;
                        return;
                    }
                    let Some(out) = screen_to_output(d.x, d.y, cd.img, cd.out_frame) else {
                        return;
                    };
                    let at =
                        clamp_to_frame(drag_inverse(&cd.params, &drag_ctx, out), drag_ctx.frame);
                    match cd.target {
                        GuideTarget::Endpoint(index, endpoint) => {
                            if !cd.created {
                                if d.dx.hypot(d.dy) < widgets::DRAG_SLOP {
                                    return;
                                }
                                cd.created = true;
                            }
                            if let Some(guide) = cd.guides.get_mut(index) {
                                if endpoint == 0 {
                                    guide.start = at;
                                } else {
                                    guide.end = at;
                                }
                            }
                        }
                        GuideTarget::New => {
                            if !cd.created {
                                if d.dx.hypot(d.dy) < widgets::DRAG_SLOP {
                                    return;
                                }
                                if cd.guides.len() >= GUIDE_MAX {
                                    s.guide_drag = None;
                                    return;
                                }
                                cd.guides.push(Guide {
                                    start: cd.anchor,
                                    end: at,
                                    enabled: true,
                                });
                                cd.created = true;
                            } else if let Some(guide) = cd.guides.last_mut() {
                                guide.end = at;
                            }
                        }
                    }
                    s.guide_drag = Some(cd);
                }
                Phase::Up => {
                    if s.guide_photo_drag == Some(id) {
                        crate::handle_photo_drag(s, d, aspect, tx);
                        s.guide_photo_drag = None;
                        return;
                    }
                    let Some(mut cd) = s.guide_drag.take() else {
                        return;
                    };
                    if cd.instance != id || d.cancelled() {
                        return;
                    }
                    if let Some(out) = screen_to_output(d.x, d.y, cd.img, cd.out_frame) {
                        let at = clamp_to_frame(
                            drag_inverse(&cd.params, &drag_ctx, out),
                            drag_ctx.frame,
                        );
                        match cd.target {
                            GuideTarget::Endpoint(index, endpoint) if cd.created => {
                                if let Some(guide) = cd.guides.get_mut(index) {
                                    if endpoint == 0 {
                                        guide.start = at;
                                    } else {
                                        guide.end = at;
                                    }
                                }
                            }
                            GuideTarget::New if cd.created => {
                                if let Some(guide) = cd.guides.last_mut() {
                                    guide.end = at;
                                }
                            }
                            GuideTarget::Endpoint(..) | GuideTarget::New => {}
                        }
                    }
                    // Added or moved guides wait for Done.
                    if cd.created {
                        pending_guides::stage(s, id, cd.guides.clone());
                    }
                    if matches!(cd.target, GuideTarget::New) && cd.created {
                        select_guide(s, id, cd.guides.len().checked_sub(1));
                        // One guide per Add guide tap: drawing it puts drawing away.
                        s.guide_armed = false;
                    }
                }
            }
        })
        .a11y_hidden();
    Some((visuals, input))
}
