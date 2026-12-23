use crate::cache::Hold;
use crate::cache::{AnalysisBaseKey, AnalysisDevelop, Key, ProxyContentKey, WorkingInputs};
use crate::color::{BitDepth, OutputTarget, WorkingSpace};
use crate::edit::{EditRecord, InstanceId, index_holding, index_holding_mask};
use crate::engine::{
    EncodeTarget, Engine, ReadView, RenderRequest, RenderStats, Spaces, display_format_of,
    display_texture, display_texture_in,
};
use crate::error::{EngineError, Result};
use crate::exec::proxy_content_key;
use crate::exec::{Exec, Region, Stop, Switches};
use crate::export::Sharpening;
use crate::geom::Size;
use crate::gpu::{Img, Stitcher, TileTarget, rgba_f32};
use crate::host::HostData;
use crate::io::SourceImage;
use crate::lock::{Leaf, TurnClass};
use crate::resolve::{Resolved, RunView};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Purpose {
    Preview { live: Option<InstanceId> },
    Final,
    Export,
}

impl Purpose {
    pub(crate) fn turn_class(self) -> TurnClass {
        match self {
            Purpose::Preview { .. } => TurnClass::Interactive,
            Purpose::Final | Purpose::Export => TurnClass::Background,
        }
    }

    fn analysis_develop(self) -> AnalysisDevelop {
        match self {
            Purpose::Preview { .. } | Purpose::Final => AnalysisDevelop::DirectOrFromACachedProxy,
            Purpose::Export => AnalysisDevelop::AlwaysDirect,
        }
    }
}

pub type Cancel<'a> = &'a (dyn Fn() -> bool + Sync);

fn never_stale() -> bool {
    false
}

pub const NEVER_STALE: Cancel<'static> = &never_stale;

pub(crate) struct RenderCtx<'a> {
    pub(crate) eng: &'a Engine,
    pub(crate) hold: Hold<'a>,
    pub(crate) host_data: HostData,
    pub(crate) cancel: Option<Cancel<'a>>,
    pub(crate) analysis_develop: AnalysisDevelop,
    bases_only_this_render_reads: Leaf<Vec<(Key<AnalysisBaseKey>, Img)>>,
    sources: Leaf<Vec<Arc<SourceInputs>>>,
    pub(crate) class: TurnClass,
    turn: std::cell::OnceCell<crate::lock::TurnGuard>,
}

pub(crate) struct SourceInputs {
    src: Arc<SourceImage>,
    record_key: (u64, u64),
    pub(crate) working: WorkingInputs,
    proxy_content: OnceLock<Key<ProxyContentKey>>,
}

impl SourceInputs {
    pub(crate) fn proxy_content(
        &self,
        res: RunView,
        shared_content_raw_tools_may_read: Option<u64>,
    ) -> Key<ProxyContentKey> {
        self.proxy_content
            .get_or_init(|| proxy_content_key(&self.working, res))
            .then(shared_content_raw_tools_may_read)
    }
}

impl<'a> RenderCtx<'a> {
    pub(crate) fn new(eng: &'a Engine, class: TurnClass, cancel: Option<Cancel<'a>>) -> Self {
        Self {
            eng,
            hold: Hold::new(&eng.caches),
            host_data: eng.host_data(),
            cancel,
            analysis_develop: AnalysisDevelop::DirectOrFromACachedProxy,
            bases_only_this_render_reads: Leaf::default(),
            sources: Leaf::new(Vec::new()),
            class,
            turn: std::cell::OnceCell::new(),
        }
    }

    pub(crate) fn take_the_render_turn(&self) -> Result<()> {
        self.turn.get_or_init(|| self.eng.turn.take(self.class));
        match self.is_stale() {
            true => Err(EngineError::Abandoned),
            false => Ok(()),
        }
    }

    pub(crate) fn let_waiting_interactive_renders_go_first(&self) {
        if let Some(turn) = self.turn.get() {
            turn.let_waiting_interactive_renders_go_first();
        }
    }

    pub(crate) fn inputs_of(&self, src: &Arc<SourceImage>, res: &Resolved) -> Arc<SourceInputs> {
        let record_key = (res.working_key(), res.raw_key());
        let mut sources = self.sources.lock();
        if let Some(known) = sources
            .iter()
            .find(|s| Arc::ptr_eq(&s.src, src) && s.record_key == record_key)
        {
            return known.clone();
        }
        let inputs = Arc::new(SourceInputs {
            src: src.clone(),
            record_key,
            working: WorkingInputs::of(src, res.run_view(), self.host_data.generation()),
            proxy_content: OnceLock::new(),
        });
        sources.push(inputs.clone());
        inputs
    }

