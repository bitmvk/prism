use super::scopes::{Channel, Clipping, Mode, Scopes, clipping, scopes};
use super::*;
use crate::editor::Histogram;
use crate::kept::{Kept, Versioned};
use crate::{ButtonFeel, IntoButton};
use rune::LineCap;
use std::sync::Arc;

const HEIGHT: f32 = 104.0;
const BINS: usize = 256;
const CHANNEL_ALPHA: f32 = 0.55;
const CONTROL_H: f32 = 22.0;
const CHIP_W: f32 = 20.0;
const TRIANGLE: f32 = 11.0;
const TRIANGLE_HIT: f32 = TRIANGLE + 6.0;
const GRID: Color = Color {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.08,
};
const RED: Color = Color {
    r: 0.95,
    g: 0.25,
    b: 0.25,
    a: CHANNEL_ALPHA,
};
const GREEN: Color = Color {
    r: 0.25,
    g: 0.85,
    b: 0.3,
    a: CHANNEL_ALPHA,
};
const BLUE: Color = Color {
    r: 0.3,
    g: 0.45,
    b: 1.0,
    a: CHANNEL_ALPHA,
};
const LUMA: Color = Color {
    r: 0.85,
    g: 0.87,
    b: 0.9,
    a: 0.6,
};

pub(super) fn view(s: &State, width: f32) -> El {
    let v = s.desk.scope;
    let mut frame = el()
        .key(crate::desktop::keys::DESK_HISTOGRAM)
        .w_full()
        .h(HEIGHT)
        .radius(6.0)
        .fill(Color::BLACK.alpha(0.3))
        .clip_rounded(6.0)
        .role("img")
        .label(v.mode.help());
    if let Some(sc) = scopes(s) {
        let shown = shown(s, &sc.hist, v.channel);
        frame = frame.child(graph(&sc, &shown, v.mode, width));
        if v.mode == Mode::Histogram {
            frame = frame
                .child(clip_triangle(s, true, shown.clipping.shadows, width))
                .child(clip_triangle(s, false, shown.clipping.highlights, width));
        }
    }
    col()
        .w_full()
        .px(SIDE_PAD)
        .pt(SIDE_PAD)
        .pb(8.0)
        .gap(6.0)
        .child(frame)
        .child(controls(s))
}

fn graph(sc: &Scopes, shown: &Versioned<Shown>, mode: Mode, width: f32) -> El {
    match mode {
        Mode::Histogram => {
            let curves = shown.clone();
            el().w(width)
                .h(HEIGHT)
                .a11y_hidden()
                .shape_with(move |[w, h], _| curves.curves.shape(w, h))
        }
        Mode::Wave | Mode::Parade => {
            let thirds = mode == Mode::Parade;
            let mut graph = el().w(width).h(HEIGHT).a11y_hidden();
            if let Some(px) = sc.graph(mode) {
                graph = graph.child(el().w(width).h(HEIGHT).absolute(0.0, 0.0).pixels(px));
            }
            graph.child(
                el().w(width)
                    .h(HEIGHT)
                    .absolute(0.0, 0.0)
                    .shape_with(move |[w, h], _| level_grid(w, h, thirds)),
            )
        }
        Mode::Vector => {
            let side = HEIGHT - 8.0;
            let mut scope = el().size(side, side);
            if let Some(px) = sc.graph(mode) {
                scope = scope.child(el().size(side, side).absolute(0.0, 0.0).pixels(px));
            }
            el().w(width).h(HEIGHT).center().a11y_hidden().child(
                scope.child(
                    el().size(side, side)
                        .absolute(0.0, 0.0)
                        .shape_with(|[w, h], _| vector_grid(w, h)),
                ),
            )
        }
    }
}

fn level_grid(w: f32, h: f32, thirds: bool) -> Shape {
    let mut shape = (1..4).fold(Shape::new(), |sh, i| {
        let y = h * i as f32 / 4.0;
        sh.line([0.0, y], [w, y], 1.0, LineCap::Butt, GRID)
    });
    if thirds {
        for i in 1..3 {
            let x = w * i as f32 / 3.0;
            shape = shape.line([x, 0.0], [x, h], 1.0, LineCap::Butt, GRID.alpha(0.2));
        }
    }
    shape
}

