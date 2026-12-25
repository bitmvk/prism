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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TileReads {
    pub(crate) longest_side: i32,
    pub(crate) pixels: u64,
}

impl TileReads {
    pub(crate) fn of(region: Region) -> Self {
        Self {
            longest_side: region.w.max(region.h),
            pixels: pixels_in(region),
        }
    }
}

fn pixels_in(region: Region) -> u64 {
    region.w.max(0) as u64 * region.h.max(0) as u64
}

struct TilePlan<C> {
    tiles: Vec<(Region, C)>,
    longest_side_read: i32,
    pixels_read: u64,
}

enum Tiling<C> {
    Fits(TilePlan<C>),
    ReadsTooLong { side: i32, longest_side: i32 },
    ReadsTooManyPixels,
}

struct TileGrid {
    from: (i32, i32),
    to: (i32, i32),
}

const SMALLEST_TILE_SIDE: i32 = 2 * ALIGN;

impl TileGrid {
    fn over(area: Region) -> Self {
        let aligned_down = |v: i32| v.div_euclid(ALIGN) * ALIGN;
        Self {
            from: (aligned_down(area.x), aligned_down(area.y)),
            to: (area.x + area.w, area.y + area.h),
        }
    }

    fn side_of_one_tile(&self) -> i32 {
        aligned_up((self.to.0 - self.from.0).max(self.to.1 - self.from.1))
    }

    fn columns_and_rows(&self, side: i32) -> (u32, u32) {
        let tiles_along = |from: i32, to: i32| (to.abs_diff(from)).div_ceil(side.unsigned_abs());
        (
            tiles_along(self.from.0, self.to.0),
            tiles_along(self.from.1, self.to.1),
        )
    }

    fn smallest_side_of_each_layout(&self) -> Vec<i32> {
        let one_tile = self.side_of_one_tile();
        let smallest = SMALLEST_TILE_SIDE.min(one_tile);
        (smallest..=one_tile)
            .step_by(ALIGN as usize)
            .filter(|&side| {
                side == smallest
                    || self.columns_and_rows(side) != self.columns_and_rows(side - ALIGN)
            })
            .collect()
    }

    fn tile_at(&self, x: i32, y: i32, side: i32) -> Region {
        Region::new(x, y, side.min(self.to.0 - x), side.min(self.to.1 - y))
    }

    fn middle_tile(&self, side: i32) -> Region {
        let (columns, rows) = self.columns_and_rows(side);
        self.tile_at(
            self.from.0 + (columns / 2) as i32 * side,
            self.from.1 + (rows / 2) as i32 * side,
            side,
        )
    }

    fn plan_at<C>(
        &self,
        side: i32,
        limit: i32,
        most_pixels_read: u64,
        plan: &mut impl FnMut(Region) -> Result<C>,
        reads: &impl Fn(&C) -> TileReads,
    ) -> Result<Tiling<C>> {
        let mut planned = TilePlan {
            tiles: Vec::new(),
            longest_side_read: 0,
            pixels_read: 0,
        };
        let step = side.max(1) as usize;
        for y in (self.from.1..self.to.1).step_by(step) {
            for x in (self.from.0..self.to.0).step_by(step) {
                let tile = self.tile_at(x, y, side);
                let tile_plan = plan(tile)?;
                let TileReads {
                    longest_side,
                    pixels,
                } = reads(&tile_plan);
                planned.longest_side_read = planned.longest_side_read.max(longest_side);
                planned.pixels_read = planned.pixels_read.saturating_add(pixels);
                planned.tiles.push((tile, tile_plan));
                if longest_side > limit {
                    return Ok(Tiling::ReadsTooLong { side, longest_side });
                }
                if planned.pixels_read > most_pixels_read {
                    return Ok(Tiling::ReadsTooManyPixels);
                }
            }
        }
        Ok(Tiling::Fits(planned))
    }
}

fn aligned_up(side: i32) -> i32 {
    (side + ALIGN - 1) / ALIGN * ALIGN
}

