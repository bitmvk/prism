use crate::edit::{EditRecord, InstanceId, index_holding_mask};
use crate::color::{ColorSpace, WorkingSpace};
use crate::cache::Hold;
use crate::engine::{Engine, EngineError, RenderRequest, RenderStats, Result, display_texture};
use crate::exec::{Exec, Flow, Region, Stop, Switches};
use crate::geom::Size;
use crate::io::SourceImage;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Purpose {
    Preview { live: Option<InstanceId> },
    Analysis,
    Final,
    Export,
}

pub type Cancel<'a> = &'a (dyn Fn() -> bool + Sync);

#[derive(Clone, Copy)]
pub struct Render<'a> {
    pub view: RenderRequest,
    pub purpose: Purpose,
    pub cancel: Option<Cancel<'a>>,
}

impl<'a> Render<'a> {
    pub fn preview(view: RenderRequest) -> Self {
        Self::new(view, Purpose::Preview { live: None })
    }

    pub fn analysis(view: RenderRequest) -> Self {
        Self::new(view, Purpose::Analysis)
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
        }
    }

    pub fn live(mut self, inst: Option<InstanceId>) -> Self {
        self.purpose = Purpose::Preview { live: inst };
        self
    }

    pub fn cancel_when(mut self, stale: Cancel<'a>) -> Self {
        self.cancel = Some(stale);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    Before(InstanceId),
    After(InstanceId),
    Final,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EncodedIn(pub ColorSpace);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearIn(pub WorkingSpace);

pub trait PixelSpace {
    fn luma_weights(&self) -> [f32; 3];
}

impl PixelSpace for EncodedIn {
    fn luma_weights(&self) -> [f32; 3] {
        self.0.to_xyz().0[1].map(|w| w as f32)
    }
}

impl PixelSpace for LinearIn {
    fn luma_weights(&self) -> [f32; 3] {
        self.0.to_xyz().0[1].map(|w| w as f32)
    }
}

#[derive(Clone, Debug)]
pub struct Pixels<S> {
    pub size: Size,
    pub data: Vec<[f32; 4]>,
    pub space: S,
}

impl<S: PixelSpace> Pixels<S> {
    pub fn luma(&self, px: [f32; 4]) -> f32 {
        let w = self.space.luma_weights();
        w[0] * px[0] + w[1] * px[1] + w[2] * px[2]
    }
}

pub struct Display;
pub struct Encoded;
pub struct Rgb8;
pub struct Rgb16;
pub struct Coverage(pub InstanceId);
pub struct Working(pub Stage);

pub struct StopAt(Option<Stop>);

pub struct Run<'r, 'e> {
    eng: &'e Engine,
    ex: &'r mut Exec<'e>,
    rec: &'e EditRecord,
    out: Region,
}

mod sealed {
    pub trait Sealed {}
}

pub trait Target: sealed::Sealed {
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
            return Err(EngineError::Other("render: empty output".into()));
        }
        let tex = display_texture(&eng.gpu().device, out.size());
        let view = tex.create_view(&Default::default());
        eng.render_tiles_from(ex, out, |frm, rect, out, core| {
            let scissor = Region::new(rect.x - out.x, rect.y - out.y, rect.w, rect.h);
            let texel = [out.x - frm.origin[0], out.y - frm.origin[1]];
            eng.encode(
                &frm.img,
                &rec.working,
                &rec.output,
                texel,
                out.origin(),
                core,
                &view,
                tex.format(),
                Some(scissor),
            );
            Ok(())
        })?;
        Ok(tex)
    }
}

impl sealed::Sealed for Encoded {}
impl Target for Encoded {
    type Output = Pixels<EncodedIn>;

    fn stop(&self) -> StopAt {
        StopAt(None)
    }

    fn collect(self, run: Run) -> Result<Pixels<EncodedIn>> {
        let space = EncodedIn(run.rec.output.space.clone());
        let (size, data) = run.encoded::<[f32; 4], 1>(|p| [p])?;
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
        run.encoded(|p| [to_u8(p[0]), to_u8(p[1]), to_u8(p[2])])
    }
}

impl sealed::Sealed for Rgb16 {}
impl Target for Rgb16 {
    type Output = (Size, Vec<u16>);

    fn stop(&self) -> StopAt {
        StopAt(None)
    }

