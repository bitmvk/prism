use prism_core::param_path;
use prism_core::color::{Cct, Primaries, WorkingSpace, bradford, rgb_matrix};
use prism_core::geom::{Rect, Size};
use prism_core::tool::{Ctx, Picked};
use prism_core::ToolDef;

fn white_balance() -> ToolDef {
    let def = prism_tools::tools().into_iter().find(|d| d.id.0 == "builtin.white_balance");
    def.unwrap()
}

fn pick_without_as_shot_white(def: &ToolDef, rgb: [f32; 3], raw: bool) -> Picked {
    let ctx = Ctx::new(1.0, Size::new(600, 400), Rect::from_size(1.0, 2.0 / 3.0));
    let xyz = WorkingSpace::default().to_xyz_d65().apply(rgb.map(f64::from)).map(|v| v as f32);
    def.pick(&def.default_params(), &ctx, xyz, raw).defined().unwrap().unwrap()
}

fn light(def: &ToolDef, rgb: [f32; 3]) -> (f32, f32) {
    let picked = pick_without_as_shot_white(def, rgb, true);
    assert!(!picked.writes.is_empty(), "a neutral pick");
    let mut p = def.default_params();
    def.params.apply_writes(&mut p, &picked.writes).unwrap();
    (p.at_as::<f32>(param_path!("temperature")).unwrap(), p.at_as::<f32>(param_path!("tint")).unwrap())
}

#[test]
fn the_light_is_found_again_wherever_it_lies() {
    let def = white_balance();
    let working = WorkingSpace::default();
    let neutral = Cct::NEUTRAL.xy();
    for (kelvin, tint) in [(3200.0, 0.0), (9500.0, 0.0), (5000.0, -18.0), (7000.0, 24.0), (30000.0, 5.0)] {
        let m = (working.to_xyz().inverse().unwrap())
            .mul(&bradford(neutral, Cct { kelvin, tint }.xy()))
            .mul(&working.to_xyz());
        let (t, n) = light(&def, m.apply([0.3; 3]).map(|v| v as f32));
        assert!((f64::from(t) / kelvin - 1.0).abs() < 0.01, "{t} for {kelvin}");
        assert!((f64::from(n) - tint).abs() < 0.5, "{n} for {tint}");
    }
    let (t, _) = light(&def, [0.6, 0.2, 0.01]);
    assert!((t - 2000.0).abs() < 1.0, "past the sliders, the end of the Temp range: {t}");
    assert_eq!(light(&def, [0.5, 0.05, 0.5]).1, -150.0, "a magenta cast is a magenta light: negative tint, as far as Tint goes");
}

#[test]
fn too_dark_too_bright_and_clipped_colours_are_refused() {
    let def = white_balance();
    let says = |rgb, raw| pick_without_as_shot_white(&def, rgb, raw).message;
    assert_eq!(says([0.002, 0.003, 0.001], true).as_deref(), Some("Too dark to pick"));
    assert_eq!(says([0.97, 0.9, 0.9], true).as_deref(), Some("Too bright to pick"));
    let lin = |v: f32| ((v / 255.0 + 0.055) / 1.055).powf(2.4);
    let rgb = rgb_matrix(&Primaries::REC709, &WorkingSpace::default().primaries)
        .apply([255.0, 200.0, 150.0].map(|v| f64::from(lin(v))))
        .map(|v| v as f32);
    assert!(rgb[0] < 0.95);
    assert_eq!(says(rgb, false).as_deref(), Some("Too bright to pick"), "sRGB (255, 200, 150) has clipped red on a non-raw photo");
    assert_eq!(says(rgb, true), None, "clipping in sRGB counts on a non-raw photo only");
    assert_eq!(says([0.3, -0.2, 0.3], true).as_deref(), Some("That color can't be made neutral"));
    assert!(pick_without_as_shot_white(&def, [0.3, -0.2, 0.3], true).writes.is_empty());
}