fn vector_grid(w: f32, h: f32) -> Shape {
    let (cx, cy, r) = (w * 0.5, h * 0.5, w.min(h) * 0.5 - 1.0);
    let ring: Vec<[f32; 2]> = (0..=64)
        .map(|i| {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            [cx + r * a.cos(), cy + r * a.sin()]
        })
        .collect();
    let skin = 123f32.to_radians();
    Shape::new()
        .stroke(ring, 1.0, GRID.alpha(0.18))
        .line([cx - r, cy], [cx + r, cy], 1.0, LineCap::Butt, GRID)
        .line([cx, cy - r], [cx, cy + r], 1.0, LineCap::Butt, GRID)
        .line(
            [cx, cy],
            [cx + r * skin.cos(), cy - r * skin.sin()],
            1.0,
            LineCap::Butt,
            GRID.alpha(0.25),
        )
}

fn clip_triangle(s: &State, shadows: bool, clipped: bool, width: f32) -> El {
    let on = if shadows {
        s.desk.scope.show_shadows
    } else {
        s.desk.scope.show_highlights
    };
    let lit = if shadows {
        Color {
            r: 0.35,
            g: 0.55,
            b: 1.0,
            a: 1.0,
        }
    } else {
        Color {
            r: 1.0,
            g: 0.3,
            b: 0.3,
            a: 1.0,
        }
    };
    let fill = if clipped {
        lit
    } else {
        Color::WHITE.alpha(0.22)
    };
    let what = if shadows { "shadow" } else { "highlight" };
    let x = if shadows { 0.0 } else { width - TRIANGLE_HIT };
    let key = if shadows {
        "desk-clip-shadows"
    } else {
        "desk-clip-highlights"
    };
    el().size(TRIANGLE_HIT, TRIANGLE_HIT)
        .absolute(x, 0.0)
        .into_button(key, format!("Show {what} clipping"), ButtonFeel::Plain)
        .selected(on)
        .help(format!(
            "{} {what} clipping on the photo (J)",
            if on { "Hide" } else { "Show" }
        ))
        .el()
        .cursor(Cursor::Pointer)
        .child(
            el().size(TRIANGLE, TRIANGLE)
                .absolute(3.0, 3.0)
                .a11y_hidden()
                .shape_with(move |[w, h], _| {
                    let pts = if shadows {
                        vec![[0.0, 0.0], [w, 0.0], [0.0, h]]
                    } else {
                        vec![[0.0, 0.0], [w, 0.0], [w, h]]
                    };
                    let shape = Shape::new().fill(pts.clone(), fill);
                    if on {
                        let mut ring = pts;
                        ring.push(ring[0]);
                        shape.stroke(ring, 1.5, Color::WHITE)
                    } else {
                        shape
                    }
                }),
        )
        .on_press(move |s: &mut State| {
            let v = s.desk.scope;
            match shadows {
                true => super::scopes::show_clipping(s, !v.show_shadows, v.show_highlights),
                false => super::scopes::show_clipping(s, v.show_shadows, !v.show_highlights),
            }
        })
}

fn controls(s: &State) -> El {
    let t = tok::theme(true);
    let v = s.desk.scope;
    let modes = Mode::ALL.into_iter().fold(
        row()
            .key("desk-scope-modes")
            .h(CONTROL_H)
            .px(2.0)
            .py(2.0)
            .gap(2.0)
            .radius(6.0)
            .fill(Color::BLACK.alpha(0.3))
            .role("tablist"),
        |r, m| {
            let on = v.mode == m;
            r.child(
                el().key(format!("desk-scope-mode-{}", m.title().to_lowercase()))
                    .px(7.0)
                    .h_full()
                    .center()
                    .radius(4.0)
                    .fill(if on { press_fill() } else { Color::TRANSPARENT })
                    .hover(hover_fill())
                    .role("tab")
                    .checked(on)
                    .label(m.help())
                    .help(m.help())
                    .child(
                        text(m.title())
                            .font(SECTION_FONT)
                            .color(if on { t.text } else { t.text_secondary })
                            .a11y_hidden(),
                    )
                    .on_press(move |s: &mut State| s.desk.scope.mode = m),
            )
        },
    );
    let mut r = row().w_full().h(CONTROL_H).center_y().gap(6.0).child(modes);
    if v.mode == Mode::Histogram {
        r = r.child(el().grow(1.0)).child(channels(s));
    }
    r
}