    pub(crate) fn base_only_this_render_reads(&self, key: &Key<AnalysisBaseKey>) -> Option<Img> {
        let bases = self.bases_only_this_render_reads.lock();
        let (_, img) = bases.iter().find(|(built_for, _)| built_for == key)?;
        Some(img.clone())
    }

    pub(crate) fn keep_base_from_other_renders(&self, key: Key<AnalysisBaseKey>, img: Img) {
        self.bases_only_this_render_reads.lock().push((key, img));
    }

    pub(crate) fn final_render(eng: &'a Engine) -> Self {
        Self::new(eng, TurnClass::Background, None)
    }

    pub(crate) fn is_stale(&self) -> bool {
        self.cancel.is_some_and(|stale| stale())
    }
}

#[derive(Clone, Copy)]
pub struct Render<'a> {
    pub(crate) view: RenderRequest,
    pub(crate) purpose: Purpose,
    pub(crate) cancel: Option<Cancel<'a>>,
    pub(crate) identity_tools: IdentityTools,
    pub(crate) output_sharpening: Option<Sharpening>,
    pub(crate) turn: TurnClass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdentityTools {
    Skipped,
    #[cfg(feature = "test-util")]
    Run,
}

impl<'a> Render<'a> {
    pub fn preview(view: RenderRequest, stale: Cancel<'a>) -> Self {
        Self::new(view, Purpose::Preview { live: None }).cancel_when(stale)
    }

    pub fn live_preview(view: RenderRequest, dragged: InstanceId, stale: Cancel<'a>) -> Self {
        Self::new(
            view,
            Purpose::Preview {
                live: Some(dragged),
            },
        )
        .cancel_when(stale)
    }

    pub fn final_render(view: RenderRequest) -> Self {
        Self::new(view, Purpose::Final)
    }

    pub fn export(view: RenderRequest) -> Self {
        Self::new(view, Purpose::Export)
    }

    fn new(view: RenderRequest, purpose: Purpose) -> Self {
        Self {
            view,
            purpose,
            cancel: None,
            identity_tools: IdentityTools::Skipped,
            output_sharpening: None,
            turn: purpose.turn_class(),
        }
    }

    pub fn in_background(mut self) -> Self {
        self.turn = TurnClass::Background;
        self
    }

    pub(crate) fn sharpening_the_output(mut self, sharpening: Option<Sharpening>) -> Self {
        self.output_sharpening = sharpening;
        self
    }

    pub fn cancel_when(mut self, stale: Cancel<'a>) -> Self {
        self.cancel = Some(stale);
        self
    }

    #[cfg(feature = "test-util")]
    pub fn running_identity_tools(mut self) -> Self {
        self.identity_tools = IdentityTools::Run;
        self
    }
}

#[cfg(any(test, feature = "test-util"))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    Before(InstanceId),
    After(InstanceId),
}

#[cfg(feature = "test-util")]
#[derive(Clone, Debug, PartialEq)]
pub struct EncodedIn(pub crate::color::ColorSpace);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearIn(pub WorkingSpace);

#[derive(Clone, Debug)]
pub struct Pixels<S> {
    pub size: Size,
    pub data: Vec<[f32; 4]>,
    pub space: S,
}

impl Pixels<LinearIn> {
    pub fn luma(&self, px: [f32; 4]) -> f32 {
        let w = self.space.0.to_xyz().0[1].map(|w| w as f32);
        w[0] * px[0] + w[1] * px[1] + w[2] * px[2]
    }
}

#[derive(Clone, Copy)]
pub struct Display;
#[derive(Clone, Copy)]
#[cfg(feature = "test-util")]
pub struct Encoded;
#[derive(Clone, Copy)]
pub struct Rgb8;
#[derive(Clone, Copy)]
pub struct Rgb16;
#[derive(Clone, Copy)]
pub struct Coverage(pub InstanceId);
#[derive(Clone, Copy)]
pub struct MaskOverlay {
    pub mask: InstanceId,
    pub color: [u8; 3],
    pub opacity: f32,
}
#[derive(Clone, Copy)]
pub struct Working;
#[derive(Clone, Copy)]
pub struct Developed<T>(pub T);
#[derive(Clone, Copy)]
#[cfg(any(test, feature = "test-util"))]
pub struct WorkingAt(pub Stage);

