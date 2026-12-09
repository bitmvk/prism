//! `builtin.raw.vignette` end to end: each correction source flattens a vignetted mosaic.

mod common;

use common::{engine, px, render, srgb_decode};
use prism_core::edit::SourceId;
use prism_core::io::{GainGrid, GainMap, LensInfo, Mosaic, SourceImage, SourcePixels};
use prism_core::tool::{Ctx, FrameProbe, ProbeValue};
use prism_core::{EditRecord, Engine, Primaries, Size, ToolId};
use prism_tools::vignette_correction::falloff_at;
use std::sync::Arc;

/// Lens Corrections' panel status, from its `status` hook, at its defaults.
fn status(ctx: &Ctx, probe: Option<&ProbeValue>) -> Option<String> {
    static DEF: std::sync::OnceLock<prism_core::ToolDef> = std::sync::OnceLock::new();
    let def = DEF.get_or_init(|| {
        (prism_tools::tools().into_iter())
            .find(|d| d.id.0 == "builtin.raw.vignette")
            .unwrap()
    });
    (def.callbacks.status.as_ref().unwrap())(&def.default_params(), ctx, probe)
}

const W: u32 = 120;
const H: u32 = 80;

fn radius(x: f32, y: f32) -> f32 {
    let (w, h) = (W as f32, H as f32);
    let (dx, dy) = (x - w * 0.5, y - h * 0.5);
    (dx * dx + dy * dy).sqrt() / (0.5 * (w * w + h * h).sqrt())
}

/// A flat grey mosaic darkened by the falloff `k`, with `meta` applied to the source.
fn record(
    eng: &Engine,
    name: &str,
    k: [f32; 3],
    meta: impl FnOnce(&mut SourceImage),
) -> EditRecord {
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| 0.3 * falloff_at(k, radius(x as f32 + 0.5, y as f32 + 0.5)))
        .collect();
    let mut img = SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        Size::new(W, H),
        Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: prism_core::io::Cfa::bayer("RGGB"),
            data,
            wb: [1.0, 1.0, 1.0],
            cam_to_xyz: Primaries::REC709.to_xyz(),
        }),
    );
    meta(&mut img);
    eng.add_source(img).unwrap()
}

fn with_tool(eng: &Engine, mut rec: EditRecord) -> EditRecord {
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.raw.vignette"))
        .unwrap()
        .clone();
    let inst = rec.instance(&def);
    rec.raw.as_mut().unwrap().tools.push(inst);
    rec
}

/// Corner brightness over centre brightness (linear).
fn corner_ratio(eng: &Engine, rec: &EditRecord) -> f32 {
    let p = render(eng, rec);
    let lin = |x, y| srgb_decode(px(&p, x, y)[1]);
    lin(2, 2) / lin(W / 2, H / 2)
}

const K: [f32; 3] = [-0.45, 0.0, 0.0];

fn check(eng: &Engine, rec: EditRecord, tolerance: f32) {
    let before = corner_ratio(eng, &rec);
    assert!(before < 0.7, "the test mosaic is vignetted: {before}");
    let after = corner_ratio(eng, &with_tool(eng, rec));
    assert!(
        (after - 1.0).abs() < tolerance,
        "corner / centre after: {after}"
    );
}

#[test]
fn camera_gain_map_flattens_the_falloff() {
    let eng = engine();
    // A 9×7 gain grid of exactly 1 / falloff.
    let (nx, ny) = (9u32, 7u32);
    let gains = (0..ny)
        .flat_map(|j| (0..nx).map(move |i| (i, j)))
        .map(|(i, j)| {
            let (u, v) = (i as f32 / (nx - 1) as f32, j as f32 / (ny - 1) as f32);
            1.0 / falloff_at(K, radius(u * W as f32, v * H as f32))
        })
        .collect();
    let rec = record(&eng, "vig-camera", K, |img| {
        img.shading = Some(Arc::new(GainMap {
            period: [1, 1],
            grids: vec![GainGrid {
                points: [nx, ny],
                origin: [0.0, 0.0],
                spacing: [1.0 / (nx - 1) as f32, 1.0 / (ny - 1) as f32],
                gains,
            }],
        }));
    });
    check(&eng, rec, 0.04);
}

