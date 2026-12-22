use super::*;

pub(crate) enum Flow {
    Done(FramePixels),
    Stopped(FramePixels),
}

struct StackKeys {
    input: Key<FrameKey>,
    after_each_entry: Vec<Key<FrameKey>>,
}

impl StackKeys {
    fn before(&self, entry: usize) -> &Key<FrameKey> {
        match entry {
            0 => &self.input,
            _ => &self.after_each_entry[entry - 1],
        }
    }

    fn after(&self, entry: usize) -> &Key<FrameKey> {
        &self.after_each_entry[entry]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum KeptResults {
    EveryOneBeforeTheLiveTool,
    TheOneBeforeTheLiveTool,
    TheLastOne,
    TheAnalysisBeforeTheDraggedTool(DraggedAnalysis),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DraggedAnalysis {
    dragged: InstanceId,
    at: usize,
    tile: AnalysedTile,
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
        let mut after_each_entry = Vec::with_capacity(entries.len());
        let mut k = base_key.clone();
        for (e, left) in entries.iter().zip(&reqs.left_by) {
            k = self.entry_key(&k, e).then(left);
            after_each_entry.push(k.clone());
        }
        let keys = StackKeys {
            input: base_key,
            after_each_entry,
        };
        let caching = Stop::needs_the_whole_developed_base(self.pass.stop, self.rec())
            && self.pass.switches.caching;
        let caching_the_base =
            caching || self.pass.switches.caching && self.is_the_whole_source_frame(reqs.base);
        let use_proxy = self.proxy_mode();
        let mut start = 0;
        let mut img = None;
        let dragged_analysis = self.dragged_analysis(entries, &reqs);
        if let Some(analysis) = dragged_analysis
            && let Some(prefix) = (self.eng.caches).analysis_before_the_dragged_tool(|kept| {
                kept.entries_run <= analysis.at && *keys.before(kept.entries_run) == kept.key
            })
        {
            img = Some(prefix.result);
            start = prefix.entries_run;
        }
        if caching {
            if let Some((i, f)) = self.last_kept_result(entries, &keys) {
                img = Some(f);
                start = i + 1;
            }
        }
        if caching_the_base && img.is_none() {
            self.pass.stats.cache_queries += 1;
            img = self.kept_frame(&keys.input);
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
                    self.cache_put(keys.input.clone(), &b);
                }
                b
            }
        };
        if matches!(self.pass.stop, Some(Stop::BeforeStack { .. })) {
            return Ok(Flow::Stopped(img));
        }
        self.stack_from(
            entries,
            start,
            img,
            (caching || dragged_analysis.is_some()).then_some(&keys),
            match dragged_analysis {
                Some(analysis) => KeptResults::TheAnalysisBeforeTheDraggedTool(analysis),
                None => KeptResults::EveryOneBeforeTheLiveTool,
            },
            true,
        )
    }

    fn dragged_analysis(&self, entries: &[StackEntry], reqs: &Reqs) -> Option<DraggedAnalysis> {
        let KeptAnalysis { dragged, read_by } = self.pass.switches.keeps_the_analysis?;
        let at = index_holding(entries, dragged)?;
        let region = *reqs.need_out.last()?;
        let tile = AnalysedTile { read_by, region };
        (self.runs_more_than_pixel_tools(&entries[..at])).then_some(DraggedAnalysis {
            dragged,
            at,
            tile,
        })
    }

