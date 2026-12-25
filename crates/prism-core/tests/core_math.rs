use prism_core::color::{
    Cct, Chromaticity, ColorSpace, IccParametric, Primaries, TransferFn, TransferTable, bradford,
    cct_to_xy, rgb_matrix,
};
use prism_core::geom::{Mat3, Pt, homography, solve_inverse};
use prism_core::param_path;
use prism_core::params::{Curve, ParamKind, ParamValue, Params};
use prism_core::util::Lru;
use std::collections::BTreeMap;
use std::sync::Arc;

fn close(a: f64, b: f64, eps: f64) -> bool {
    (a - b).abs() < eps
}

#[test]
fn srgb_to_xyz_matches_the_standard() {
    let m = Primaries::REC709.to_xyz();
    let y = m.0[1];
    assert!(
        close(y[0], 0.2126, 1e-4) && close(y[1], 0.7152, 1e-4) && close(y[2], 0.0722, 1e-4),
        "{y:?}"
    );
    let w = m.apply([1.0; 3]);
    assert!(
        close(w[0], 0.9505, 1e-3) && close(w[1], 1.0, 1e-9) && close(w[2], 1.089, 1e-3),
        "RGB white must map to the D65 white point: {w:?}"
    );
}

#[test]
fn matrices_roundtrip_and_adapt() {
    let a = rgb_matrix(&Primaries::REC709, &Primaries::PROPHOTO);
    let b = rgb_matrix(&Primaries::PROPHOTO, &Primaries::REC709);
    let v = b.mul(&a).apply([0.2, 0.5, 0.9]);
    assert!(close(v[0], 0.2, 1e-9) && close(v[1], 0.5, 1e-9) && close(v[2], 0.9, 1e-9));
    let w = a.apply([1.0; 3]);
    assert!(
        close(w[0], 1.0, 1e-3) && close(w[1], 1.0, 1e-3) && close(w[2], 1.0, 1e-3),
        "Bradford adaptation keeps D65 white neutral in ProPhoto's D50: {w:?}"
    );
    assert_eq!(
        bradford(Primaries::REC709.white(), Primaries::REC709.white())
            .apply([1.0, 2.0, 3.0])
            .map(|v| (v * 1e6).round()),
        [1e6, 2e6, 3e6]
    );
}

#[test]
fn transfer_functions_roundtrip() {
    let para = TransferFn::Parametric(IccParametric {
        function: 3,
        g: 2.2,
        a: 0.95,
        b: 0.05,
        c: 0.08,
        d: 0.04,
        e: 0.0,
        f: 0.0,
    });
    let table = TransferFn::Table(
        TransferTable::new(
            (0..1024)
                .map(|i| (i as f32 / 1023.0).powf(1.8))
                .collect::<Vec<_>>(),
        )
        .unwrap(),
    );
    for tf in [
        TransferFn::Linear,
        TransferFn::Gamma(2.2),
        TransferFn::Srgb,
        TransferFn::Pq,
        TransferFn::Hlg,
        para,
        table,
    ] {
        for v in [0.0, 0.001, 0.05, 0.18, 0.5, 0.9, 1.0] {
            let back = tf.decode(tf.encode(v));
            assert!(close(back, v, 2e-4), "{tf:?}: {v} → {back}");
        }
    }
    assert!(close(TransferFn::Srgb.encode(0.18), 0.4613, 1e-4));
    assert!(close(TransferFn::Pq.encode(203.0 / 10000.0), 0.5806, 1e-3));
    assert!(close(TransferFn::Hlg.encode(0.26496), 0.75, 1e-4));
}

