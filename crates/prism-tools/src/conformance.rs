use prism_core::geom::{Rect, Size};
use prism_core::params::{ParamValue, Params};
use prism_core::tool::{CpuImage, Ctx, HookOutcome, ReachPx, ToolDef};

fn tool(id: &str) -> ToolDef {
    crate::builtin_variant(id)
}


#[track_caller]
fn ok<T: std::fmt::Debug>(outcome: HookOutcome<T>) -> T {
    match outcome {
        HookOutcome::Value(v) => v,
        other => panic!("the Luau hook gave no value: {other:?}"),
    }
}

fn bit_identical<T: std::fmt::Debug>(a: &T, b: &T) -> bool {
    format!("{a:?}") == format!("{b:?}")
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn uniform(&mut self, lo: f32, hi: f32) -> f32 {
        let u = (self.next() >> 40) as f32 / (1u64 << 24) as f32;
        lo + (hi - lo) * u
    }

    fn uniform_or_edge(&mut self, lo: f32, hi: f32, edges: &[f32]) -> f32 {
        if !edges.is_empty() && self.chance(4) {
            edges[self.below(edges.len())]
        } else {
            self.uniform(lo, hi)
        }
    }
}

const RENDER_SCALES: [f32; 14] = [0.01, 0.05, 0.1, 0.125, 0.2, 0.25, 1.0 / 3.0, 0.5, 0.6, 0.75, 1.0, 1.5, 2.0, 4.0];

fn ctx(scale: f32) -> Ctx {
    Ctx::new(scale, Size::new(6000, 4000), Rect::from_size(1.0, 2.0 / 3.0))
}

struct FakeModel {
    input: u32,
    matting: Vec<crate::ai_mask::MattingModel>,
}

impl crate::ai_mask::MaskRunner for FakeModel {
    fn input_size(&self, model: &str, quality: crate::ai_mask::Quality) -> Option<u32> {
        (model == "subject").then_some(self.input * (1 + quality as u32))
    }