pub struct StopAt(pub(crate) Option<Stop>);

pub struct Run<'r, 'e> {
    eng: &'e Engine,
    ex: &'r mut Exec<'e>,
    rec: &'e EditRecord,
    out: Region,
}

mod sealed {
    pub trait Sealed {}
}

pub trait Target: sealed::Sealed + Copy {
    type Output;
    fn stop(&self) -> StopAt;
    fn collect(self, run: Run) -> Result<Self::Output>;
}

impl sealed::Sealed for Display {}
impl Target for Display {
    type Output = wgpu::Texture;

    fn stop(&self) -> StopAt {
        StopAt(None)
    }

    fn collect(self, run: Run) -> Result<wgpu::Texture> {
        let Run { eng, ex, rec, out } = run;
        if out.size().w == 0 || out.size().h == 0 {
            return Err(EngineError::EmptyRegion);
        }
        let format = display_format_of(rec.output());
        let tex = display_texture_in(eng.gpu(), out.size(), format);
        let view = crate::engine::mip_zero_view(&tex);
        let into = EncodeTarget {
            texture: &tex,
            view: &view,
            region: out,
        };
        let spaces = Spaces {
            working: &rec.working(),
            light: ex.pass.src.light,
            output: rec.output(),
        };
        eng.render_tiles_from(ex, out, |work, frame_px, rect, hold| {
            eng.encode(work, frame_px, rect, &into, spaces, hold);
            Ok(())
        })?;
        eng.fill_display_mips(&tex);
        Ok(tex)
    }
}

#[cfg(feature = "test-util")]
impl sealed::Sealed for Encoded {}
#[cfg(feature = "test-util")]
impl Target for Encoded {
    type Output = Pixels<EncodedIn>;

    fn stop(&self) -> StopAt {
        StopAt(None)
    }

    fn collect(self, run: Run) -> Result<Pixels<EncodedIn>> {
        let space = EncodedIn(run.rec.output().space.clone());
        let depth = run.rec.output().bit_depth;
        let (size, data) = run.encoded(
            depth,
            wgpu::TextureFormat::Rgba32Float,
            bytemuck::pod_read_unaligned,
        )?;
        Ok(Pixels { size, data, space })
    }
}

impl sealed::Sealed for Rgb8 {}
impl Target for Rgb8 {
    type Output = (Size, Vec<u8>);

    fn stop(&self) -> StopAt {
        StopAt(None)
    }

    fn collect(self, run: Run) -> Result<(Size, Vec<u8>)> {
        let (size, codes) = run.encoded(BitDepth::U8, wgpu::TextureFormat::Rgba8Uint, |b| {
            [b[0], b[1], b[2]]
        })?;
        Ok((size, codes.into_flattened()))
    }
}

impl sealed::Sealed for Rgb16 {}
impl Target for Rgb16 {
    type Output = (Size, Vec<u16>);

    fn stop(&self) -> StopAt {
        StopAt(None)
    }

    fn collect(self, run: Run) -> Result<(Size, Vec<u16>)> {
        let (size, codes) = run.encoded(BitDepth::U16, wgpu::TextureFormat::Rgba16Uint, |b| {
            let [r, g, b, _]: [u16; 4] = bytemuck::pod_read_unaligned(b);
            [r, g, b]
        })?;
        Ok((size, codes.into_flattened()))
    }
}

impl sealed::Sealed for Coverage {}
impl Target for Coverage {
    type Output = (Size, Vec<f32>);

    fn stop(&self) -> StopAt {
        StopAt(Some(Stop::MaskOf(self.0)))
    }

    fn collect(self, run: Run) -> Result<(Size, Vec<f32>)> {
        run.tiles_unencoded(|p| p[0])
    }
}

impl sealed::Sealed for MaskOverlay {}
impl Target for MaskOverlay {
    type Output = wgpu::Texture;

    fn stop(&self) -> StopAt {
        StopAt(Some(Stop::MaskOf(self.mask)))
    }

