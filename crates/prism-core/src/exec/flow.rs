use super::*;

pub(crate) enum Flow {
    Done(FramePixels),
    Stopped(FramePixels),
}

impl<'a> Exec<'a> {
    #[cfg(test)]
    pub fn run(&mut self, out: Region) -> Result<Flow> {
        let reqs = self.requirements(out)?;
        let flow = self.flow_with(reqs);
        self.submit();
        flow
    }

    fn flow_with(&mut self, reqs: Reqs) -> Result<Flow> {
        let entries = self.rec().stack();
        let base_key = self.base_key(&reqs);
        let mut entry_keys = Vec::with_capacity(entries.len());
        let mut k = base_key.clone();
        let mut produced = reqs.base;
        for (i, e) in entries.iter().enumerate() {
            if let StackEntry::Tool(t) = e
                && self.res.changes_geometry(t)?
            {
                produced = reqs.need_out[i];
            }
            k = self.entry_key(&k, e).then(produced);
            entry_keys.push(k.clone());
        }
        let caching = Stop::needs_the_whole_developed_base(self.pass.stop, self.rec())
            && self.pass.switches.caching;
        let caching_the_base =
            caching || self.pass.switches.caching && self.is_the_whole_source_frame(reqs.base);
        let cache_search_end = match self.pass.stop {
            Some(Stop::MaskOf(id)) => index_holding_mask(entries, id).unwrap_or(entries.len()),
            Some(Stop::BeforeStack { .. }) => 0,
            _ => entries.len(),
        };
        let use_proxy = self.proxy_mode();
        let mut start = 0;
        let mut img = None;
        if caching {
            let caches = &self.eng.caches;
            let hold = &self.ctx.hold;
            let hit = (0..cache_search_end).rev().find_map(|i| {
                self.pass.stats.cache_queries += 1;
                caches.get(&entry_keys[i], hold).map(|f| {
                    self.pass.stats.cache_entry_hits += 1;
                    let (t, pt, o) = &*f;
                    (
                        i,
                        FramePixels {
                            img: t.clone(),
                            frame: FrameExtent { pt: *pt },
                            origin: *o,
                        },
                    )
                })
            });
            if let Some((i, f)) = hit {
                img = Some(f);
                start = i + 1;
            }
        }
        if caching_the_base && img.is_none() {
            self.pass.stats.cache_queries += 1;
            img = (self.eng.caches.get(&base_key, &self.ctx.hold)).map(|f| {
                let (t, pt, o) = &*f;
                FramePixels {
                    img: t.clone(),
                    frame: FrameExtent { pt: *pt },
                    origin: *o,
                }
            });
        }
        if img.is_some() {
            self.pass.stats.cache_hits += 1;
        }
        let base_region = reqs.base;
        self.pass.reqs = Some(reqs);
        let img = match img {
            Some(i) => i,
            None => {
                let t = std::time::Instant::now();
                let b = if let Some((img, scale)) = self.pass.switches.base.clone() {
                    self.base_from_whole(&img, scale, base_region)?
                } else if use_proxy {
                    let proxy = self.get_or_build_proxy()?;
                    self.base_from_whole(&proxy, self.pass.proxy_scale, base_region)?
                } else {
                    self.eng.direct_develops.fetch_add(1, Ordering::Relaxed);
                    self.develop(base_region, self.pass.scale)?
                };
                self.pass.stats.base_micros += t.elapsed().as_micros() as u64;
                if caching_the_base && !use_proxy {
                    self.cache_put(base_key.clone(), &b);
                }
                b
            }
        };
        if matches!(self.pass.stop, Some(Stop::BeforeStack { .. })) {
            return Ok(Flow::Stopped(img));
        }
        let keys = caching.then_some(entry_keys);
        let input_key = caching.then_some(base_key);
        self.stack_indexed(
            entries,
            start,
            img,
            keys.as_deref(),
            input_key.as_ref(),
            true,
        )
    }

    fn is_the_whole_source_frame(&self, base_region: Region) -> bool {
        let frame = source_frame(self.pass.src.size).px(self.pass.long_edge, self.pass.scale);
        let whole = Region::new(0, 0, frame.w as i32, frame.h as i32);
        base_region.intersect(whole) == whole
    }

    pub(super) fn stop_if_stale(&self) -> Result<()> {
        if self.pass.switches.cancellable && self.ctx.is_stale() {
            return Err(EngineError::Abandoned);
        }
        Ok(())
    }

    pub fn run_tile(&mut self, tile: Tile) -> Result<FramePixels> {
        let Tile { region: tile, reqs } = tile;
        self.eng.tiles_run.fetch_add(1, Ordering::Relaxed);
        match (self.flow_with(reqs)?, self.pass.stop) {
            (Flow::Done(f), None) => Ok(f),
            (Flow::Stopped(mask), Some(Stop::MaskOf(id))) => self.finish_mask(mask, id, tile, true),
            (Flow::Stopped(mask), Some(Stop::MaskInItsFrame(id))) => {
                self.finish_mask(mask, id, tile, false)
            }
            (Flow::Stopped(f), Some(_)) => Ok(f),
            (Flow::Done(_), Some(stop)) => unreachable!(
                "a render reaches its stop {stop:?}: render checks the stop is in the stack"
            ),
            (Flow::Stopped(_), None) => unreachable!("a render without a stop runs to the end"),
        }
    }

