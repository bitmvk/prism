use super::scopes::{Channel, Clipping, Mode, Scopes, clipping, scopes};
use super::*;
use crate::editor::Histogram;
use crate::kept::{Kept, Versioned};
use crate::{ButtonFeel, IntoButton};
use rune::{LineCap, Pixels};
use std::sync::Arc;

const HEIGHT: f32 = 104.0;
const CURVES_ONLY_H: f32 = 56.0;
const BINS: usize = 256;
const DRAWN_COLS: usize = 2 * BINS;
const DRAWN_ROWS: usize = 2 * HEIGHT as usize;
const CHANNEL_ALPHA: f32 = 0.55;
const TRIANGLE: f32 = 11.0;
const TRIANGLE_INSET: f32 = 3.0;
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

pub(crate) fn view(s: &State, width: f32) -> El {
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

pub(crate) fn curves_only(s: &State, width: f32) -> Option<El> {
    let shown = shown(s, &scopes(s)?.hist, Channel::All);
    Some(
        el().key(crate::desktop::keys::DESK_HISTOGRAM)
            .w(width)
            .h(CURVES_ONLY_H)
            .mb(8.0)
            .role("img")
            .label(Mode::Histogram.help())
            .pixels(shown.curves_drawn()),
    )
}

fn graph(sc: &Scopes, shown: &Versioned<Shown>, mode: Mode, width: f32) -> El {
    match mode {
        Mode::Histogram => el()
            .w(width)
            .h(HEIGHT)
            .a11y_hidden()
            .child(
                el().w(width)
                    .h(HEIGHT)
                    .absolute(0.0, 0.0)
                    .shape_with(|[w, h], _| quarter_grid(w, h)),
            )
            .child(
                el().w(width)
                    .h(HEIGHT)
                    .absolute(0.0, 0.0)
                    .pixels(shown.curves_drawn()),
            ),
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

fn quarter_grid(w: f32, h: f32) -> Shape {
    (1..4).fold(Shape::new(), |sh, i| {
        let x = w * i as f32 / 4.0;
        sh.line([x, 0.0], [x, h], 1.0, LineCap::Butt, GRID)
    })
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
    let hit = Sizes::of(s).clipping_hit;
    let (x, triangle_x) = if shadows {
        (0.0, TRIANGLE_INSET)
    } else {
        (width - hit, hit - TRIANGLE - TRIANGLE_INSET)
    };
    let key = if shadows {
        "desk-clip-shadows"
    } else {
        "desk-clip-highlights"
    };
    el().size(hit, hit)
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
                .absolute(triangle_x, TRIANGLE_INSET)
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
            .h(Sizes::of(s).scope_control_h)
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
                    .px(Sizes::of(s).scope_mode_pad_x)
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
    let mut r = row()
        .w_full()
        .h(Sizes::of(s).scope_control_h)
        .center_y()
        .gap(6.0)
        .child(modes);
    if v.mode == Mode::Histogram {
        r = r.child(el().grow(1.0)).child(channels(s));
    }
    r
}

fn channels(s: &State) -> El {
    let t = tok::theme(true);
    Channel::ALL
        .into_iter()
        .fold(row().h(Sizes::of(s).scope_control_h).gap(1.0), |r, c| {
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
                    .size(Sizes::of(s).scope_channel_w, Sizes::of(s).scope_control_h)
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

pub(crate) struct Shown {
    curves: Curves,
    curves_drawn: std::cell::OnceCell<Pixels>,
    clipping: Clipping,
}

impl Shown {
    fn of(hist: &Histogram, channel: Channel) -> Self {
        Self {
            curves: Curves::of(hist, channel),
            curves_drawn: std::cell::OnceCell::new(),
            clipping: clipping(hist),
        }
    }

    fn curves_drawn(&self) -> &Pixels {
        self.curves_drawn.get_or_init(|| {
            let drawn = Pixels::new();
            drawn.set(DRAWN_COLS as u32, DRAWN_ROWS as u32, self.curves.drawn());
            drawn
        })
    }
}

impl PartialEq for Shown {
    fn eq(&self, other: &Self) -> bool {
        let drawn_from_the_curves = self.curves == other.curves;
        drawn_from_the_curves && self.clipping == other.clipping
    }
}

pub(crate) type ShownByLook = Kept<(OfLook, Channel), Shown>;

pub(crate) fn shown_by_look() -> ShownByLook {
    Kept::new(crate::test_seam::Seen::DeskHistogramShaped)
}

fn shown(s: &State, hist: &Arc<Histogram>, channel: Channel) -> Versioned<Shown> {
    s.desk
        .histogram
        .get((OfLook(hist.clone()), channel), || Shown::of(hist, channel))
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

    fn level_at(levels: &[f32], col: usize) -> f32 {
        let bin = (col as f32 + 0.5) / DRAWN_COLS as f32 * (BINS - 1) as f32;
        let below = (bin as usize).min(BINS - 2);
        let toward_above = bin - below as f32;
        levels[below] + (levels[below + 1] - levels[below]) * toward_above
    }

    fn drawn(&self) -> Vec<u8> {
        let painted: Vec<([f32; 3], f32, Vec<f32>)> = self
            .channels
            .iter()
            .map(|(levels, c)| {
                let tops = (0..DRAWN_COLS)
                    .map(|col| (1.0 - Self::level_at(levels, col)) * DRAWN_ROWS as f32)
                    .collect();
                ([c.r, c.g, c.b].map(rune::color::srgb_encode), c.a, tops)
            })
            .collect();
        let over = |coverage: &dyn Fn(usize) -> f32| {
            let under =
                painted
                    .iter()
                    .enumerate()
                    .fold([0f32; 4], |under, (ch, (rgb, alpha, _))| {
                        premultiplied_over(*rgb, alpha * coverage(ch), under)
                    });
            straight_rgba8(under)
        };
        let fully_covered_by: Vec<[u8; 4]> = (0..1usize << painted.len())
            .map(|channels| over(&|ch| (channels >> ch & 1) as f32))
            .collect();
        let highest = painted
            .iter()
            .flat_map(|(_, _, tops)| tops.iter().copied())
            .fold(DRAWN_ROWS as f32, f32::min) as usize;
        let mut rgba = vec![0u8; DRAWN_COLS * DRAWN_ROWS * 4];
        for (row, line) in rgba
            .chunks_exact_mut(DRAWN_COLS * 4)
            .enumerate()
            .skip(highest)
        {
            let row_top = row as f32;
            for (col, px) in line.chunks_exact_mut(4).enumerate() {
                let mut covering = 0;
                let mut on_an_edge = false;
                for (ch, (_, _, tops)) in painted.iter().enumerate() {
                    let top = tops[col];
                    covering |= usize::from(top <= row_top) << ch;
                    on_an_edge |= top > row_top && top < row_top + 1.0;
                }
                let drawn = match on_an_edge {
                    false => fully_covered_by[covering],
                    true => over(&|ch| (row_top + 1.0 - painted[ch].2[col]).clamp(0.0, 1.0)),
                };
                px.copy_from_slice(&drawn);
            }
        }
        rgba
    }
}

fn premultiplied_over(rgb: [f32; 3], a: f32, under: [f32; 4]) -> [f32; 4] {
    let keep = 1.0 - a;
    [
        rgb[0] * a + under[0] * keep,
        rgb[1] * a + under[1] * keep,
        rgb[2] * a + under[2] * keep,
        a + under[3] * keep,
    ]
}

fn straight_rgba8(premultiplied: [f32; 4]) -> [u8; 4] {
    let a = premultiplied[3];
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let straight = |v: f32| if a > 0.0 { byte(v / a) } else { 0 };
    [
        straight(premultiplied[0]),
        straight(premultiplied[1]),
        straight(premultiplied[2]),
        byte(a),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(level: u32) -> [u32; BINS] {
        let mut bins = [level; BINS];
        bins[BINS / 2] = 2 * level;
        bins
    }

    fn histogram(red: u32, green: u32, blue: u32, luma: u32) -> Histogram {
        Histogram {
            red: flat(red),
            green: flat(green),
            blue: flat(blue),
            luma: flat(luma),
        }
    }

    fn pixel(rgba: &[u8], col: usize, row: usize) -> [u8; 4] {
        let at = (row * DRAWN_COLS + col) * 4;
        rgba[at..at + 4].try_into().expect("four channels")
    }

    fn byte(v: f32) -> u8 {
        (v * 255.0).round() as u8
    }

    #[test]
    fn a_drawn_curve_fills_below_its_level_and_leaves_above_it_clear() {
        let drawn = Curves::of(&histogram(0, 0, 0, 50), Channel::Luma).drawn();
        let away_from_the_peak = DRAWN_COLS / 8;
        let half = DRAWN_ROWS / 2;
        assert_eq!(pixel(&drawn, away_from_the_peak, half - 2)[3], 0);
        let filled = pixel(&drawn, away_from_the_peak, half + 2);
        let luma = [LUMA.r, LUMA.g, LUMA.b].map(|v| byte(rune::color::srgb_encode(v)));
        assert_eq!(filled, [luma[0], luma[1], luma[2], byte(LUMA.a)]);
    }

    #[test]
    fn overlapping_channels_are_drawn_as_one_fill_painted_over_the_other() {
        let drawn = Curves::of(&histogram(50, 50, 0, 0), Channel::All).drawn();
        let inside_both = pixel(&drawn, DRAWN_COLS / 8, DRAWN_ROWS - 1);
        let alpha = 1.0 - (1.0 - RED.a) * (1.0 - GREEN.a);
        assert_eq!(inside_both[3], byte(alpha));
        let red = rune::color::srgb_encode(RED.r) * RED.a * (1.0 - GREEN.a);
        let green_over_red = rune::color::srgb_encode(GREEN.r) * GREEN.a + red;
        assert_eq!(inside_both[0], byte(green_over_red / alpha));
    }
}