#[test]
fn icc_write_parse_roundtrip() {
    for name in [
        "srgb",
        "display-p3",
        "prophoto",
        "adobe-rgb",
        "rec2020",
        "linear-srgb",
    ] {
        let cs = ColorSpace::builtin(name).unwrap();
        let back = ColorSpace::from_icc(&prism_core::icc::write(&cs)).unwrap();
        for (a, b) in [
            (cs.primaries.r(), back.primaries.r()),
            (cs.primaries.g(), back.primaries.g()),
            (cs.primaries.white(), back.primaries.white()),
        ] {
            assert!(
                close(a.x, b.x, 2e-4) && close(a.y, b.y, 2e-4),
                "{name}: {a:?} vs {b:?}"
            );
        }
        for v in [0.1, 0.5, 0.9] {
            assert!(
                close(cs.transfer.decode(v), back.transfer.decode(v), 1e-3),
                "{name} curve"
            );
        }
    }
    assert!(ColorSpace::from_icc(b"not a profile").is_err());
}

#[test]
fn a_profile_whose_curve_only_shares_its_slopes_with_srgb_keeps_its_own_curve() {
    let curve = |b: f64, d: f64| IccParametric {
        function: 3,
        g: 2.4,
        a: 1.0 / 1.055,
        b,
        c: 1.0 / 12.92,
        d,
        e: 0.0,
        f: 0.0,
    };
    let read_back = |curve| {
        let space = ColorSpace::new("test", Primaries::REC709, TransferFn::Parametric(curve));
        ColorSpace::from_icc(&prism_core::icc::write(&space))
            .unwrap()
            .transfer
    };
    let srgb = curve(0.055 / 1.055, 0.04045);
    assert_eq!(read_back(srgb), TransferFn::Srgb);
    let as_the_first_srgb_profiles_had_it = curve(0.055 / 1.055, 0.03928);
    assert_eq!(
        read_back(as_the_first_srgb_profiles_had_it),
        TransferFn::Srgb
    );
    for other in [curve(0.0, 0.04045), curve(0.055 / 1.055, 0.4)] {
        let back = read_back(other);
        for v in [0.1, 0.3, 0.7] {
            assert!(close(back.decode(v), other.decode(v), 1e-4), "{other:?}");
        }
    }
}

const ICC_TAG_TABLE_STARTS_AT: usize = 132;
const ICC_TAG_TABLE_ENTRY_BYTES: usize = 12;
const ICC_XYZ_TAG_VALUES_START_AT: usize = 8;

fn icc_tag_table_entry(profile: &[u8], signature: &[u8; 4]) -> Option<usize> {
    let count = u32::from_be_bytes(profile[128..132].try_into().unwrap()) as usize;
    (0..count)
        .map(|i| ICC_TAG_TABLE_STARTS_AT + i * ICC_TAG_TABLE_ENTRY_BYTES)
        .find(|&entry| &profile[entry..entry + 4] == signature)
}

fn a_profile_whose_white_point_has_almost_no_luminance() -> Vec<u8> {
    let mut profile = prism_core::icc::write(&ColorSpace::builtin("srgb").unwrap());
    if let Some(entry) = icc_tag_table_entry(&profile, b"chad") {
        profile[entry..entry + 4].copy_from_slice(b"none");
    }
    let entry = icc_tag_table_entry(&profile, b"wtpt").expect("a written profile has wtpt");
    let offset = u32::from_be_bytes(profile[entry + 4..entry + 8].try_into().unwrap()) as usize;
    let values = offset + ICC_XYZ_TAG_VALUES_START_AT;
    let one = 0x0001_0000_i32.to_be_bytes();
    let smallest_step = 1_i32.to_be_bytes();
    profile[values..values + 4].copy_from_slice(&one);
    profile[values + 4..values + 8].copy_from_slice(&smallest_step);
    profile[values + 8..values + 12].copy_from_slice(&one);
    profile
}

#[test]
fn a_profile_whose_white_point_cannot_be_adapted_is_an_error_not_a_panic() {
    let profile = a_profile_whose_white_point_has_almost_no_luminance();
    assert!(ColorSpace::from_icc(&profile).is_err());
}