    fn entry_key(&self, k: &Key<FrameKey>, e: &StackEntry) -> Key<FrameKey> {
        k.then((self.res.entry_key(e), self.probe_hash(e)))
    }

    fn key_before(
        &self,
        entries: &[StackEntry],
        i: usize,
        keys: Option<&[Key<FrameKey>]>,
        input_key: Option<&Key<FrameKey>>,
    ) -> Option<Key<FrameKey>> {
        match keys {
            Some(k) if i > 0 => Some(k[i - 1].clone()),
            _ => input_key.map(|k| {
                let before = &entries[..i];
                before.iter().fold(k.clone(), |k, e| self.entry_key(&k, e))
            }),
        }
    }

    fn cache_put(&self, key: Key<FrameKey>, f: &FramePixels) {
        let bytes = img_bytes(&f.img);
        self.eng.caches.put(
            key,
            (f.img.clone(), f.frame.pt, f.origin),
            bytes,
            &self.ctx.hold,
        );
    }

    pub(super) fn stack(
        &mut self,
        entries: &[StackEntry],
        img: FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Flow> {
        self.stack_indexed(entries, 0, img, None, input_key, false)
    }

    fn stack_indexed(
        &mut self,
        entries: &[StackEntry],
        start: usize,
        mut img: FramePixels,
        keys: Option<&[Key<FrameKey>]>,
        input_key: Option<&Key<FrameKey>>,
        top: bool,
    ) -> Result<Flow> {
        let n = entries.len();
        let mut i = start;
        let stop = self.pass.stop;
        let live_at = match (top, self.pass.switches.live) {
            (true, Some(id)) => crate::edit::index_holding(entries, id),
            _ => None,
        };
        while i < n {
            if top {
                self.stop_if_stale()?;
            }
            let first = i;
            let before = img.img.clone();
            let stops_after = |e: &StackEntry| stop == Some(Stop::After(e.id()));
            let stops_before = |e: &StackEntry| stop == Some(Stop::Before(e.id()));
            match &entries[i] {
                StackEntry::Tool(inst) if stop == Some(Stop::Before(inst.id())) => {
                    return Ok(Flow::Stopped(img));
                }
                StackEntry::Tool(inst) if self.res.noop(inst) => i += 1,
                StackEntry::Tool(inst) => {
                    let def = self.res.tool(inst)?;
                    let pixel = is_pixel_run(def, inst);
                    let joins = |t: &Instance| -> Result<bool> {
                        let d = self.res.tool(t)?;
                        Ok(if pixel {
                            is_pixel_run(d, t)
                        } else {
                            d.is_geometry()
                        })
                    };
                    let has_room = |group: &[&Instance]| !pixel || group.len() < MAX_FUSED;
                    if pixel || def.is_geometry() {
                        let mut group = vec![inst];
                        let mut last_idx = i;
                        i += 1;
                        while i < n
                            && has_room(&group)
                            && !stops_after(&entries[i - 1])
                            && !stops_before(&entries[i])
                        {
                            match &entries[i] {
                                StackEntry::Tool(t) if self.res.noop(t) => i += 1,
                                StackEntry::Tool(t) if joins(t)? => {
                                    group.push(t);
                                    last_idx = i;
                                    i += 1;
                                }
                                _ => break,
                            }
                        }
                        if !pixel {
                            let last = group
                                .last()
                                .expect("a geometry group starts with its first tool");
                            let out_frame = self.pass.plan.layout.frames_out[&last.id()];
                            let out_region = match (&self.pass.reqs, top) {
                                (Some(r), true) => r.need_out[last_idx],
                                _ => img.region(),
                            };
                            img = self.run_geometry(&group, &img, out_frame, out_region)?;
                        } else {
                            let out =
                                self.run_pixel(&group, &img, false, false, self.pass.scale)?;
                            img = FramePixels { img: out, ..img };
                        }
                    } else {
                        match &def.kind {
                            ToolKind::Filter(_) => {
                                let key = self.key_before(entries, i, keys, input_key);
                                img = self.run_filter_tool(inst, &img, key.as_ref())?;
                                i += 1;
                            }
                            _ => unreachable!("validation keeps `{}` out of the stack", def.id),
                        }
                    }
                }
                StackEntry::Masked(ms) if !ms.enabled && !reaches_into(stop, &entries[i]) => i += 1,
                StackEntry::Masked(ms) => {
                    let key = self.key_before(entries, i, keys, input_key);
                    match self.run_mask_stack(ms, &img, key.as_ref())? {
                        Flow::Done(f) => img = f,
                        stopped => return Ok(stopped),
                    }
                    i += 1;
                }
            }
            if stop.is_some_and(|s| entries[first..i].iter().any(|e| s.is_after(e.id()))) {
                return Ok(Flow::Stopped(img));
            }
            let changed = !img.img.same_texture(&before);
            if let Some(keys) = keys
                && i > first
                && changed
                && live_at.is_none_or(|at| i - 1 < at)
            {
                self.cache_put(keys[i - 1].clone(), &img);
            }
        }
        Ok(Flow::Done(img))
    }
}
