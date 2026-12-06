//! Prism's busy indicator: a prism splitting light. A white beam enters from the left, a
//! triangle tumbles where it lands, and six coloured rays fan out to the right, lighting up
//! one after another. Every part moves on a renderer-owned loop, so a spinning indicator
//! costs no rebuilds. Use it wherever Prism waits on long work.

use rune::color::oklch;
use rune::{Color, Cycle, El, LineCap, LoopSpec, Shape, canvas_with, el};

/// The rays' hues (oklch degrees), red to violet.
const HUES: [f32; 6] = [25.0, 65.0, 105.0, 150.0, 245.0, 300.0];
/// How far the fan opens either side of the beam (radians).
const SPREAD: f32 = 0.5;
/// One ray's opacity through its turn: dim, a quick flash, a slow fade.
static STOPS: [(f32, f32); 4] = [(0.0, 0.15), (0.1, 1.0), (0.55, 0.15), (1.0, 0.15)];
/// Seconds for the flash to run along the fan, and for the prism's turn.
const SWEEP: f32 = 1.2;
const TURN: f64 = 2.8;

/// A spinner `size` points square; `fill` is the prism's body (the surface behind it, so the
/// rays seem to come out of it).
pub(crate) fn prism_spinner(key: &str, size: f32, fill: Color) -> El {
    let line = (size * 0.035).max(1.5);
    let mut root = el().key(key.to_string()).size(size, size).a11y_hidden();
    for (k, hue) in HUES.iter().copied().enumerate() {
        let angle = -SPREAD + 2.0 * SPREAD * k as f32 / (HUES.len() - 1) as f32;
        let color = oklch(0.74, 0.17, hue);
        root = root.child(
            canvas_with(move |[w, h], _| {
                let c = [w / 2.0, h / 2.0];
                let r = w * 0.48;
                let end = [c[0] + r * angle.cos(), c[1] + r * angle.sin()];
                Shape::new().line(c, end, line, LineCap::Round, color)
            })
            .key(format!("{key}-ray-{k}"))
            .absolute(0.0, 0.0)
            .size(size, size)
            .looping(LoopSpec::cycle(Cycle {
                period: SWEEP,
                phase: -(k as f32) / HUES.len() as f32 * 0.5,
                stops: &STOPS,
                still: 0.7,
                fps: Cycle::DISPLAY_RATE,
            })),
        );
    }
    let beam = canvas_with(move |[w, h], _| {
        Shape::new().line(
            [w * 0.02, h / 2.0],
            [w / 2.0, h / 2.0],
            line,
            LineCap::Round,
            Color::WHITE.alpha(0.9),
        )
    })
    .key(format!("{key}-beam"))
    .absolute(0.0, 0.0)
    .size(size, size);
    let prism = canvas_with(move |[w, h], _| {
        let c = [w / 2.0, h / 2.0];
        let r = w * 0.22;
        let corner = |i: usize| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / 3.0;
            [c[0] + r * a.cos(), c[1] + r * a.sin()]
        };
        let tri = vec![corner(0), corner(1), corner(2)];
        Shape::new().fill(tri.clone(), fill).stroke_with(
            tri,
            true,
            line * 1.2,
            LineCap::Round,
            Color::WHITE,
        )
    })
    .key(format!("{key}-prism"))
    .absolute(0.0, 0.0)
    .size(size, size)
    .looping(LoopSpec::rotation(TURN));
    root.child(beam).child(prism)
}