#[test]
fn planckian_locus() {
    let d = cct_to_xy(6504.0, 0.0);
    assert!(
        close(d.x, 0.3135, 2e-3) && close(d.y, 0.3237, 2e-3),
        "{d:?}"
    );
    let warm = cct_to_xy(3000.0, 0.0);
    assert!(warm.x > d.x, "lower temperature is redder");
    let magenta = cct_to_xy(6504.0, 50.0);
    assert!(magenta.y < d.y, "positive tint is magenta");
}

#[test]
fn cct_from_xy_inverts_xy_to_half_a_percent_worst_at_the_4000k_locus_kink() {
    for kelvin in [
        2000.0, 2900.0, 4000.0, 5003.0, 6500.0, 9000.0, 12000.0, 25000.0, 50000.0,
    ] {
        for tint in [-150.0, -20.0, 0.0, 11.0, 150.0] {
            let c = Cct::from_xy(Cct { kelvin, tint }.xy()).unwrap();
            assert!(
                close(c.kelvin, kelvin, 5e-3 * kelvin) && close(c.tint, tint, 0.02),
                "{kelvin} K / {tint}: {c:?}"
            );
        }
    }
    let d65 = Cct::from_xy(Chromaticity::D65).unwrap();
    assert!(close(d65.kelvin, 6504.0, 30.0), "{d65:?}");
    assert!(
        close(d65.tint, 10.0, 2.0),
        "tint is Lightroom's 3000 x duv, so D65 (duv +0.0032) reads about +10: {d65:?}"
    );
    let t = Cct {
        kelvin: 5000.0,
        tint: 30.0,
    };
    let lr = t.xy();
    let locus = cct_to_xy(5000.0, -100.0);
    assert!(
        close(lr.x, locus.x, 1e-9) && close(lr.y, locus.y, 1e-9),
        "cct_to_xy takes tint in 1e-4 duv toward magenta, so Lightroom tint converts by x -1/0.3"
    );
    assert!(
        lr.y > cct_to_xy(5000.0, 0.0).y,
        "positive tint is a greener white"
    );
    assert_eq!(Cct::NEUTRAL.xy(), cct_to_xy(6500.0, 0.0));
    let hot = [25000.0, 35000.0, 50000.0].map(|k| cct_to_xy(k, 0.0));
    assert!(
        hot[0].x > hot[1].x && hot[1].x > hot[2].x && hot[2].x > 0.239,
        "past 25000 K the locus keeps going smoothly toward its end at x 0.24: {hot:?}"
    );
}

#[test]
fn curves_and_params() {
    assert!((Curve::identity().eval(0.37, false) - 0.37).abs() < 1e-6);
    let s = Curve {
        points: vec![
            Pt::new(0.0, 0.0),
            Pt::new(0.25, 0.15),
            Pt::new(0.75, 0.85),
            Pt::new(1.0, 1.0),
        ],
    };
    let mut last = -1.0;
    for i in 0..=100 {
        let v = s.eval(i as f32 / 100.0, false);
        assert!(v >= last, "monotone");
        last = v;
    }
    let periodic = Curve {
        points: vec![Pt::new(0.1, 0.2), Pt::new(0.6, 0.8)],
    };
    assert!((periodic.eval(1.1, true) - periodic.eval(0.1, true)).abs() < 1e-6);
    let k = ParamKind::List {
        item: Box::new(ParamKind::Float {
            default: 0.0,
            min: 0.0,
            max: 1.0,
            unit: prism_core::params::ParamUnit::Plain,
        }),
        default_len: 3,
        max_len: None,
    };
    assert_eq!(
        k.default_value(),
        ParamValue::List(vec![ParamValue::Float(0.0); 3])
    );
    assert!(!k.accepts(&ParamValue::List(vec![ParamValue::Bool(true)])));
}