    fn collect(self, run: Run) -> Result<(Size, Vec<u16>)> {
        run.encoded(|p| [to_u16(p[0]), to_u16(p[1]), to_u16(p[2])])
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

impl sealed::Sealed for Working {}
impl Target for Working {
    type Output = Pixels<LinearIn>;

    fn stop(&self) -> StopAt {
        StopAt(match self.0 {
            Stage::Before(id) => Some(Stop::Before(id)),
            Stage::After(id) => Some(Stop::After(id)),
            Stage::Final => None,
        })
    }

    fn collect(self, run: Run) -> Result<Pixels<LinearIn>> {
        let space = LinearIn(run.rec.working);
        let (size, data) = match self.0 {
            Stage::Final => run.tiles_unencoded(|p| p)?,
            Stage::Before(_) | Stage::After(_) => run.whole_frame_unencoded()?,
        };
        Ok(Pixels { size, data, space })
    }
}

impl Run<'_, '_> {
    fn tiles_unencoded<T: Copy + Default>(self, take: impl Fn([f32; 4]) -> T) -> Result<(Size, Vec<T>)> {
        let Run { eng, ex, out, .. } = self;
        let size = out.size();
        let stride = size.w as usize;
        let mut data = vec![T::default(); stride * size.h as usize];
        eng.render_tiles_from(ex, out, |frm, rect, out, _| {
            let px = frm.img.read(eng.gpu())?;
            let (w, tw) = (rect.w as usize, frm.img.size.w as usize);
            let (ox, oy) = ((rect.x - out.x) as usize, (rect.y - out.y) as usize);
            let (sx, sy) = (
                (rect.x - frm.origin[0]) as usize,
                (rect.y - frm.origin[1]) as usize,
            );
            for y in 0..rect.h as usize {
                let row = &px[(sy + y) * tw + sx..][..w];
                let dst = &mut data[(oy + y) * stride + ox..][..w];
                dst.iter_mut().zip(row).for_each(|(d, p)| *d = take(*p));
            }
            Ok(())
        })?;
        Ok((size, data))
    }

    fn whole_frame_unencoded(self) -> Result<(Size, Vec<[f32; 4]>)> {
        let Run { eng, ex, out, .. } = self;
        const WHOLE_FRAME: Region = Region::new(0, 0, 0, 0);
        let frm = match ex.run(WHOLE_FRAME, true)? {
            Flow::Done(f) | Flow::Stopped(f) => f,
        };
        eng.gpu().wait()?;
        let full = frm.img.read(eng.gpu())?;
        let at = out.intersect(frm.region());
        let w = frm.img.size.w as usize;
        let (sx, sy) = ((at.x - frm.origin[0]) as usize, (at.y - frm.origin[1]) as usize);
        let data = (0..at.h as usize)
            .flat_map(|y| full[(sy + y) * w + sx..][..at.w as usize].iter().copied())
            .collect();
        Ok((at.size(), data))
    }

    fn encoded<T: Copy + Default, const N: usize>(
        self,
        convert: impl Fn([f32; 4]) -> [T; N],
    ) -> Result<(Size, Vec<T>)> {
        let Run { eng, ex, rec, out } = self;
        let size = out.size();
        let stride = size.w as usize;
        let mut data = vec![T::default(); stride * size.h as usize * N];
        eng.render_tiles_from(ex, out, |frm, rect, _, core| {
            let px = eng.encode_to_cpu(rec, frm, rect, core)?;
            let (w, ox, oy) = (
                rect.w as usize,
                (rect.x - out.x) as usize,
                (rect.y - out.y) as usize,
            );
            for y in 0..rect.h as usize {
                let dst = ((oy + y) * stride + ox) * N;
                for (i, p) in px[y * w..(y + 1) * w].iter().enumerate() {
                    let at = dst + i * N;
                    data[at..at + N].copy_from_slice(&convert(*p));
                }
            }
            Ok(())
        })?;
        Ok((size, data))
    }
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn to_u16(v: f32) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u16
}

impl Engine {
    pub fn render<T: Target>(
        &self,
        rec: &EditRecord,
        render: &Render,
        into: T,
    ) -> Result<(T::Output, RenderStats)> {
        let StopAt(stop) = into.stop();
        if let Some(Stop::MaskOf(id)) = stop
            && index_holding_mask(&rec.stack, id).is_none()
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
        let StopAt(stop) = into.stop();
        self.render_with(rec, render, src, render.view, stop, into)
    }

    fn render_with<T: Target>(
        &self,
        rec: &EditRecord,
        render: &Render,
        src: Arc<SourceImage>,
        view: RenderRequest,
        stop: Option<Stop>,
        into: T,
    ) -> Result<(T::Output, RenderStats)> {
        let res = self.resolve(rec);
        self.gpu().with_error_scopes(|| {
            let switches = Switches::of(render.purpose, render.cancel);
            let hold = Arc::new(Hold::new(&self.caches));
            let mut ex = self.executor_with(&res, src, view, stop, switches, hold)?;
            let out = self.out_region(&ex.plan.layout, ex.long_edge, view);
            let output = into.collect(Run {
                eng: self,
                ex: &mut ex,
                rec,
                out,
            })?;
            Ok((output, ex.stats))
        })
    }

    fn render_source(
        &self,
        rec: &EditRecord,
        render: &Render,
    ) -> Result<(Arc<SourceImage>, RenderRequest)> {
        match render.purpose {
            Purpose::Export => Ok((self.export_source(rec)?, render.view)),
            _ => self.resolve_render_source(rec, render.view),
        }
    }
}