#[test]
fn lens_profile_flattens_the_falloff() {
    let eng = engine();
    let info = LensInfo {
        camera_make: "Sony".into(),
        camera_model: "NEX-7".into(),
        lens_make: "Sony".into(),
        lens_model: "E 16mm F2.8".into(),
        focal_length: Some(16.0),
        f_number: Some(4.5),
        crop_factor: None,
    };
    let k = prism_tools::lensfun::profile(&info, None).unwrap().k;
    let rec = record(&eng, "vig-lens", k, |img| img.lens = Some(Arc::new(info)));
    check(&eng, rec, 0.04);
}

#[test]
fn estimate_flattens_a_plain_vignetted_frame() {
    let eng = engine();
    let rec = record(&eng, "vig-estimate", K, |_| {});
    // The estimate is deliberately conservative: most, not all, of the falloff.
    check(&eng, rec, 0.15);
}

#[test]
fn an_unvignetted_frame_without_metadata_is_left_alone() {
    let eng = engine();
    let rec = record(&eng, "vig-flat", [0.0; 3], |_| {});
    let after = corner_ratio(&eng, &with_tool(&eng, rec));
    assert!((after - 1.0).abs() < 0.01, "{after}");
}

/// Per-Bayer-site gain `1 / falloff` for the off-centre, colour-dependent shading below:
/// the falloff is centred at (35 %, 45 %) of the frame and R and B fall off faster than G.
fn shading_falloff(site: (u32, u32), u: f32, v: f32) -> f32 {
    let strength = match site {
        (0, 0) => 0.6, // R
        (1, 1) => 0.5, // B
        _ => 0.35,     // G
    };
    let (dx, dy) = ((u - 0.35) * 1.5, v - 0.45);
    1.0 - strength * (dx * dx + dy * dy)
}

/// The shading above as a GainMap of 41×31 grids per Bayer site.
fn shading_map() -> GainMap {
    let (nx, ny) = (41u32, 31u32);
    let grids = [(0, 0), (1, 0), (0, 1), (1, 1)]
        .into_iter()
        .map(|site| GainGrid {
            points: [nx, ny],
            origin: [0.0, 0.0],
            spacing: [1.0 / (nx - 1) as f32, 1.0 / (ny - 1) as f32],
            gains: (0..ny)
                .flat_map(|j| (0..nx).map(move |i| (i, j)))
                .map(|(i, j)| {
                    1.0 / shading_falloff(
                        site,
                        i as f32 / (nx - 1) as f32,
                        j as f32 / (ny - 1) as f32,
                    )
                })
                .collect(),
        })
        .collect();
    GainMap {
        period: [2, 2],
        grids,
    }
}

/// A flat grey RGGB mosaic shaded by `shading_falloff`, with the matching GainMap.
fn shaded_record(eng: &Engine, name: &str) -> EditRecord {
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| {
            let (u, v) = ((x as f32 + 0.5) / W as f32, (y as f32 + 0.5) / H as f32);
            0.3 * shading_falloff((x % 2, y % 2), u, v)
        })
        .collect();
    let mut img = SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        Size::new(W, H),
        Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: prism_core::io::Cfa::bayer("RGGB"),
            data,
            wb: [1.0, 1.0, 1.0],
            cam_to_xyz: Primaries::REC709.to_xyz(),
        }),
    );
    img.shading = Some(Arc::new(shading_map()));
    eng.add_source(img).unwrap()
}

/// Linear RGB at `(x, y)`.
fn rgb(p: &prism_core::engine::Pixels, x: u32, y: u32) -> [f32; 3] {
    let c = px(p, x, y);
    [srgb_decode(c[0]), srgb_decode(c[1]), srgb_decode(c[2])]
}