#[test]
fn lru_hits_refresh_and_budget_evicts_least_recent() {
    let mut lru = Lru::new(3);
    for (i, k) in ["a", "b", "c"].into_iter().enumerate() {
        lru.put(k, Arc::new(i as u32), 1);
    }
    assert_eq!(lru.bytes(), 3);
    assert_eq!(
        lru.get(&"a").as_deref(),
        Some(&0),
        "a is refreshed to most recent"
    );
    lru.put("d", Arc::new(3), 1);
    assert!(lru.contains(&"a") && lru.contains(&"c") && lru.contains(&"d"));
    assert!(!lru.contains(&"b"), "b was the least recently used");

    lru.put("big", Arc::new(4), 10);
    assert!(
        lru.is_empty(),
        "an entry nobody holds is evicted with everything older once over budget"
    );

    lru.retain(|_| false);
    assert_eq!(lru.bytes(), 0);
}

#[test]
fn lru_never_evicts_a_value_held_outside_it() {
    let mut lru = Lru::new(3);
    let in_use = Arc::new(0u32);
    lru.put("in use", in_use.clone(), 2);
    lru.put("idle", Arc::new(1), 2);
    lru.put("big", Arc::new(2), 10);
    assert!(
        lru.contains(&"in use"),
        "the held entry outlives the budget"
    );
    assert!(!lru.contains(&"idle") && !lru.contains(&"big"));
    assert_eq!(lru.bytes(), 2);
    lru.set_budget(1);
    assert!(
        lru.contains(&"in use"),
        "still held: over budget until released"
    );
    drop(in_use);
    lru.trim();
    assert!(lru.is_empty(), "released, it is evicted by the next trim");
}

#[test]
fn nested_param_path_lookup_reads_structs_and_lists() {
    let band = |enabled: bool, sat: f32| {
        ParamValue::Struct(BTreeMap::from([
            ("enabled".to_string(), ParamValue::Bool(enabled)),
            ("sat".to_string(), ParamValue::Float(sat)),
        ]))
    };
    let params = Params::default()
        .with(
            "bands",
            ParamValue::List(vec![band(true, 0.2), band(false, 0.8)]),
        )
        .with("enabled", ParamValue::Bool(true));
    assert_eq!(
        params.at_as::<bool>(param_path!("bands.0.enabled")),
        Some(true)
    );
    assert_eq!(
        params.at_as::<bool>(param_path!("bands.1.enabled")),
        Some(false)
    );
    assert_eq!(params.at_as::<f32>(param_path!("bands.1.sat")), Some(0.8));
    assert_eq!(params.at_as::<bool>(param_path!("enabled")), Some(true));
    assert!(params.at(param_path!("bands.9.enabled")).is_none());
    assert!(params.at(param_path!("enabled.0")).is_none());
    assert!(params.at(param_path!("bands.missing")).is_none());
}

#[test]
fn geometry_helpers() {
    let from = [
        Pt::new(0.0, 0.0),
        Pt::new(1.0, 0.0),
        Pt::new(1.0, 1.0),
        Pt::new(0.0, 1.0),
    ];
    let to = [
        Pt::new(0.1, 0.0),
        Pt::new(0.9, 0.1),
        Pt::new(1.0, 1.0),
        Pt::new(0.0, 0.8),
    ];
    let h = homography(from, to).unwrap();
    for i in 0..4 {
        let p = h.apply_pt(from[i]);
        assert!((p.x - to[i].x).abs() < 1e-5 && (p.y - to[i].y).abs() < 1e-5);
    }
    let inv = h.inverse().unwrap();
    let p = solve_inverse::<std::convert::Infallible>(&|q| Ok(inv.apply_pt(q)), Pt::new(0.4, 0.6))
        .unwrap();
    let fwd = h.apply_pt(Pt::new(0.4, 0.6));
    assert!((p.x - fwd.x).abs() < 1e-4 && (p.y - fwd.y).abs() < 1e-4);
    assert_eq!(Mat3::IDENTITY.inverse(), Some(Mat3::IDENTITY));
}

#[test]
fn wgsl_mangling_prefixes_tool_names_only() {
    let block = "struct Params { amount: f32 }\nfn helper(x: f32) -> f32 { return x * 2.0; }\n\
                 fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return vec4f(px.rgb * helper(p.amount), core_luminance(px.rgb)); }";
    let m = prism_core::wgsl::mangle(block, "t3_").unwrap();
    assert!(
        m.contains("struct t3_Params")
            && m.contains("fn t3_helper")
            && m.contains("t3_helper(p.amount)"),
        "{m}"
    );
    assert!(
        m.contains("core_luminance(px.rgb)") && m.contains("p.amount") && !m.contains("t3_core_"),
        "{m}"
    );
}