fn channels(s: &State) -> El {
    let t = tok::theme(true);
    Channel::ALL
        .into_iter()
        .fold(row().h(CONTROL_H).gap(1.0), |r, c| {
            let on = s.desk.scope.channel == c;
            let (label, color, help) = match c {
                Channel::All => ("•", t.text, "All channels"),
                Channel::Luma => ("L", LUMA.alpha(1.0), "Luminance"),
                Channel::Red => ("R", RED.alpha(1.0), "Red"),
                Channel::Green => ("G", GREEN.alpha(1.0), "Green"),
                Channel::Blue => ("B", BLUE.alpha(1.0), "Blue"),
            };
            r.child(
                el().key(format!("desk-scope-channel-{}", help.to_lowercase()))
                    .size(CHIP_W, CONTROL_H)
                    .center()
                    .radius(4.0)
                    .fill(if on { press_fill() } else { Color::TRANSPARENT })
                    .hover(hover_fill())
                    .role("radio")
                    .checked(on)
                    .label(help)
                    .help(help)
                    .child(
                        text(label)
                            .font(SECTION_FONT)
                            .color(if on { color } else { color.alpha(0.55) })
                            .a11y_hidden(),
                    )
                    .on_press(move |s: &mut State| s.desk.scope.channel = c),
            )
        })
}

pub(crate) struct OfLook(Arc<Histogram>);

impl PartialEq for OfLook {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(PartialEq)]
pub(crate) struct Shown {
    curves: Curves,
    clipping: Clipping,
}

pub(crate) type ShownByLook = Kept<(OfLook, Channel), Shown>;

pub(crate) fn shown_by_look() -> ShownByLook {
    Kept::new(crate::test_seam::Seen::DeskHistogramShaped)
}

fn shown(s: &State, hist: &Arc<Histogram>, channel: Channel) -> Versioned<Shown> {
    s.desk
        .histogram
        .get((OfLook(hist.clone()), channel), || Shown {
            curves: Curves::of(hist, channel),
            clipping: clipping(hist),
        })
}

#[derive(PartialEq)]
struct Curves {
    channels: Vec<(Vec<f32>, Color)>,
}

impl Curves {
    fn of(h: &Histogram, channel: Channel) -> Self {
        let picked: Vec<(&[u32; BINS], Color)> = match channel {
            Channel::All => vec![(&h.red, RED), (&h.green, GREEN), (&h.blue, BLUE)],
            Channel::Luma => vec![(&h.luma, LUMA)],
            Channel::Red => vec![(&h.red, RED.alpha(0.8))],
            Channel::Green => vec![(&h.green, GREEN.alpha(0.8))],
            Channel::Blue => vec![(&h.blue, BLUE.alpha(0.8))],
        };
        let peak = picked
            .iter()
            .flat_map(|(c, _)| c[1..BINS - 1].iter())
            .copied()
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        let norm = |c: &[u32; BINS]| c.iter().map(|&n| (n as f32 / peak).min(1.0)).collect();
        Self {
            channels: picked.into_iter().map(|(c, col)| (norm(c), col)).collect(),
        }
    }

    fn shape(&self, w: f32, h: f32) -> Shape {
        let step = w / (BINS - 1) as f32;
        let grid = (1..4).fold(Shape::new(), |sh, i| {
            let x = w * i as f32 / 4.0;
            sh.line([x, 0.0], [x, h], 1.0, LineCap::Butt, GRID)
        });
        self.channels.iter().fold(grid, |shape, (levels, color)| {
            let top = levels
                .iter()
                .enumerate()
                .map(|(i, v)| [i as f32 * step, h - v * h]);
            let outline: Vec<[f32; 2]> = std::iter::once([0.0, h])
                .chain(top)
                .chain(std::iter::once([w, h]))
                .collect();
            let path = outline
                .iter()
                .skip(1)
                .fold(rune::Path::new().move_to(outline[0]), |p, pt| {
                    p.line_to(*pt)
                })
                .close();
            shape.fill_path(&path, *color)
        })
    }
}