    fn collect(self, run: Run) -> Result<wgpu::Texture> {
        let Run { eng, ex, out, .. } = run;
        if out.size().w == 0 || out.size().h == 0 {
            return Err(EngineError::EmptyRegion);
        }
        let tex = display_texture(eng.gpu(), out.size());
        let view = crate::engine::mip_zero_view(&tex);
        let into = EncodeTarget {
            texture: &tex,
            view: &view,
            region: out,
        };
        eng.render_tiles_from(ex, out, |work, frame_px, rect, _| {
            eng.encode_mask_overlay(work, frame_px, rect, &into, &self);
            Ok(())
        })?;
        eng.fill_display_mips(&tex);
        Ok(tex)
    }
}

#[derive(Clone, Copy)]
pub struct CoverageInItsFrame(pub InstanceId);

impl sealed::Sealed for CoverageInItsFrame {}
impl Target for CoverageInItsFrame {
    type Output = (Size, Vec<f32>);

    fn stop(&self) -> StopAt {
        StopAt(Some(Stop::MaskInItsFrame(self.0)))
    }

    fn collect(self, run: Run) -> Result<(Size, Vec<f32>)> {
        run.tiles_unencoded(|p| p[0])
    }
}

#[derive(Clone, Copy)]
pub struct InputInItsFrame(pub InstanceId);

impl sealed::Sealed for InputInItsFrame {}
impl Target for InputInItsFrame {
    type Output = Pixels<LinearIn>;

    fn stop(&self) -> StopAt {
        StopAt(Some(Stop::Before(self.0)))
    }

    fn collect(self, run: Run) -> Result<Pixels<LinearIn>> {
        Working.collect(run)
    }
}

impl<T: Target> sealed::Sealed for Developed<T> {}
impl<T: Target> Target for Developed<T> {
    type Output = T::Output;

    fn stop(&self) -> StopAt {
        assert!(
            self.0.stop().0.is_none(),
            "a developed render collects what a whole render would, only stopped before the stack"
        );
        StopAt(Some(Stop::BeforeStack {
            raw_tools: Stop::EVERY_RAW_TOOL,
        }))
    }

    fn collect(self, run: Run) -> Result<T::Output> {
        self.0.collect(run)
    }
}

impl sealed::Sealed for Working {}
impl Target for Working {
    type Output = Pixels<LinearIn>;

    fn stop(&self) -> StopAt {
        StopAt(None)
    }

    fn collect(self, run: Run) -> Result<Pixels<LinearIn>> {
        let space = LinearIn(run.rec.working());
        let (size, data) = run.tiles_unencoded(|p| p)?;
        Ok(Pixels { size, data, space })
    }
}

#[cfg(any(test, feature = "test-util"))]
impl sealed::Sealed for WorkingAt {}
#[cfg(any(test, feature = "test-util"))]
impl Target for WorkingAt {
    type Output = Pixels<LinearIn>;

    fn stop(&self) -> StopAt {
        StopAt(Some(match self.0 {
            Stage::Before(id) => Stop::Before(id),
            Stage::After(id) => Stop::After(id),
        }))
    }

    fn collect(self, run: Run) -> Result<Pixels<LinearIn>> {
        Working.collect(run)
    }
}

impl Run<'_, '_> {
    fn tiles_unencoded<T: Copy + Default>(
        self,
        take: impl Fn([f32; 4]) -> T,
    ) -> Result<(Size, Vec<T>)> {
        let Run { eng, ex, out, .. } = self;
        let mut stitch = Stitcher::new(out);
        eng.render_tiles_from(ex, out, |work, frame_px, rect, _| {
            let rgba = rgba_f32(frame_px.img.format())?;
            Ok(
                stitch.place(work, frame_px.img.texture(), frame_px.origin, rect, |b| {
                    take(rgba(b))
                })?,
            )
        })?;
        Ok(stitch.finish())
    }

    fn encoded<P: Copy + Default>(
        self,
        quantized_to: BitDepth,
        tile_format: wgpu::TextureFormat,
        texel: impl Fn(&[u8]) -> P,
    ) -> Result<(Size, Vec<P>)> {
        let Run { eng, ex, rec, out } = self;
        let target = OutputTarget {
            bit_depth: quantized_to,
            ..rec.output().clone()
        };
        let mut stitch = Stitcher::new(out);
        let mut tile = TileTarget::new(tile_format);
        let light = ex.pass.src.light;
        eng.render_tiles_from(ex, out, |work, frame_px, rect, hold| {
            let tex = tile.fitting(eng.gpu(), rect.size());
            let spaces = Spaces {
                working: &rec.working(),
                light,
                output: &target,
            };
            eng.encode_tile(work, spaces, frame_px, rect, &tex, hold);
            Ok(stitch.place(work, &tex, rect.origin(), rect, &texel)?)
        })?;
        Ok(stitch.finish())
    }
}