#[test]
fn memory_source_reader_does_not_copy() {
    use prism_core::edit::SourceId;
    use prism_core::io::{MemorySource, SourceIo};
    use std::io::{Read, Seek, SeekFrom};
    use std::sync::Arc;
    let src = MemorySource {
        id: SourceId("mem".into()),
        bytes: Arc::new((0..=255).collect()),
    };
    let mut reader = src.read().unwrap();
    assert_eq!(
        Arc::strong_count(&src.bytes),
        2,
        "the reader holds the buffer"
    );
    let mut out = Vec::new();
    reader.read_to_end(&mut out).unwrap();
    assert_eq!(out, *src.bytes);
    reader.seek(SeekFrom::Start(250)).unwrap();
    out.clear();
    reader.read_to_end(&mut out).unwrap();
    assert_eq!(out, [250, 251, 252, 253, 254, 255]);
    drop(reader);
    assert_eq!(Arc::strong_count(&src.bytes), 1);
}

#[test]
fn the_identity_manifest_field() {
    use prism_core::tool::ToolDef;
    use prism_core::{DeviceLimits, RegisterError, Registry};

    let pixel = prism_core::package::in_this_package_format(
        r#"
id = "user.identity"
version = 1
name = "Identity"
icon = "icon.svg"
input = "rgb"
output = "image"
placement = "middle"
identity = "at_defaults"

[kind]
type = "pixel"
wgsl = "shader.wgsl"

[[params]]
key = "amount"
label = "Amount"
kind = { float = { default = 0.1, min = 0.0, max = 1.0, unit = "plain" } }
"#,
    );
    let shader = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }";
    let build = |toml: &str| {
        let files: &[(&str, &[u8])] = &[
            ("tool.toml", toml.as_bytes()),
            ("icon.svg", b"<svg/>"),
            ("shader.wgsl", shader.as_bytes()),
            (
                "main.wgsl",
                b"@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) id: vec3u) { \
                  textureStore(core_out, vec2i(id.xy), textureLoad(core_input, vec2i(id.xy), 0)); }",
            ),
        ];
        ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec()))
            .unwrap()
    };

    let def = build(&pixel);
    assert_eq!(def.identity, prism_core::tool::Identity::AtDefaults);
    let defaults = def.default_params();
    assert_eq!(defaults.at_as::<f32>(param_path!("amount")), Some(0.1));
    let json = serde_json::to_string(&defaults).unwrap();
    assert_eq!(
        serde_json::from_str::<Params>(&json).unwrap(),
        defaults,
        "a reset writes default_params(), so a saved record must give back the same floats"
    );

    assert_eq!(
        build(&pixel.replace("identity = \"at_defaults\"\n", "")).identity,
        prism_core::tool::Identity::Never,
        "identity omitted from a manifest means never"
    );
    match Registry::new(DeviceLimits::MOBILE)
        .add_tool(build(&pixel.replace("\"at_defaults\"", "\"hook\"")))
    {
        Err(RegisterError::Invalid { msg, .. }) => assert!(msg.contains("identity"), "{msg}"),
        other => panic!(
            "`identity = \"hook\"` without the hook is refused, got {:?}",
            other.err()
        ),
    }

    let demosaic = pixel
        .replace("id = \"user.identity\"", "id = \"user.demosaic\"")
        .replace(
            "type = \"pixel\"\nwgsl = \"shader.wgsl\"",
            "type = \"demosaic\"\noutput = \"out\"\n\n[[kind.passes]]\nname = \"out\"\nwgsl = \"main.wgsl\"\nreads = [\"input\"]\nwrites = { name = \"out\", format = \"rgba32f\" }",
        );
    match Registry::new(DeviceLimits::MOBILE).add_tool(build(&demosaic)) {
        Err(RegisterError::Invalid { msg, .. }) => {
            assert!(
                msg.contains("`identity` is never"),
                "a demosaic is never skipped, since a raw always needs one: {msg}"
            )
        }
        other => panic!("expected an invalid-tool error, got {:?}", other.err()),
    }
}

