use super::*;

pub(crate) struct Tile {
    pub region: Region,
    pub(super) reqs: Reqs,
}

impl Tile {
    pub(crate) fn new(region: Region, reqs: Reqs) -> Self {
        Self { region, reqs }
    }
}

pub(crate) fn plan_tiles<C>(
    area: Region,
    limit: i32,
    bound: TileBound,
    mut plan: impl FnMut(Region) -> Result<C>,
    need: impl Fn(&C) -> i32,
) -> Result<Vec<(Region, C)>> {
    let a = ALIGN;
    let (x0, y0) = (area.x.div_euclid(a) * a, area.y.div_euclid(a) * a);
    let (x1, y1) = (area.x + area.w, area.y + area.h);
    let mut side = ((x1 - x0).max(y1 - y0) + a - 1) / a * a;
    loop {
        let mut tiles = Vec::new();
        let mut most = 0;
        let smallest_side = side <= 2 * a;
        'planning: for y in (y0..y1).step_by(side.max(1) as usize) {
            for x in (x0..x1).step_by(side.max(1) as usize) {
                let tile = Region::new(x, y, side.min(x1 - x), side.min(y1 - y));
                let planned = plan(tile)?;
                most = most.max(need(&planned));
                tiles.push((tile, planned));
                let a_smaller_side_follows = most > limit && !smallest_side;
                if a_smaller_side_follows {
                    break 'planning;
                }
            }
        }
        if most <= limit {
            return Ok(tiles);
        }
        if smallest_side {
            return Err(EngineError::TooLargeToTile(TooLargeToTile {
                bound,
                limit_px: limit,
                tile_px: side,
                need_px: most,
            }));
        }
        side = ((side / 2 + a - 1) / a * a).max(2 * a);
    }
}

pub(crate) fn plan_tiles_with_fallback<C>(
    area: Region,
    preferred: i32,
    limit: i32,
    bound: TileBound,
    mut plan: impl FnMut(Region) -> Result<C>,
    need: impl Fn(&C) -> i32,
) -> Result<Vec<(Region, C)>> {
    if preferred < limit {
        match plan_tiles(area, preferred, bound, &mut plan, &need) {
            Err(EngineError::TooLargeToTile(_)) => plan_tiles(area, limit, bound, plan, need),
            result => result,
        }
    } else {
        plan_tiles(area, limit, bound, plan, need)
    }
}

pub(crate) fn img_bytes(img: &Img) -> u64 {
    let bpp = img
        .format()
        .block_copy_size(None)
        .expect("cached textures have one aspect and a fixed texel size");
    img.size.w as u64 * img.size.h as u64 * bpp as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_tile_size_is_used_when_it_fits() {
        let area = Region::new(0, 0, 128, 128);
        let tiles = plan_tiles_with_fallback(
            area,
            64,
            128,
            TileBound::TextureSize,
            |tile| Ok(tile),
            |r| r.w.max(r.h),
        )
        .unwrap();
        assert_eq!(tiles.len(), 4);
        assert!(
            tiles.iter().all(|(r, _)| r.w == 64 && r.h == 64),
            "{tiles:?}"
        );
    }

    #[test]
    fn a_preferred_tile_too_large_falls_back_to_the_limit() {
        let area = Region::new(0, 0, 128, 128);
        let mut first = true;
        let tiles = plan_tiles_with_fallback(
            area,
            64,
            128,
            TileBound::TextureSize,
            |tile| {
                if std::mem::take(&mut first) {
                    Err(EngineError::TooLargeToTile(TooLargeToTile {
                        bound: TileBound::TextureSize,
                        limit_px: 64,
                        tile_px: 8,
                        need_px: 128,
                    }))
                } else {
                    Ok(tile)
                }
            },
            |r| r.w.max(r.h),
        )
        .unwrap();
        assert_eq!(tiles.len(), 1);
        assert_eq!(tiles[0].0, area);
    }
}

impl<'a> Exec<'a> {
    pub(crate) fn tiles(&self, out: Region) -> Result<Vec<Tile>> {
        let limit = self.eng.max_tile() as i32;
        let preferred = self.eng.preferred_tile().min(self.eng.max_tile()) as i32;
        let planned = plan_tiles_with_fallback(
            out,
            preferred,
            limit,
            TileBound::TextureSize,
            |tile| self.requirements(tile),
            |r| r.max_dim,
        )?;
        Ok(planned
            .into_iter()
            .map(|(region, reqs)| Tile::new(region, reqs))
            .collect())
    }

    pub(super) fn whole_out(&self) -> Region {
        Engine::out_region(
            self.pass.out_frame(),
            self.pass.long_edge,
            ReadView::whole(self.pass.scale),
        )
    }

    pub(crate) fn each_tile(
        &mut self,
        out: Region,
        mut sink: impl FnMut(&mut Self, &FramePixels, Region) -> Result<()>,
    ) -> Result<()> {
        for tile in self.tiles(out)? {
            let rect = tile.region.intersect(out);
            if rect.is_empty() {
                continue;
            }
            let frame_px = self.run_tile(tile)?;
            sink(self, &frame_px, rect)?;
            drop(frame_px);
            self.submit();
            self.ctx.let_waiting_interactive_renders_go_first();
        }
        Ok(())
    }

    pub(crate) fn read_whole(&mut self) -> Result<StoppedFrame> {
        let out = self.whole_out();
        let mut stitch = Stitcher::new(out);
        self.each_tile(out, |ex, frame_px, rect| {
            let rgba = rgba_f32(frame_px.img.format())?;
            Ok(stitch.place(
                &mut ex.work,
                frame_px.img.texture(),
                frame_px.origin,
                rect,
                rgba,
            )?)
        })?;
        self.eng.gpu().wait()?;
        let (size, data) = stitch.finish();
        Ok(StoppedFrame {
            frame: self.pass.out_frame(),
            size,
            data,
        })
    }
}