impl Engine {
    pub fn render<T: Target>(
        &self,
        rec: &EditRecord,
        render: &Render,
        into: T,
    ) -> Result<(T::Output, RenderStats)> {
        let stop = into.stop().0.map(|s| s.in_record(rec));
        if let Some(id) = stop.and_then(Stop::mask)
            && index_holding_mask(rec.stack(), id).is_none()
        {
            return Err(EngineError::UnknownInstance(id));
        }
        if let Some(id) = stop.and_then(Stop::at)
            && index_holding(rec.stack(), id).is_none()
        {
            return Err(EngineError::UnknownInstance(id));
        }
        let rendered = self
            .render_source(rec, render)
            .and_then(|(src, view)| self.render_with(rec, render, src, view, stop, into));
        if render.purpose == Purpose::Export {
            self.caches.forget_uploads();
        }
        rendered
    }

    pub(crate) fn render_from<T: Target>(
        &self,
        rec: &EditRecord,
        render: &Render,
        src: Arc<SourceImage>,
        into: T,
    ) -> Result<(T::Output, RenderStats)> {
        let stop = into.stop().0.map(|s| s.in_record(rec));
        let view = render.view.reading(src.size, src.size);
        self.render_with(rec, render, src, view, stop, into)
    }

    fn render_with<T: Target>(
        &self,
        rec: &EditRecord,
        render: &Render,
        src: Arc<SourceImage>,
        view: ReadView,
        stop: Option<Stop>,
        into: T,
    ) -> Result<(T::Output, RenderStats)> {
        if let (Purpose::Preview { live }, TurnClass::Interactive) = (render.purpose, render.turn) {
            self.caches.follow_the_drag(live);
        }
        let ctx = RenderCtx {
            analysis_develop: render.purpose.analysis_develop(),
            ..RenderCtx::new(self, render.turn, render.cancel)
        };
        let res = self.resolve_with(rec, render.identity_tools);
        let switches = Switches::of(render.purpose).sharpening_the_output(render.output_sharpening);
        let crate::exec::Planned {
            plan,
            result: rendered,
        } = ctx.run_planned(&res, src, view, stop, switches, |ex| {
            let out = Engine::out_region(ex.pass.out_frame(), ex.pass.long_edge, view);
            let output = into.collect(Run {
                eng: self,
                ex,
                rec,
                out,
            })?;
            Ok((output, ex.pass.stats))
        });
        let failed = res.plan_failures();
        if !failed.iter().all(|f| f.failure.explained_by_its_inputs()) {
            self.caches.forget_renders_of_source(&rec.source().id.0);
        }
        if let (Some(plan), Ok(_)) = (&plan, &rendered) {
            self.settle_failures_of_plan(plan, &res);
        }
        match (render.purpose, rendered) {
            (Purpose::Export, Ok(_)) if !failed.is_empty() => {
                Err(EngineError::ToolsFailedInExport(crate::error::FailedTools(
                    failed.into_iter().map(|f| (f.tool, f.failure)).collect(),
                )))
            }
            (_, rendered) => rendered,
        }
    }

    fn render_source(
        &self,
        rec: &EditRecord,
        render: &Render,
    ) -> Result<(Arc<SourceImage>, ReadView)> {
        match render.purpose {
            Purpose::Export => {
                let src = self.export_source(rec)?;
                let view = render.view.reading(src.size, src.size);
                Ok((src, view))
            }
            _ => self.resolve_render_source(rec, render.view),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_sent_to_the_background_takes_the_turn_an_interactive_render_jumps() {
        let view = RenderRequest::full(crate::scale::RenderScale::SOURCE);
        assert_eq!(
            Render::preview(view, NEVER_STALE).turn,
            TurnClass::Interactive
        );
        assert_eq!(
            Render::preview(view, NEVER_STALE).in_background().turn,
            TurnClass::Background
        );
        assert_eq!(Render::final_render(view).turn, TurnClass::Background);
    }
}