#[test]
fn a_shader_naming_a_blob_texture_directly_is_refused_with_the_accessors_to_use() {
    use prism_core::tool::ToolDef;
    use prism_core::{DeviceLimits, RegisterError, Registry};

    let toml = prism_core::package::in_this_package_format(
        r#"
id = "user.blob_reader"
version = 1
name = "Blob reader"
icon = "icon.svg"

[kind]
type = "pixel"
wgsl = "shader.wgsl"

[[params]]
key = "mask"
label = "Mask"
kind = "blob"
"#,
    );
    let shader = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { \
                  return px * textureLoad(blob_mask, vec2i(0, 0), 0).r; }";
    let files: &[(&str, &[u8])] = &[
        ("tool.toml", toml.as_bytes()),
        ("icon.svg", b"<svg/>"),
        ("shader.wgsl", shader.as_bytes()),
    ];
    let def =
        ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec()))
            .unwrap();
    match Registry::new(DeviceLimits::MOBILE).add_tool(def) {
        Err(e @ RegisterError::Invalid { .. }) => {
            let msg = e.to_string();
            for named in [
                "user.blob_reader",
                "`blob_mask`",
                "`blob_mask_load`",
                "`blob_mask_sample`",
                "`blob_mask_size`",
            ] {
                assert!(msg.contains(named), "the error names {named}: {msg}");
            }
        }
        other => panic!("expected an invalid-tool error, got {:?}", other.err()),
    }
}

#[test]
fn category_and_gesture_manifest_fields() {
    use prism_core::tool::{Category, ToolDef};

    let manifest = prism_core::package::in_this_package_format(
        r#"
id = "user.cat"
version = 1
name = "Cat"
icon = "icon.svg"
input = "rgb"
output = "image"
placement = "middle"
category = "effects"

[kind]
type = "pixel"
wgsl = "shader.wgsl"

[[params]]
key = "a"
label = "A"
kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }

[[params]]
key = "b"
label = "B"
gesture = false
kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }
"#,
    );
    let shader = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }";
    let build = |toml: &str| {
        let files: &[(&str, &[u8])] = &[
            ("tool.toml", toml.as_bytes()),
            ("icon.svg", b"<svg/>"),
            ("shader.wgsl", shader.as_bytes()),
        ];
        ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec()))
    };

    let def = build(&manifest).unwrap();
    assert_eq!(def.category, Some(Category::Effects));
    assert!(
        def.gesture,
        "tools take part in the photo gesture by default"
    );
    assert!(def.params[0].gesture, "sliders take part by default");
    assert!(!def.params[1].gesture);

    let none = build(&manifest.replace("category = \"effects\"\n", "")).unwrap();
    assert_eq!(
        none.category, None,
        "no category means listed only under All"
    );

    let off = build(&manifest.replace("category = \"effects\"\n", "gesture = false\n")).unwrap();
    assert!(!off.gesture, "gesture = false opts the whole tool out");

    let err = build(&manifest.replace("\"effects\"", "\"sparkles\"")).unwrap_err();
    assert!(
        err.to_string().contains("sparkles"),
        "only the fixed category set is accepted: {err}"
    );
}

#[test]
fn mat3_is_row_major_and_to_wgsl_is_column_major_with_vec4_padded_columns() {
    let m = Mat3::from_cols([1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]);
    assert_eq!(m.0[0], [1.0, 4.0, 7.0], "Mat3.0[row][col]");
    assert_eq!(
        m.to_wgsl(),
        [1.0, 2.0, 3.0, 0.0, 4.0, 5.0, 6.0, 0.0, 7.0, 8.0, 9.0, 0.0]
    );
}