    fn run(
        &self,
        model: &str,
        quality: crate::ai_mask::Quality,
        image: &CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<crate::ai_mask::ModelMask, String> {
        let long = self.input_size(model, quality).ok_or(format!("`{model}` is not installed"))?;
        let s = long as f32 / image.size.w.max(image.size.h) as f32;
        let size = Size::new((image.size.w as f32 * s).round().max(1.0) as u32, (image.size.h as f32 * s).round().max(1.0) as u32);
        let values = (0..size.h)
            .flat_map(|y| (0..size.w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let ix = (((x as f32 + 0.5) / s) as u32).min(image.size.w - 1);
                let iy = (((y as f32 + 0.5) / s) as u32).min(image.size.h - 1);
                let g = image.data[(iy * image.size.w + ix) as usize][1];
                (g * 2.0 - 0.3).clamp(0.0, 1.0)
            })
            .collect();
        Ok(crate::ai_mask::ModelMask { size, values })
    }

    fn subject_models(&self) -> Vec<String> {
        vec!["subject".into()]
    }

    fn matting_models(&self) -> Vec<crate::ai_mask::MattingModel> {
        self.matting.clone()
    }

    fn run_matting(
        &self,
        _: &str,
        image: &CpuImage,
        _: &prism_core::color::WorkingSpace,
        _: &[f32],
    ) -> Result<crate::ai_mask::MattedTile, String> {
        Ok(crate::ai_mask::MattedTile { alpha: vec![0.7; (image.size.w * image.size.h) as usize], trimap: true })
    }
}

#[test]
fn ai_mask_hooks() {
    use crate::ai_mask::{MaskModels, Refine};
    let def = tool("builtin.mask.subject");
    let cb = &def.callbacks;
    let halo = |p: &Params, c: &Ctx| def.reach(p, c).unwrap();
    let identity = |p: &Params| ok(cb.identity(p));
    let bake_size = |p: &Params, c: &Ctx| ok(cb.bake_size(p, c)).value;
    let bake = cb.bake().unwrap().clone();
    let mut rng = Rng(25);
    for i in 0..20_000 {
        let scale = if i < 2000 { RENDER_SCALES[i % RENDER_SCALES.len()] } else { rng.uniform(0.0, 4.0) };
        let p = def.default_params().with("feather", rng.uniform_or_edge(0.0, 50.0, &[0.0, 50.0, 0.1, 33.3]));
        let c = ctx(scale);
        let want = crate::ai_mask::halo(&p, &c);
        assert_eq!(halo(&p, &c), ReachPx { x: want, y: want }, "{p:?} at {scale}");
    }
    let blob = prism_core::params::BlobRef("mask".into());
    for bitmap in [None, Some(blob)] {
        let p = def.default_params().with("bitmap", ParamValue::Blob(bitmap));
        assert_eq!(identity(&p), crate::ai_mask::unbaked(&p));
    }
    let image = |rng: &mut Rng, w: u32, h: u32| CpuImage {
        size: Size::new(w, h),
        data: (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
                let inside = (x - 0.5).powi(2) + (y - 0.45).powi(2) < 0.08;
                let g = if inside { 0.5 + rng.uniform(0.0, 0.1) } else { rng.uniform(0.0, 0.2) };
                [0.2, g, 0.3, 1.0]
            })
            .collect(),
    };
    for refine in Refine::ALL {
        for matting in [vec![], vec![crate::ai_mask::MattingModel { id: "matte".into(), tile: 64 }]] {
            let models = MaskModels { refine, ..MaskModels::new(std::sync::Arc::new(FakeModel { input: 48, matting: matting.clone() })) };
            for (model, quality) in [("subject", "fast"), ("subject", "balanced"), ("subject", "best"), ("", "balanced"), ("other", "balanced")] {
                let p = def.default_params().with("model", ParamValue::Text(model.into())).with("quality", ParamValue::Enum(quality.into()));
                let mut c = ctx(1.0);
                c.host = c.host.with_ml(Some(std::sync::Arc::new(models.clone())));
                let (a, b) = (bake_size(&p, &c), crate::ai_mask::bake_size(&p, Some(&models)));
                assert!(a == b || (model != "subject" && a == 1024), "{refine:?} {model:?}: {a} vs {b}; for an unknown model Luau asks the plain 1024 fallback");
                let (w, h) = [(160, 120), (90, 200), (300, 280)][rng.below(3)];
                let cx = || prism_core::tool::BakeCtx {
                    input: image(&mut Rng(26), w, h),
                    working: Default::default(),
                    ctx: c.clone(),
                    params: p.clone(),
                    cancel: Default::default(),
                };
                let (a, b) = (pollster::block_on(bake(cx())).value, pollster::block_on(crate::ai_mask::bake(cx(), Some(models.clone()))));
                match (&a, &b) {
                    (Ok(a), Ok(b)) => assert!(bit_identical(a, b), "{refine:?} {model:?} {quality} {}", matting.len()),
                    (Err(_), Err(_)) => assert_ne!(model, "subject", "{a:?} vs {b:?}"),
                    _ => panic!("{refine:?} {model:?}: {a:?} vs {b:?}"),
                }
            }
        }
    }
    let p = def.default_params().with("model", ParamValue::Text("subject".into()));
    assert_eq!(bake_size(&p, &ctx(1.0)), crate::ai_mask::bake_size(&p, None));
}

#[test]
fn the_core_bitmap_mask_equals_its_former_definition_so_saved_masks_load() {
    use prism_core::params::{ParamKind, ParamSpec};
    use prism_core::tool::*;
    let old = ToolDef {
        id: ToolId::new(prism_core::registry::BITMAP_MASK),
        version: 1,
        name: "Bitmap mask".into(),
        icon: Icon::Svg(r#"<svg viewBox="0 0 24 24"><rect x="4" y="4" width="16" height="16" fill="currentColor"/></svg>"#.into()),
        input: InputKind::Rgb,
        output: ToolOutput::Mask,
        placement: Placement::Middle,
        category: None,
        gesture: true,
        advisories: vec![],
        params: vec![ParamSpec { key: "bitmap".into(), label: "Bitmap".into(), kind: ParamKind::Blob, hidden: false, gesture: true }].into(),
        identity: prism_core::tool::Identity::Never,
        option_icons: Default::default(),
        icon_from: None,
        loop_budget: prism_core::wgsl::budget::DEFAULT_LOOP_BUDGET,
        luau: None,
        bake: None,
        pick: None,
        kind: ToolKind::Pixel {
            wgsl: "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {\n\
                   \x20   if (p.bitmap == 0u) { return 0.0; }\n\
                   \x20   return blob_bitmap_sample(ctx.pos, ctx.frame).r;\n}\n"
                .into(),
        },
        callbacks: Callbacks::default(),
    };
    let mut new = prism_core::Registry::new(prism_core::DeviceLimits::MOBILE).bitmap_mask().clone();
    if let ToolKind::Pixel { wgsl, .. } = &mut new.kind {
        *wgsl = wgsl.strip_prefix("// #line 1 \"shader.wgsl\"\n").expect("the package loader prepends a #line mark for shader errors").into();
    }
    assert_eq!(format!("{new:?}"), format!("{old:?}"));
}