    fn runs_more_than_pixel_tools(&self, entries: &[StackEntry]) -> bool {
        let runs = |e: &&StackEntry| !self.res.entries_noop(std::slice::from_ref(*e));
        entries.iter().filter(runs).any(|e| match e {
            StackEntry::Tool(inst) => {
                !(self.res.tool(inst)).is_ok_and(|def| is_pixel_run(def, inst))
            }
            StackEntry::Masked(_) => true,
        })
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

    fn last_kept_result(
        &mut self,
        entries: &[StackEntry],
        keys: &StackKeys,
    ) -> Option<(usize, FramePixels)> {
        let search_end = match self.pass.stop {
            Some(Stop::MaskOf(id)) => index_holding_mask(entries, id).unwrap_or(entries.len()),
            Some(Stop::BeforeStack { .. }) => 0,
            _ => entries.len(),
        };
        (0..search_end).rev().find_map(|i| {
            self.pass.stats.cache_queries += 1;
            let kept = self.kept_frame(keys.after(i))?;
            self.pass.stats.cache_entry_hits += 1;
            Some((i, kept))
        })
    }

    pub(super) fn kept_frame(&self, key: &Key<FrameKey>) -> Option<FramePixels> {
        let kept = self.eng.caches.get(key, &self.ctx.hold)?;
        let (img, pt, origin) = &*kept;
        Some(FramePixels {
            img: img.clone(),
            frame: FrameExtent { pt: *pt },
            origin: *origin,
        })
    }

    pub(super) fn cache_put(&self, key: Key<FrameKey>, f: &FramePixels) {
        let bytes = img_bytes(&f.img);
        self.eng.caches.put(
            key,
            (f.img.clone(), f.frame.pt, f.origin),
            bytes,
            &self.ctx.hold,
        );
    }

    fn cropped(&mut self, whole: FramePixels, to: Region) -> FramePixels {
        let held = whole.region();
        if held == to {
            return whole;
        }
        assert_eq!(held.intersect(to), to, "a crop lies in what it is cut from");
        self.eng.halos_dropped.fetch_add(1, Ordering::Relaxed);
        let part = self.texture(to.size(), whole.img.format(), "cropped");
        let at = [to.x - held.x, to.y - held.y];
        self.work.copy_part(&whole.img, at, &part);
        FramePixels {
            img: part,
            origin: to.origin(),
            ..whole
        }
    }

    pub(super) fn stack(
        &mut self,
        entries: &[StackEntry],
        input: FramePixels,
        input_key: Option<&Key<FrameKey>>,
        keep: KeptResults,
    ) -> Result<Flow> {
        let keys = input_key.map(|input_key| {
            let mut after = input_key.clone();
            let after_each_entry = (entries.iter())
                .map(|e| {
                    after = self.entry_key(&after, e);
                    after.clone()
                })
                .collect();
            StackKeys {
                input: input_key.clone(),
                after_each_entry,
            }
        });
        let kept = (keys.as_ref()).and_then(|keys| self.last_kept_result(entries, keys));
        let (start, img) = match kept {
            Some((i, img)) => (i + 1, img),
            None => (0, input),
        };
        self.stack_from(entries, start, img, keys.as_ref(), keep, false)
    }

    fn stack_from(
        &mut self,
        entries: &[StackEntry],
        start: usize,
        mut img: FramePixels,
        keys: Option<&StackKeys>,
        keep: KeptResults,
        top: bool,
    ) -> Result<Flow> {
        let n = entries.len();
        let mut i = start;
        let stop = self.pass.stop;
        let live_at = (self.pass.switches.live).and_then(|id| index_holding(entries, id));
        let started_from = img.img.clone();
        while i < n {
            if top {
                self.stop_if_stale()?;
            }
            let first = i;
            let keys_of_results_kept_inside = match keep {
                KeptResults::TheAnalysisBeforeTheDraggedTool(_) => None,
                _ => keys,
            };
            let before = img.clone();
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
                                let key = keys_of_results_kept_inside.map(|k| k.before(i));
                                img = self.run_filter_tool(inst, &img, key)?;
                                i += 1;
                            }
                            _ => unreachable!("validation keeps `{}` out of the stack", def.id),
                        }
                    }
                }
                StackEntry::Masked(ms) if !ms.enabled && !reaches_into(stop, &entries[i]) => i += 1,
                StackEntry::Masked(ms) => {
                    let key = keys_of_results_kept_inside.map(|k| k.before(i));
                    match self.run_mask_stack(ms, &img, key)? {
                        Flow::Done(f) => img = f,
                        stopped => return Ok(stopped),
                    }
                    i += 1;
                }
            }
            if stop.is_some_and(|s| entries[first..i].iter().any(|e| s.is_after(e.id()))) {
                return Ok(Flow::Stopped(img));
            }
            if let Some(reqs) = self.pass.reqs.as_ref().filter(|_| top) {
                img = self.cropped(img, reqs.left_by[i - 1]);
            }
            let Some(keys) = keys else {
                continue;
            };
            let live_tool_ran = live_at.is_some_and(|at| (first..i).contains(&at));
            match keep {
                KeptResults::EveryOneBeforeTheLiveTool
                    if live_at.is_none_or(|at| i <= at) && !img.img.same_texture(&before.img) =>
                {
                    self.cache_put(keys.after(i - 1).clone(), &img);
                }
                KeptResults::TheOneBeforeTheLiveTool
                    if live_tool_ran && !before.img.same_texture(&started_from) =>
                {
                    self.cache_put(keys.before(first).clone(), &before);
                }
                KeptResults::TheAnalysisBeforeTheDraggedTool(analysis)
                    if (first..i).contains(&analysis.at)
                        && !before.img.same_texture(&started_from) =>
                {
                    self.eng.caches.keep_analysis_before_the_dragged_tool(
                        analysis.dragged,
                        analysis.tile,
                        AnalysisPrefix {
                            entries_run: first,
                            key: keys.before(first).clone(),
                            result: before,
                        },
                    );
                }
                KeptResults::TheLastOne if i == n && !img.img.same_texture(&started_from) => {
                    self.cache_put(keys.after(n - 1).clone(), &img);
                }
                _ => {}
            }
        }
        Ok(Flow::Done(img))
    }
}