fn plan_fewest_tiles_within<C>(
    area: Region,
    limit: i32,
    most_pixels_read: u64,
    plan: &mut impl FnMut(Region) -> Result<C>,
    reads: &impl Fn(&C) -> TileReads,
) -> Result<Tiling<C>> {
    let grid = TileGrid::over(area);
    let one_tile = grid.plan_at(
        grid.side_of_one_tile(),
        limit,
        most_pixels_read,
        plan,
        reads,
    )?;
    if !matches!(one_tile, Tiling::ReadsTooLong { .. }) {
        return Ok(one_tile);
    }
    let sides = grid.smallest_side_of_each_layout();
    let mut untried = 0..sides.len();
    while !untried.is_empty() {
        let middle = untried.start.midpoint(untried.end);
        let read = plan(grid.middle_tile(sides[middle]))?;
        match reads(&read).longest_side > limit {
            true => untried.end = middle,
            false => untried.start = middle + 1,
        }
    }
    let sides_a_middle_tile_allows = untried.end.max(1);
    let mut tiling = one_tile;
    for &side in sides[..sides_a_middle_tile_allows].iter().rev() {
        tiling = grid.plan_at(side, limit, most_pixels_read, plan, reads)?;
        if !matches!(tiling, Tiling::ReadsTooLong { .. }) {
            break;
        }
    }
    Ok(tiling)
}

const PREFERRED_TILES_MAY_READ_TIMES_THE_PIXELS: u64 = 2;

pub(crate) fn plan_tiles<C>(
    area: Region,
    preferred: i32,
    limit: i32,
    bound: TileBound,
    mut plan: impl FnMut(Region) -> Result<C>,
    reads: impl Fn(&C) -> TileReads,
) -> Result<Vec<(Region, C)>> {
    let largest = match plan_fewest_tiles_within(area, limit, u64::MAX, &mut plan, &reads)? {
        Tiling::Fits(planned) => planned,
        Tiling::ReadsTooManyPixels => unreachable!("no tile plan reads u64::MAX pixels"),
        Tiling::ReadsTooLong { side, longest_side } => {
            return Err(EngineError::TooLargeToTile(TooLargeToTile {
                bound,
                limit_px: limit,
                tile_px: side,
                need_px: longest_side,
            }));
        }
    };
    if largest.longest_side_read <= preferred {
        return Ok(largest.tiles);
    }
    let most_pixels_read = largest
        .pixels_read
        .saturating_mul(PREFERRED_TILES_MAY_READ_TIMES_THE_PIXELS);
    let chosen =
        match plan_fewest_tiles_within(area, preferred, most_pixels_read, &mut plan, &reads)? {
            Tiling::Fits(smaller) => smaller,
            Tiling::ReadsTooLong { .. } | Tiling::ReadsTooManyPixels => largest,
        };
    Ok(chosen.tiles)
}

pub(crate) fn img_bytes(img: &Img) -> u64 {
    let bpp = img
        .format()
        .block_copy_size(None)
        .expect("cached textures have one aspect and a fixed texel size");
    img.size.w as u64 * img.size.h as u64 * bpp as u64
}

