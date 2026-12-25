use super::*;

impl Engine {
    pub fn embedded_preview(src: &dyn SourceIo) -> Result<Option<(Size, Vec<u8>)>> {
        Self::embedded_preview_at_least(src, u32::MAX)
    }

    pub fn embedded_preview_at_least(
        src: &dyn SourceIo,
        min_px: u32,
    ) -> Result<Option<(Size, Vec<u8>)>> {
        Ok(crate::raw::embedded_preview_at_least(
            || Self::source_bytes(src),
            min_px,
        )?)
    }

    pub fn raw_aspect(src: &dyn SourceIo) -> Result<Option<f32>> {
        Ok(crate::raw::raw_aspect(Self::source_bytes(src)?)?)
    }

    fn source_bytes(src: &dyn SourceIo) -> std::result::Result<Arc<Vec<u8>>, IoError> {
        Ok(match src.bytes() {
            Some(b) => b,
            None => {
                let mut v = Vec::new();
                src.read()?.read_to_end(&mut v)?;
                Arc::new(v)
            }
        })
    }

    pub fn open(&self, src: &dyn SourceIo, store: &dyn EditStore) -> Result<(Source, EditRecord)> {
        let img = SourceImage::decode_with_limit(src, self.max_megapixels())?;
        let saved = match store.load(&img.id)? {
            Some(saved) => saved,
            None => {
                let mut r = EditRecord::new(SourceRef {
                    id: img.id.clone(),
                    content_hash: img.content_hash,
                });
                self.init_raw(&img, &mut r)?;
                crate::edit::SavedRecord::current(r)
            }
        };
        let rec = self.admit(saved)?;
        Ok((self.sources.insert(img), rec))
    }

    pub fn add_source(&self, img: SourceImage) -> Result<(Source, EditRecord)> {
        let limit = self.max_megapixels();
        crate::io::check_megapixels(img.size.w, img.size.h, limit)?;
        let mut rec = EditRecord::new(SourceRef {
            id: img.id.clone(),
            content_hash: img.content_hash,
        });
        self.init_raw(&img, &mut rec)?;
        Ok((self.sources.insert(img), rec))
    }

    #[cfg(feature = "test-util")]
    pub fn hold_renders(&self) -> crate::lock::TurnGuard {
        self.turn.take(crate::lock::TurnClass::Interactive)
    }

    #[cfg(feature = "test-util")]
    pub fn interactive_renders_waiting(&self) -> usize {
        self.turn.interactive_waiting()
    }

    #[cfg(feature = "test-util")]
    pub fn source_count(&self) -> usize {
        self.sources.len()
    }

    fn init_raw(&self, img: &SourceImage, rec: &mut EditRecord) -> Result<()> {
        if let SourcePixels::Mosaic(m) = &img.pixels {
            let cfa = &m.cfa;
            let def = self
                .demosaic_tools(cfa)
                .into_iter()
                .next()
                .cloned()
                .ok_or_else(|| EngineError::NoDemosaicFor(CfaSize::of(cfa)))?;
            rec.edit(&self.registry, |rec| {
                let demosaic = rec.instance(&def);
                rec.set_raw(Some(RawBlock {
                    demosaic,
                    tools: vec![],
                }));
            });
        }
        Ok(())
    }

    pub fn source_cfa(&self, rec: &EditRecord) -> Option<Cfa> {
        match &self.source(rec).ok()?.pixels {
            SourcePixels::Mosaic(m) => Some(m.cfa.clone()),
            _ => None,
        }
    }

    pub fn demosaic_tools(&self, cfa: &Cfa) -> Vec<&ToolDef> {
        let mut tools: Vec<&ToolDef> = self
            .registry
            .tools()
            .filter(|d| matches!(&d.kind, ToolKind::Demosaic(dm) if dm.supports(cfa)))
            .collect();
        tools.sort_by_key(|d| match &d.kind {
            ToolKind::Demosaic(dm) if !dm.patterns.is_empty() => 0,
            _ => 1,
        });
        tools
    }

    pub fn set_demosaic(&self, rec: &mut EditRecord, tool: &ToolId) -> Result<()> {
        let def = self
            .registry
            .tool(tool)
            .ok_or_else(|| EngineError::UnknownTool(tool.clone()))?;
        let src = self.source(rec)?;
        if !matches!(src.pixels, SourcePixels::Mosaic(_)) {
            return Err(EngineError::NotRawSource);
        }
        if rec.raw().is_none() {
            return Err(EngineError::Invalid(vec![Issue::Error {
                at: None,
                problem: Problem::RawBlockMismatch,
            }]));
        }
        let mut candidate = rec.clone();
        let at = candidate.edit(&self.registry, |candidate| {
            let inst = candidate.instance(def);
            let at = inst.id();
            candidate
                .raw_mut()
                .expect("checked above: the record has a raw block")
                .demosaic = inst;
            at
        });
        let unfit: Vec<Issue> = self
            .validate_with(&self.resolve(&candidate), Some(&src))
            .into_iter()
            .filter(|i| matches!(i, Issue::Error { at: Some(id), .. } if *id == at))
            .collect();
        if !unfit.is_empty() {
            return Err(EngineError::Invalid(unfit));
        }
        *rec = candidate;
        Ok(())
    }

    pub(crate) fn source(&self, rec: &EditRecord) -> Result<Arc<SourceImage>> {
        Ok(self.opened(rec)?.image().clone())
    }

    pub(crate) fn opened(&self, rec: &EditRecord) -> Result<Arc<crate::source::Opened>> {
        self.sources
            .get(&rec.source().id.0)
            .ok_or_else(|| EngineError::UnknownSource(rec.source().id.clone()))
    }

    pub fn has_a_quick_binned_stage(&self, rec: &EditRecord) -> bool {
        self.source(rec).is_ok_and(|full| {
            matches!(full.pixels, SourcePixels::Mosaic(_))
                && crate::raw::quick_bin_factor(full.size, full.cfa_period()).is_some()
        })
    }

    fn binned_source(&self, opened: &crate::source::Opened) -> Option<Arc<SourceImage>> {
        opened.binned(|full| {
            let bin = crate::raw::quick_bin_factor(full.size, full.cfa_period())?;
            self.source_bins.fetch_add(1, Ordering::Relaxed);
            Some(crate::raw::bin_source_image(full, bin))
        })
    }

    pub(crate) fn resolve_render_source(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
    ) -> Result<(Arc<SourceImage>, ReadView)> {
        let opened = self.opened(rec)?;
        let full = opened.image().clone();
        let read = match req.binned {
            true => self.binned_source(&opened).unwrap_or_else(|| full.clone()),
            false => full.clone(),
        };
        let view = req.reading(full.size, read.size);
        Ok((read, view))
    }

    pub(crate) fn check_valid_src(&self, res: &Resolved, src: Option<&SourceImage>) -> Result<()> {
        let errors: Vec<Issue> = self
            .validate_with(res, src)
            .into_iter()
            .filter(|i| matches!(i, Issue::Error { .. }))
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(EngineError::Invalid(errors))
        }
    }

    pub fn source_size(&self, rec: &EditRecord) -> Result<Size> {
        Ok(self.source(rec)?.size)
    }

    #[cfg(feature = "test-util")]
    pub fn source_original_size(&self, rec: &EditRecord) -> Result<Size> {
        let src = self.source(rec)?;
        Ok(match &src.original {
            Some(Original::BinnedRaw(o)) => o.size,
            _ => src.size,
        })
    }
}