/// Colour shading and an off-centre falloff — which no single radial curve around the
/// centre can describe — are both removed by applying the file's grids.
#[test]
fn camera_gain_maps_remove_colour_shading_and_off_centre_falloff() {
    let eng = engine();
    let rec = shaded_record(&eng, "vig-colour");
    let before = render(&eng, &rec);
    let (l, r) = (rgb(&before, 3, H / 2), rgb(&before, W - 4, H / 2));
    // The radial estimate would not take this map's place: it is a valid camera map.
    assert!(prism_tools::vignette_correction::encode_gain_map(&shading_map()).is_some());
    assert!(
        l[1] > r[1] * 1.15,
        "off-centre: the right edge is darker {l:?} {r:?}"
    );
    assert!(
        r[1] > r[0] * 1.1,
        "colour shading: the right edge is not neutral {r:?}"
    );

    let rec = with_tool(&eng, rec);
    let after = render(&eng, &rec);
    let centre = rgb(&after, W / 2, H / 2);
    for y in (3..H - 3).step_by(7) {
        for x in (3..W - 3).step_by(7) {
            let c = rgb(&after, x, y);
            for ch in 0..3 {
                assert!(
                    (c[ch] / centre[1] - 1.0).abs() < 0.03,
                    "({x},{y}) channel {ch}: {c:?} vs centre {centre:?}"
                );
            }
        }
    }

    // The engine reports the grid probe the shader used.
    let inst = rec.raw.as_ref().unwrap().tools[0].id;
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat[3], 2.0);
    assert_eq!(
        Some(value.data.clone()),
        prism_tools::vignette_correction::encode_gain_map(&shading_map())
    );

    // Tiled renders apply the same grid on every tile.
    eng.set_max_tile(48);
    let tiled = render(&eng, &rec);
    eng.set_max_tile(4096);
    assert!(common::max_diff(&after, &tiled) < 1e-5);
}

#[test]
fn frame_probe_value_reports_an_empty_estimate_as_unavailable() {
    let eng = engine();
    let rec = with_tool(&eng, record(&eng, "vig-none", [0.0; 3], |_| {}));
    let inst = rec.raw.as_ref().unwrap().tools[0].id;
    // Cache only: nothing until a render has computed it, and asking develops nothing.
    assert_eq!(eng.frame_probe_value(&rec, inst).unwrap(), None);
    assert_eq!(eng.debug_stats().probe_inputs, 0);
    render(&eng, &rec);
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat, [0.0; 4]);
    let ctx = eng.tool_ctx(&rec, inst).unwrap();
    assert_eq!(status(&ctx, Some(&value)).as_deref(), Some("Unavailable"));

    let rec = with_tool(&eng, record(&eng, "vig-some", K, |_| {}));
    let inst = rec.raw.as_ref().unwrap().tools[0].id;
    render(&eng, &rec);
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat[3], 1.0);
    let ctx = eng.tool_ctx(&rec, inst).unwrap();
    assert_eq!(status(&ctx, Some(&value)).as_deref(), Some("Estimated"));

    // Instances without a probe have none.
    let demosaic = rec.raw.as_ref().unwrap().demosaic.id;
    assert_eq!(eng.frame_probe_value(&rec, demosaic).unwrap(), None);
}

#[test]
fn probe_data_over_the_limit_fails_the_render() {
    let mut def = prism_tools::tools()
        .into_iter()
        .find(|d| d.id.0 == "builtin.raw.vignette")
        .unwrap();
    def.id = ToolId::new("test.raw.big_probe");
    def.callbacks.frame_probe = Some(FrameProbe {
        needed: Arc::new(|_, _| true),
        compute: Arc::new(|_, _| ProbeValue {
            stat: [0.0; 4],
            data: vec![1.0; ProbeValue::MAX_DATA + 1],
        }),
    });
    let mut reg = common::registry();
    reg.add_tool(def.clone()).unwrap();
    let eng = Engine::new(common::gpu(), reg);
    let mut rec = record(&eng, "vig-big", [0.0; 3], |_| {});
    let inst = rec.instance(&def);
    rec.raw.as_mut().unwrap().tools.push(inst);
    let Err(err) = eng.render_pixels(&rec, prism_core::RenderRequest::full(1.0)) else {
        panic!("the render must fail");
    };
    assert!(err.to_string().contains("limit"), "{err}");
}

