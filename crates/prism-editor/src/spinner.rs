use rune::color::oklch;
use rune::{Color, Cycle, El, LineCap, LoopSpec, Shape, canvas_with, el};

const RAY_HUES_OKLCH_DEG: [f32; 6] = [25.0, 65.0, 105.0, 150.0, 245.0, 300.0];
const FAN_HALF_ANGLE_RAD: f32 = 0.5;
static RAY_OPACITY_DIM_FLASH_FADE: [(f32, f32); 4] =
    [(0.0, 0.15), (0.1, 1.0), (0.55, 0.15), (1.0, 0.15)];
const FAN_SWEEP_SECS: f32 = 1.2;
const PRISM_TURN_SECS: f64 = 2.8;

pub(crate) fn prism_spinner(key: &str, size: f32, prism_body_fill: Color) -> El {
    let line = (size * 0.035).max(1.5);
    let mut root = el().key(key.to_string()).size(size, size).a11y_hidden();
    for (k, hue) in RAY_HUES_OKLCH_DEG.iter().copied().enumerate() {
        let angle = -FAN_HALF_ANGLE_RAD
            + 2.0 * FAN_HALF_ANGLE_RAD * k as f32 / (RAY_HUES_OKLCH_DEG.len() - 1) as f32;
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
                period: FAN_SWEEP_SECS,
                phase: -(k as f32) / RAY_HUES_OKLCH_DEG.len() as f32 * 0.5,
                stops: &RAY_OPACITY_DIM_FLASH_FADE,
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
        Shape::new().fill(tri.clone(), prism_body_fill).stroke_with(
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
    .looping(LoopSpec::rotation(PRISM_TURN_SECS));
    root.child(beam).child(prism)
}
