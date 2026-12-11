use crate::edit::{EditRecord, InstanceId, index_holding_mask};
use crate::engine::{
    Engine, EngineError, Pixels, RenderRequest, RenderStats, Result, display_texture,
};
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
    type Output = Pixels;

    fn stop(&self) -> StopAt {
        StopAt(None)
    }

    fn collect(self, run: Run) -> Result<Pixels> {
        let (size, data) = run.encoded::<[f32; 4], 1>(|p| [p])?;
        Ok(Pixels { size, data })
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
        let Run { eng, ex, out, .. } = run;
        let size = out.size();
        let stride = size.w as usize;
        let mut data = vec![0.0f32; stride * size.h as usize];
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
                dst.iter_mut().zip(row).for_each(|(d, p)| *d = p[0]);
            }
            Ok(())
        })?;
        Ok((size, data))
    }
}

impl sealed::Sealed for Working {}
impl Target for Working {
    type Output = Pixels;

    fn stop(&self) -> StopAt {
        StopAt(Some(match self.0 {
            Stage::Before(id) => Stop::Before(id),
            Stage::After(id) => Stop::After(id),
        }))
    }

    fn collect(self, run: Run) -> Result<Pixels> {
        let Run { eng, ex, out, .. } = run;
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
        Ok(Pixels {
            size: at.size(),
            data,
        })
    }
}

impl Run<'_, '_> {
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
            self.clear_uploads();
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
            let mut ex = self.executor_with(&res, src, view, stop, switches)?;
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