impl<'a> Exec<'a> {
    pub(crate) fn tiles(&self, out: Region) -> Result<Vec<Tile>> {
        let limit = self.eng.max_tile() as i32;
        let preferred = self.eng.preferred_tile().min(self.eng.max_tile()) as i32;
        let sharpened_from = |tile: Region| tile.expand(self.output_sharpening_reach());
        let planned = plan_tiles(
            out,
            preferred,
            limit,
            TileBound::TextureSize,
            |tile| self.requirements(sharpened_from(tile)),
            Reqs::reads,
        )?;
        let the_drag_changes_a_reach = self.the_drag_changes_a_reach();
        planned
            .into_iter()
            .map(|(region, exact)| {
                let longest_side_a_tile_may_read = match exact.reads().longest_side <= preferred {
                    true => preferred,
                    false => limit,
                };
                let reqs = match the_drag_changes_a_reach {
                    true => self.requirements_the_next_drag_frame_shares(
                        sharpened_from(region),
                        exact,
                        longest_side_a_tile_may_read,
                    )?,
                    false => exact,
                };
                Ok(Tile::new(region, reqs))
            })
            .collect()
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
        let tiles = self.tiles(out)?;
        self.pass.pixels_read_by_this_render =
            tiles.iter().map(|tile| tile.reqs.reads().pixels).sum();
        for tile in tiles {
            let rect = tile.region.intersect(out);
            if rect.is_empty() {
                continue;
            }
            self.stop_if_stale()?;
            let rendered = self.run_tile(tile)?;
            let frame_px = self.sharpened_for_output(rendered)?;
            sink(self, &frame_px, rect)?;
            drop(frame_px);
            self.submit();
            self.ctx.let_waiting_interactive_renders_go_first();
            self.stop_if_stale()?;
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
        self.work.submit_and_wait_for_its_own_work()?;
        let (size, data) = stitch.finish();
        Ok(StoppedFrame {
            frame: self.pass.out_frame(),
            size,
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolDef;

    const TWELVE_MEGAPIXELS: Region = Region::new(0, 0, 4080, 3072);
    const PREFERRED_SIDE_ON_A_PHONE_UP_TO_6_5_GB: i32 = 1024;
    const LARGEST_SIDE: i32 = 2048;
    const HALO_OF_BLUR_RADIUS_150: i32 = 476;
    const HALO_OF_BLUR_RADIUS_158: i32 = 500;
    const MOST_TILES_TRIED: usize = 200;
    const WIDEST_HALO_A_HALF_SIZE_TILE_HAS_ROOM_FOR: i32 = 512;

    struct Planned {
        tiles: Vec<Region>,
        pixels_read: u64,
        tiles_tried: usize,
    }

    fn plan_with_halo(area: Region, preferred: i32, halo: i32) -> Planned {
        let mut tiles_tried = 0;
        let tiles = plan_tiles(
            area,
            preferred,
            LARGEST_SIDE,
            TileBound::TextureSize,
            |tile| {
                tiles_tried += 1;
                Ok(tile.expand(halo).intersect(area))
            },
            |read| TileReads::of(*read),
        )
        .unwrap();
        Planned {
            pixels_read: tiles.iter().map(|(_, read)| pixels_in(*read)).sum(),
            tiles: tiles.into_iter().map(|(tile, _)| tile).collect(),
            tiles_tried,
        }
    }

    #[test]
    fn preferred_tile_size_is_used_when_it_fits() {
        let area = Region::new(0, 0, 128, 128);
        let tiles = plan_tiles(area, 64, 128, TileBound::TextureSize, Ok, |r| {
            TileReads::of(*r)
        })
        .unwrap();
        assert_eq!(tiles.len(), 4);
        assert!(
            tiles.iter().all(|(r, _)| r.w == 64 && r.h == 64),
            "{tiles:?}"
        );
    }

    #[test]
    fn a_halo_wider_than_the_preferred_tile_falls_back_to_the_limit() {
        let area = Region::new(0, 0, 128, 128);
        let tiles = plan_tiles(
            area,
            64,
            128,
            TileBound::TextureSize,
            |tile| Ok(tile.expand(64).intersect(area)),
            |r| TileReads::of(*r),
        )
        .unwrap();
        assert_eq!(tiles.len(), 1);
        assert_eq!(tiles[0].0, area);
    }

    #[test]
    fn a_blur_of_radius_150_keeps_large_tiles_on_a_phone_with_little_memory() {
        let Planned {
            tiles, pixels_read, ..
        } = plan_with_halo(
            TWELVE_MEGAPIXELS,
            PREFERRED_SIDE_ON_A_PHONE_UP_TO_6_5_GB,
            HALO_OF_BLUR_RADIUS_150,
        );
        assert_eq!(tiles.len(), 12);
        let times_the_image = pixels_read as f64 / pixels_in(TWELVE_MEGAPIXELS) as f64;
        assert!(times_the_image < 3.0, "{times_the_image}x the image");
    }

    #[test]
    fn every_halo_reads_a_few_times_the_image_after_trying_a_few_tiles() {
        for halo in 0..=WIDEST_HALO_A_HALF_SIZE_TILE_HAS_ROOM_FOR {
            let Planned {
                tiles,
                pixels_read,
                tiles_tried,
            } = plan_with_halo(
                TWELVE_MEGAPIXELS,
                PREFERRED_SIDE_ON_A_PHONE_UP_TO_6_5_GB,
                halo,
            );
            let times_the_image = pixels_read as f64 / pixels_in(TWELVE_MEGAPIXELS) as f64;
            assert!(times_the_image < 4.0, "halo {halo}: {times_the_image}x");
            assert!(tiles.len() <= 48, "halo {halo}: {} tiles", tiles.len());
            assert!(
                tiles_tried <= MOST_TILES_TRIED,
                "halo {halo}: tried {tiles_tried} tiles"
            );
            let covered: u64 = tiles.iter().copied().map(pixels_in).sum();
            assert_eq!(covered, pixels_in(TWELVE_MEGAPIXELS), "halo {halo}");
        }
    }

    #[test]
    fn a_halo_that_leaves_room_only_for_tiny_tiles_is_not_planned_tile_by_tile() {
        let planned = plan_with_halo(
            TWELVE_MEGAPIXELS,
            PREFERRED_SIDE_ON_A_PHONE_UP_TO_6_5_GB,
            HALO_OF_BLUR_RADIUS_158,
        );
        assert_eq!(planned.tiles.len(), 12);
        assert!(
            planned.tiles_tried <= MOST_TILES_TRIED,
            "{}",
            planned.tiles_tried
        );
    }

    fn tiles_developing_fifty_megapixels_at_a_quarter(preferred: i32) -> usize {
        const SOURCE_PX_PER_TILE_PX: i32 = 4;
        const REACH_OF_THE_DEMOSAIC_AND_THE_RESAMPLE: i32 = 12;
        let source = Region::new(0, 0, 8192, 6144);
        let tiles = plan_tiles(
            Region::new(0, 0, 2048, 1536),
            preferred,
            LARGEST_SIDE,
            TileBound::SourceRead,
            |t| {
                let k = SOURCE_PX_PER_TILE_PX;
                Ok(Region::new(t.x * k, t.y * k, t.w * k, t.h * k)
                    .expand(REACH_OF_THE_DEMOSAIC_AND_THE_RESAMPLE)
                    .intersect(source))
            },
            |read| TileReads::of(*read),
        );
        tiles.unwrap().len()
    }

    #[test]
    fn a_tile_reading_a_few_pixels_too_many_is_not_halved() {
        assert_eq!(
            tiles_developing_fifty_megapixels_at_a_quarter(LARGEST_SIDE),
            5 * 4
        );
        assert_eq!(
            tiles_developing_fifty_megapixels_at_a_quarter(PREFERRED_SIDE_ON_A_PHONE_UP_TO_6_5_GB),
            9 * 7
        );
    }

    #[test]
    fn no_other_side_within_the_limit_covers_the_area_with_fewer_tiles() {
        for halo in 0..=WIDEST_HALO_A_HALF_SIZE_TILE_HAS_ROOM_FOR {
            let widest_side_within_the_limit = (LARGEST_SIDE - 2 * halo) / ALIGN * ALIGN;
            let tiles_along =
                |length: i32| (length as usize).div_ceil(widest_side_within_the_limit as usize);
            let fewest = tiles_along(TWELVE_MEGAPIXELS.w) * tiles_along(TWELVE_MEGAPIXELS.h);
            let planned = plan_with_halo(TWELVE_MEGAPIXELS, LARGEST_SIDE, halo);
            assert!(
                planned.tiles.len() <= fewest,
                "halo {halo}: {} tiles instead of {fewest}",
                planned.tiles.len()
            );
        }
    }

    #[test]
    fn a_downscaled_source_read_keeps_the_preferred_tile() {
        const SOURCE_PX_PER_TILE_PX: i32 = 4;
        let out = Region::new(0, 0, 1024, 768);
        let tiles = plan_tiles(
            out,
            PREFERRED_SIDE_ON_A_PHONE_UP_TO_6_5_GB,
            LARGEST_SIDE,
            TileBound::SourceRead,
            |t| {
                let k = SOURCE_PX_PER_TILE_PX;
                Ok(Region::new(t.x * k, t.y * k, t.w * k, t.h * k))
            },
            |read| TileReads::of(*read),
        )
        .unwrap();
        assert!(
            tiles.iter().all(|(_, read)| {
                TileReads::of(*read).longest_side <= PREFERRED_SIDE_ON_A_PHONE_UP_TO_6_5_GB
            }),
            "{tiles:?}"
        );
    }

    fn blur_reaching(px_per_step: f32) -> ToolDef {
        let manifest = crate::package::in_this_package_format(&format!(
            r#"
id = "user.reaching_blur"
version = 1
name = "Reaching Blur"
icon = "icon.svg"
output = "image"

[[params]]
key = "steps"
label = "Steps"
kind = {{ float = {{ default = 0.0, min = 0.0, max = 100.0, unit = "source_pixels" }} }}

[kind]
type = "filter"
output = "out"

[[kind.passes]]
name = "out"
wgsl = "out.wgsl"
reach = {{ param = "steps", times = {px_per_step:?} }}
writes = {{ name = "out", format = "rgba32f" }}
"#
        ));
        ToolDef::from_files(&|name| match name {
            "tool.toml" => Some(manifest.as_bytes().to_vec()),
            "icon.svg" => Some(b"<svg/>".to_vec()),
            "out.wgsl" => Some(
                b"fn run(ctx: PassCtx, p: Params) -> vec4f { return textureLoad(core_input, ctx.px, 0); }"
                    .to_vec(),
            ),
            _ => None,
        })
        .expect("a blur whose reach follows its param")
    }

    struct TilesOfADrag {
        eng: Engine,
        photo: crate::testing::Photo,
        dragged: InstanceId,
    }

    const PHOTO_LARGER_THAN_A_TILE: Size = Size::new(800, 640);
    const PREFERRED_SIDE: i32 = 256;
    const MAX_SIDE: i32 = 1024;

    impl TilesOfADrag {
        fn of(def: ToolDef) -> Self {
            let mut reg = crate::Registry::new(crate::DeviceLimits::DESKTOP);
            reg.add_tool(def.clone()).expect("the blur registers");
            let eng = crate::engine::KeyedEngine::new(crate::testing::gpu(), reg).engine;
            eng.set_preferred_tile(PREFERRED_SIDE as u32);
            eng.set_max_tile(MAX_SIDE as u32);
            let source =
                crate::testing::rgb_source("tiles-of-a-drag", PHOTO_LARGER_THAN_A_TILE, |_, _| {
                    [0.5; 3]
                });
            let mut photo = crate::testing::add_photo(&eng, source);
            let dragged = photo.rec.edit(eng.registry(), |rec| {
                let inst = rec.instance(&def);
                let id = inst.id();
                rec.push(crate::edit::Place::Stack, StackEntry::Tool(inst));
                id
            });
            Self {
                eng,
                photo,
                dragged,
            }
        }

        fn longest_side_a_tile_reads(&mut self, steps: f32, live: Option<InstanceId>) -> i32 {
            let (eng, dragged) = (&self.eng, self.dragged);
            self.photo.rec.edit(eng.registry(), |rec| {
                let inst = rec.find_mut(dragged).expect("the dragged blur");
                inst.params_checked_on_drop(eng.registry())
                    .set("steps", steps);
            });
            eng.caches.follow_the_drag(live);
            let src = eng.source(&self.photo.rec).expect("the photo is open");
            let res = eng.resolve(&self.photo.rec);
            let switches = Switches::of(Purpose::Preview { live });
            let view = ReadView::whole(ReadScale::SOURCE);
            RenderCtx::new(eng, crate::lock::TurnClass::Interactive, None)
                .run(&res, src, view, None, switches, |ex| {
                    let tiles = ex.tiles(ex.whole_out())?;
                    Ok((tiles.iter().map(|tile| tile.reqs.reads().longest_side)).max())
                })
                .expect("the tiles are planned")
                .expect("a photo has a tile")
        }
    }

    #[test]
    fn a_dragged_reach_grows_no_tile_past_the_preferred_side_a_settled_render_keeps() {
        let mut drag = TilesOfADrag::of(blur_reaching(1.0));
        let dragged = Some(drag.dragged);
        let steps = || (0..12).map(|steps| steps as f32);
        let live: Vec<i32> = steps()
            .map(|at| drag.longest_side_a_tile_reads(at, dragged))
            .collect();
        let settled: Vec<i32> = steps()
            .map(|at| drag.longest_side_a_tile_reads(at, None))
            .collect();
        assert!(
            settled.iter().all(|&side| side <= PREFERRED_SIDE),
            "{settled:?}"
        );
        assert!(
            live.iter().all(|&side| side <= PREFERRED_SIDE),
            "{live:?} while dragging, {settled:?} settled"
        );
    }

    #[test]
    fn a_reach_farther_than_any_photo_reads_the_whole_photo_settled_and_dragged() {
        let mut drag = TilesOfADrag::of(blur_reaching(1e9));
        for live in [None, Some(drag.dragged)] {
            for steps in [1.0, 100.0] {
                assert_eq!(
                    drag.longest_side_a_tile_reads(steps, live),
                    PHOTO_LARGER_THAN_A_TILE.w as i32,
                    "{steps} steps, live {live:?}"
                );
            }
        }
    }

    fn matte() -> ToolDef {
        let manifest = crate::package::in_this_package_format(
            r#"
id = "user.matte"
version = 1
name = "Matte"
icon = "icon.svg"
output = "mask"
matte = true

[kind]
type = "filter"
output = "out"

[[kind.passes]]
name = "out"
wgsl = "out.wgsl"
writes = { name = "out", format = "r32f" }
"#,
        );
        ToolDef::from_files(&|name| match name {
            "tool.toml" => Some(manifest.as_bytes().to_vec()),
            "icon.svg" => Some(b"<svg/>".to_vec()),
            "out.wgsl" => Some(b"fn run(ctx: PassCtx, p: Params) -> f32 { return 0.5; }".to_vec()),
            _ => None,
        })
        .expect("a mask that is a matte")
    }

    #[test]
    fn a_render_stopped_inside_the_first_mask_reads_no_tile_past_the_largest_side() {
        let (matte, inside) = (matte(), blur_reaching(0.0));
        let mut reg = crate::Registry::new(crate::DeviceLimits::DESKTOP);
        for def in [&matte, &inside] {
            reg.add_tool(def.clone()).expect("both tools register");
        }
        let eng = crate::engine::KeyedEngine::new(crate::testing::gpu(), reg).engine;
        eng.set_preferred_tile(PREFERRED_SIDE as u32);
        eng.set_max_tile(PREFERRED_SIDE as u32);
        let source = crate::testing::flat_source("stopped", PHOTO_LARGER_THAN_A_TILE, [0.5; 3]);
        let mut photo = crate::testing::add_photo(&eng, source);
        let stopped_at = photo.rec.edit(eng.registry(), |rec| {
            let mask = Mask {
                layers: vec![crate::edit::MaskLayer {
                    source: rec.instance(&matte),
                    combine: Combine::Add,
                    density: 1.0,
                    invert: false,
                }],
                modifiers: vec![],
                invert: false,
            };
            let inst = rec.instance(&inside);
            let id = inst.id();
            let group = (rec.mask_stack("", mask)).with_entries(vec![StackEntry::Tool(inst)]);
            rec.push(crate::edit::Place::Stack, StackEntry::Masked(group));
            id
        });
        let src = eng.source(&photo.rec).expect("the photo is open");
        let res = eng.resolve(&photo.rec);
        let sides = RenderCtx::new(&eng, crate::lock::TurnClass::Interactive, None)
            .run(
                &res,
                src,
                ReadView::whole(ReadScale::SOURCE),
                Some(Stop::After(stopped_at)),
                Switches::of(Purpose::Final),
                |ex| {
                    let tiles = ex.tiles(ex.whole_out())?;
                    Ok(tiles
                        .iter()
                        .map(|tile| tile.reqs.base.w.max(tile.reqs.base.h))
                        .collect::<Vec<_>>())
                },
            )
            .expect("the tiles are planned");
        assert!(
            sides.iter().all(|&side| side <= PREFERRED_SIDE),
            "{sides:?}"
        );
    }
}
