use super::*;
#[cfg(feature = "test-util")]
use crate::edit::{Combine, Mask, MaskLayer, index_holding_mask};

impl Engine {
    #[cfg(feature = "test-util")]
    pub fn rebake(&self, rec: &mut EditRecord, inst: InstanceId) -> Result<()> {
        let baked = self.bake(rec, inst, Arc::default())?;
        let def = self
            .resolve(rec)
            .def(rec.find(inst).ok_or(EngineError::UnknownInstance(inst))?)?
            .clone();
        rec.edit(&self.registry, |rec| {
            rec.set_baked(&def, inst, Vec::new(), baked)
        })?;
        Ok(())
    }

    pub fn bake(
        &self,
        rec: &EditRecord,
        inst: InstanceId,
        cancel: Arc<AtomicBool>,
    ) -> Result<Recorded<Vec<(String, Blob)>>> {
        let res = self.resolve(rec);
        let target = rec.find(inst).ok_or(EngineError::UnknownInstance(inst))?;
        let def = res.def(target)?;
        let Some(bake) = def.callbacks.bake().cloned() else {
            return Err(EngineError::NoBake(def.id.clone()));
        };
        let stop = Stop::Before(inst).in_record(rec);
        let mut size_read = Recorded::new(
            (),
            crate::tool::ParamReads::Paths(Vec::new()),
            Default::default(),
        );
        let (stopped, ctx) = self.planned(rec, |res| {
            let src = self.source(rec)?;
            let whole_source_at_source_scale = RenderCtx::final_render(self)
                .layout(Caller::Plan, res, &src, ReadScale::SOURCE)?
                .ctx(def, source_frame(src.size), ReadScale::SOURCE);
            let want = match def
                .callbacks
                .bake_size(target.params(), &whole_source_at_source_scale)
            {
                HookOutcome::NotDefined => None,
                HookOutcome::Value(w) => {
                    let want = w.value.max(1);
                    size_read = w.map(drop);
                    Some(want)
                }
                HookOutcome::Failed(failure) => return Err(tool_failed(def, failure)),
            };
            let long = src.size.long_edge() as f32;
            drop(src);
            const MIN_RENDERED_FRACTION_OF_WANTED_LONG_EDGE: f32 = 0.9;
            let mut scale = want.map_or(1.0, |w| (w as f32 / long).min(1.0));
            let cancelled = || cancel.load(std::sync::atomic::Ordering::Relaxed);
            loop {
                let src = self.source(rec)?;
                let render =
                    RenderCtx::new(self, crate::lock::TurnClass::Background, Some(&cancelled));
                let view = ReadView::whole(RenderScale::new(scale).reading_opened());
                let (stopped, ctx) = render.run(
                    res,
                    src,
                    view,
                    Some(stop),
                    Switches::of(Purpose::Final),
                    |ex| {
                        let stopped = ex.read_whole()?;
                        let ctx = ex.pass.plan.layout.ctx(def, stopped.frame, view.scale);
                        Ok((stopped, ctx))
                    },
                )?;
                let got = stopped.size.long_edge() as f32;
                match want {
                    Some(w)
                        if scale < 1.0
                            && got < MIN_RENDERED_FRACTION_OF_WANTED_LONG_EDGE * w as f32 =>
                    {
                        let next = (scale * w as f32 / got).min(1.0);
                        if next <= scale {
                            break Ok((stopped, ctx));
                        }
                        scale = next;
                    }
                    _ => break Ok((stopped, ctx)),
                }
            }
        })?;
        let input = CpuImage {
            size: stopped.size,
            data: stopped.data,
        };
        let baked = pollster::block_on(bake(BakeCtx {
            input,
            working: rec.working(),
            ctx,
            params: target.params().clone(),
            cancel,
        }));
        match baked.value {
            Ok(blobs) => Ok(Recorded::new(blobs, baked.reads, baked.host).also_reading(&size_read)),
            Err(why) => Err(EngineError::Tool {
                tool: def.id.clone(),
                failure: ToolFailure::Bake(why),
            }),
        }
    }

    #[cfg(feature = "test-util")]
    pub fn freeze_mask(&self, rec: &mut EditRecord, stack: InstanceId) -> Result<()> {
        if index_holding_mask(rec.stack(), stack).is_none() {
            return Err(EngineError::UnknownInstance(stack));
        }
        let def = self.registry.bitmap_mask().clone();
        let full = crate::render::Render::final_render(RenderRequest::full(RenderScale::SOURCE));
        let ((size, data), _) =
            self.render(rec, &full, crate::render::CoverageInItsFrame(stack))?;
        rec.edit(&self.registry, |rec| {
            let r = rec.put_blob(Blob {
                width: size.w,
                height: size.h,
                channels: 1,
                data: BlobData::u8_from(&data),
            });
            let mut source = rec.instance(&def);
            source.write_param(&def, param_path!("bitmap"), ParamValue::Blob(Some(r)))?;
            let ms = rec
                .find_mask_stack_mut(stack)
                .expect("checked above: the mask stack is in the record");
            ms.mask = Mask {
                layers: vec![MaskLayer {
                    source,
                    combine: Combine::Add,
                    density: 1.0,
                    invert: false,
                }],
                modifiers: vec![],
                invert: false,
            };
            Ok(())
        })
    }
}