/// File shading and lens profiles need no look at the photo: the probe input is only
/// developed for an estimate.
#[test]
fn metadata_corrections_skip_the_probe_develop() {
    let eng = engine();
    let rec = with_tool(&eng, shaded_record(&eng, "vig-no-develop-camera"));
    render(&eng, &rec);
    assert_eq!(eng.debug_stats().probe_inputs, 0, "camera data");

    let info = LensInfo {
        camera_make: "Sony".into(),
        camera_model: "NEX-7".into(),
        lens_make: "Sony".into(),
        lens_model: "E 16mm F2.8".into(),
        focal_length: Some(16.0),
        f_number: Some(4.5),
        crop_factor: None,
    };
    let k = prism_tools::lensfun::profile(&info, None).unwrap().k;
    let rec = with_tool(
        &eng,
        record(&eng, "vig-no-develop-lens", k, |img| {
            img.lens = Some(Arc::new(info))
        }),
    );
    render(&eng, &rec);
    assert_eq!(eng.debug_stats().probe_inputs, 0, "lens profile");

    let rec = with_tool(&eng, record(&eng, "vig-develop-estimate", K, |_| {}));
    render(&eng, &rec);
    assert_eq!(
        eng.debug_stats().probe_inputs,
        1,
        "the estimate develops its input once"
    );
    render(&eng, &rec);
    assert_eq!(eng.debug_stats().probe_inputs, 1, "and reuses it");
}

/// User lens profiles live with the engine: setting them drops the cached probes, so the
/// next render of the same record uses the imported profile, and clearing them goes back.
#[test]
fn user_lens_profiles_replace_the_estimate_after_set() {
    use prism_tools::lensfun::{Db, set_lens_profiles};
    let eng = engine();
    let info = LensInfo {
        camera_make: "Testmaker".into(),
        camera_model: "TC-1".into(),
        lens_make: "Testmaker".into(),
        lens_model: "TM 50mm f/2".into(),
        focal_length: Some(50.0),
        f_number: Some(2.0),
        crop_factor: None,
    };
    let rec = with_tool(
        &eng,
        record(&eng, "vig-user", K, |img| img.lens = Some(Arc::new(info))),
    );
    let inst = rec.raw.as_ref().unwrap().tools[0].id;
    let status = |eng: &Engine| {
        let value = eng.frame_probe_value(&rec, inst).unwrap();
        status(&eng.tool_ctx(&rec, inst).unwrap(), value.as_deref()).unwrap()
    };
    render(&eng, &rec);
    assert_eq!(status(&eng), "Estimated");

    let xml = format!(
        r#"<lensdatabase>
            <camera><maker>Testmaker</maker><model>TC-1</model><mount>Test Mount</mount>
                <cropfactor>1.5</cropfactor></camera>
            <lens><maker>Testmaker</maker><model>TM 50mm f/2</model><mount>Test Mount</mount>
                <cropfactor>1.5</cropfactor><calibration>
                <vignetting model="pa" focal="50" aperture="2" distance="1000"
                    k1="{}" k2="{}" k3="{}"/>
            </calibration></lens>
        </lensdatabase>"#,
        K[0], K[1], K[2]
    );
    set_lens_profiles(&eng, &[Db::from_xml(&xml).unwrap()]);
    assert_eq!(
        eng.frame_probe_value(&rec, inst).unwrap(),
        None,
        "probes were dropped"
    );
    assert_eq!(
        status(&eng),
        "Lens profile: Testmaker TM 50mm f/2 (imported)"
    );
    let after = corner_ratio(&eng, &rec);
    assert!(
        (after - 1.0).abs() < 0.04,
        "the exact profile flattens it: {after}"
    );
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat, [K[0], K[1], K[2], 1.0]);

    set_lens_profiles(&eng, &[]);
    render(&eng, &rec);
    assert_eq!(status(&eng), "Estimated");
}
