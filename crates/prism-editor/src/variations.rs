use crate::jobs::{AppWake, Jobs};
use crate::library_batch::render_small;
use crate::media::Thumb;
use crate::needs::Needs;
use crate::session::SessionId;
use crate::session::document::{ContentVersion, Document};
use crate::state::{EngineAtEpoch, EngineEpoch};
use crate::{State, guard};
use prism_core::Engine;
use prism_core::edit::{
    EditRecord, InstanceId, Place, PresetId, RecordEdit, SnapshotId, StackEntry,
};
use prism_core::lut::Lut3d;
use prism_core::params::{ParamPath, ParamValue};
use prism_core::util::ContentHash;
use rune::Pixels;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const TILE_LONG_EDGE_PX: u32 = 320;
const MOST_KEPT: usize = 400;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Variation {
    Lut {
        instance: InstanceId,
        path: ParamPath,
        lut: Option<Lut3d>,
    },
    WithALutOnTop(Lut3d),
    Preset(Option<PresetId>),
    Snapshot(SnapshotId),
    TheEditItself,
}

#[derive(Clone, Default)]
struct ShelfDirs {
    luts: Option<PathBuf>,
    presets: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Tile {
    session: SessionId,
    variation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MadeFrom {
    the_rest_of_the_edit: u64,
    epoch: EngineEpoch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LastTry {
    None,
    Drew(MadeFrom),
    Failed(MadeFrom),
}

impl LastTry {
    fn was_of(self, made_from: MadeFrom) -> bool {
        self == Self::Drew(made_from) || self == Self::Failed(made_from)
    }
}

struct Kept {
    pixels: Pixels,
    last_try: LastTry,
    last_asked: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WhatIsAsked {
    session: SessionId,
    content: ContentVersion,
    epoch: EngineEpoch,
    turn: u64,
    pictures: usize,
}

#[derive(Default)]
struct Asked {
    since_the_view_build: Vec<(Tile, Variation)>,
    turn: u64,
}

pub(crate) struct Variations {
    jobs: Jobs<(Tile, MadeFrom), Thumb>,
    nothing_left_to_draw_of: Option<WhatIsAsked>,
    asked: RefCell<Asked>,
    kept: RefCell<HashMap<Tile, Kept>>,
    wake: AppWake,
}

impl Variation {
    fn tile(&self, session: SessionId) -> Tile {
        let variation = match self {
            Self::Lut {
                instance,
                path,
                lut,
            } => ("lut", instance.number(), path.to_string(), lut).content_hash(),
            Self::WithALutOnTop(lut) => ("on top", lut).content_hash(),
            Self::Preset(preset) => ("preset", preset).content_hash(),
            Self::Snapshot(id) => ("snapshot", id.number()).content_hash(),
            Self::TheEditItself => "the edit itself".content_hash(),
        };
        Tile { session, variation }
    }

    fn the_record_it_varies(&self, eng: &Engine, doc: &Document) -> Option<Arc<EditRecord>> {
        match self {
            Self::Lut { instance, .. } => doc.snapshot_with(*instance, eng.registry()),
            Self::WithALutOnTop(_) | Self::Preset(_) | Self::Snapshot(_) | Self::TheEditItself => {
                doc.snapshot()
            }
        }
    }

    fn the_rest_of_the_edit(&self, eng: &Engine, rec: &EditRecord) -> Option<u64> {
        let source = &rec.source().id;
        Some(match self {
            Self::Lut { instance, path, .. } => {
                let mut rest = rec.clone();
                rest.edit(eng.registry(), |rec| {
                    let no_lut = ParamValue::Lut3d(None);
                    crate::params::choose_in_record(eng, rec, *instance, path, no_lut)
                })
                .ok()?;
                (source, &rest.raw(), rest.stack()).content_hash()
            }
            Self::Preset(_) => {
                let at = crate::presets::position_in(rec.stack());
                let mut rest = rec.clone();
                rest.edit(eng.registry(), |rec| crate::presets::replace_in(rec, None));
                (source, &rest.raw(), rest.stack(), at).content_hash()
            }
            Self::Snapshot(id) => {
                let then = rec.snapshot(*id)?;
                (source, &then.raw(), then.stack()).content_hash()
            }
            Self::WithALutOnTop(_) | Self::TheEditItself => {
                (source, &rec.raw(), rec.stack()).content_hash()
            }
        })
    }

    fn applied_to(
        self,
        eng: &Engine,
        rec: &EditRecord,
        dirs: &ShelfDirs,
    ) -> Result<EditRecord, String> {
        let luts_dir = dirs.luts.as_deref();
        let mut varied = rec.clone();
        match self {
            Self::Lut {
                instance,
                path,
                lut,
            } => put_lut(eng, &mut varied, luts_dir, |_| (instance, path), lut)?,
            Self::WithALutOnTop(lut) => {
                let tool = prism_core::ToolId::new(crate::luts::LUT_TOOL);
                let def = eng.registry().tool(&tool).ok_or("there is no LUT tool")?;
                let path = crate::luts::lut_param(def).ok_or("the LUT tool takes no LUT")?;
                let on_top = |rec: &mut RecordEdit<'_>| {
                    let added = rec.instance(def);
                    let id = added.id();
                    rec.insert(Place::Stack, rec.stack().len(), StackEntry::Tool(added));
                    (id, path)
                };
                put_lut(eng, &mut varied, luts_dir, on_top, Some(lut))?;
            }
            Self::Preset(preset) => {
                let presets_dir = dirs.presets.as_deref();
                let picked = match preset {
                    Some(id) => Some((crate::presets::read(eng, presets_dir, &id)?, id)),
                    None => None,
                };
                varied.edit(eng.registry(), |rec| {
                    let group =
                        picked.map(|(kept, id)| rec.preset(id, "", kept.stack(), kept.blobs()));
                    crate::presets::replace_in(rec, group);
                });
            }
            Self::Snapshot(id) => {
                varied.edit(eng.registry(), |rec| rec.go_back_to_snapshot(id));
            }
            Self::TheEditItself => {}
        }
        Ok(varied)
    }
}

fn put_lut(
    eng: &Engine,
    rec: &mut EditRecord,
    luts_dir: Option<&Path>,
    find: impl FnOnce(&mut RecordEdit<'_>) -> (InstanceId, ParamPath),
    lut: Option<Lut3d>,
) -> Result<(), String> {
    let missing = lut
        .as_ref()
        .map(|l| &l.samples)
        .filter(|samples| rec.blobs().iter().all(|(held, _)| held != *samples));
    let samples = missing
        .map(|samples| crate::luts::samples(luts_dir, samples))
        .transpose()?;
    rec.edit(eng.registry(), |rec| {
        if let Some(samples) = samples {
            rec.put_blob(samples);
        }
        let (instance, path) = find(rec);
        if let Some(inst) = rec.find_mut(instance) {
            inst.set_enabled(true);
        }
        crate::params::choose_in_record(eng, rec, instance, &path, ParamValue::Lut3d(lut))
    })
    .map_err(|e| e.to_string())
}

impl Variations {
    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            jobs: wake.pool("prism-variations", 1),
            nothing_left_to_draw_of: None,
            asked: RefCell::default(),
            kept: RefCell::default(),
            wake: wake.clone(),
        }
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.jobs.busy()
    }

    pub(crate) fn a_view_build_begins(&self) {
        let mut asked = self.asked.borrow_mut();
        asked.since_the_view_build.clear();
        asked.turn += 1;
    }

    fn picture(&self, session: SessionId, variation: Variation) -> Pixels {
        let tile = variation.tile(session);
        let mut asked = self.asked.borrow_mut();
        let mut kept = self.kept.borrow_mut();
        let turn = asked.turn;
        let entry = kept.entry(tile).or_insert_with(|| {
            self.wake.wake();
            Kept {
                pixels: Pixels::new(),
                last_try: LastTry::None,
                last_asked: turn,
            }
        });
        entry.last_asked = turn;
        if asked.since_the_view_build.iter().all(|(t, _)| *t != tile) {
            asked.since_the_view_build.push((tile, variation));
        }
        entry.pixels.clone()
    }

    fn land(&mut self) -> bool {
        let done = self.jobs.take_done();
        let mut changed_a_picture = false;
        let mut kept = self.kept.borrow_mut();
        for ((tile, made_from), thumb) in done {
            let Some(entry) = kept.get_mut(&tile) else {
                continue;
            };
            match thumb {
                Ok(t) => {
                    entry.pixels.set(t.width, t.height, t.rgba);
                    entry.last_try = LastTry::Drew(made_from);
                }
                Err(why) => {
                    eprintln!("prism: a small preview can't be drawn: {why}");
                    entry.pixels = Pixels::new();
                    entry.last_try = LastTry::Failed(made_from);
                }
            }
            changed_a_picture = true;
        }
        changed_a_picture
    }

    fn forget_the_ones_not_asked_for_in_a_long_time(&self) {
        let mut kept = self.kept.borrow_mut();
        if kept.len() <= MOST_KEPT {
            return;
        }
        let mut asked: Vec<u64> = kept.values().map(|k| k.last_asked).collect();
        asked.sort_unstable_by(|a, b| b.cmp(a));
        let oldest_kept = asked[MOST_KEPT / 2];
        kept.retain(|_, k| k.last_asked >= oldest_kept);
    }
}

impl State {
    pub(crate) fn picture_of(&self, variation: Variation) -> Pixels {
        self.variations.picture(self.session.id(), variation)
    }
}

pub(crate) fn poll(s: &mut State) -> Needs {
    let landed = s.variations.land();
    s.variations.forget_the_ones_not_asked_for_in_a_long_time();
    render_the_next(s);
    Needs::rebuild_if(landed)
}

fn the_photo_is_at_rest(s: &State) -> bool {
    !s.open_in_flight()
        && !s.session.doc.history().in_gesture()
        && !s.any_render_in_flight()
        && !s.gpu_lost()
}

struct Next {
    tile: Tile,
    variation: Variation,
    rec: Arc<EditRecord>,
    made_from: MadeFrom,
}

fn next(s: &State, eng: &Engine, epoch: EngineEpoch) -> Option<Next> {
    let asked = s.variations.asked.borrow();
    let kept = s.variations.kept.borrow();
    let mut varied_last: Option<(&Variation, Arc<EditRecord>, u64)> = None;
    for (tile, variation) in &asked.since_the_view_build {
        let known = varied_last
            .as_ref()
            .filter(|(of, ..)| of.varies_the_same_part_as(variation));
        let (rec, the_rest_of_the_edit) = match known {
            Some((_, rec, rest)) => (rec.clone(), *rest),
            None => {
                let rec = variation.the_record_it_varies(eng, &s.session.doc)?;
                let rest = variation.the_rest_of_the_edit(eng, &rec)?;
                varied_last = Some((variation, rec.clone(), rest));
                (rec, rest)
            }
        };
        let made_from = MadeFrom {
            the_rest_of_the_edit,
            epoch,
        };
        if !kept.get(tile)?.last_try.was_of(made_from) {
            return Some(Next {
                tile: *tile,
                variation: variation.clone(),
                rec,
                made_from,
            });
        }
    }
    None
}

impl Variation {
    fn varies_the_same_part_as(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Lut {
                    instance: a,
                    path: at_a,
                    ..
                },
                Self::Lut {
                    instance: b,
                    path: at_b,
                    ..
                },
            ) => a == b && at_a == at_b,
            (Self::Snapshot(a), Self::Snapshot(b)) => a == b,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }
}

fn render_the_next(s: &mut State) {
    if s.variations.jobs.busy() || !the_photo_is_at_rest(s) {
        return;
    }
    let Some(EngineAtEpoch { eng, epoch }) = s.engine.with_epoch() else {
        return;
    };
    let asked = {
        let asked = s.variations.asked.borrow();
        WhatIsAsked {
            session: s.session.id(),
            content: s.session.doc.content_version(),
            epoch,
            turn: asked.turn,
            pictures: asked.since_the_view_build.len(),
        }
    };
    if s.variations.nothing_left_to_draw_of == Some(asked) {
        return;
    }
    let Some(next) = next(s, eng, epoch) else {
        s.variations.nothing_left_to_draw_of = Some(asked);
        return;
    };
    let eng = eng.clone();
    s.variations.nothing_left_to_draw_of = None;
    let dirs = ShelfDirs {
        luts: s.luts.dir().map(Path::to_path_buf),
        presets: s.presets.dir().map(Path::to_path_buf),
    };
    s.variations.jobs.push_back(
        (next.tile, next.made_from),
        Box::new(move || {
            guard(
                || {
                    let varied = next.variation.applied_to(&eng, &next.rec, &dirs)?;
                    render_small(&eng, &varied, TILE_LONG_EDGE_PX)
                },
                |p| format!("it crashed ({p})"),
            )
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_tests::{idle, opened, settle};
    use crate::{Progress, add_tool, set_param};
    use rune::Runtime;

    fn with_the_exposure_at(rt: &mut Runtime<State>, id: InstanceId, ev: f32) {
        let exposure = ParamPath::key("tone").field("exposure");
        rt.update(|s, _| set_param(s, id, &exposure, ev, Progress::Completed));
        settle(rt, "the edit rendered", idle);
    }

    fn drawn_as_far_as_it_can_be(s: &mut State) -> Pixels {
        s.variations.a_view_build_begins();
        s.picture_of(Variation::TheEditItself);
        poll(s);
        let started = std::time::Instant::now();
        while s.variations.in_flight() {
            assert!(started.elapsed().as_secs() < 60, "the picture is drawn");
            std::thread::yield_now();
            poll(s);
        }
        let picture = s.picture_of(Variation::TheEditItself);
        ask_for_no_picture_until_the_next_look(s);
        picture
    }

    fn ask_for_no_picture_until_the_next_look(s: &mut State) {
        s.variations.a_view_build_begins();
    }

    fn brightness(picture: &Pixels) -> Option<u64> {
        picture.with_rgba(|_, _, rgba| rgba.iter().map(|v| u64::from(*v)).sum())
    }

    #[test]
    fn a_picture_that_failed_shows_no_other_edit_and_is_drawn_once_its_own_edit_is_back() {
        let mut rt = opened();
        rt.update(|s, _| add_tool(s, &prism_core::ToolId::new("bitmvk.tone")));
        let id = rt.state.open_committed_tool().expect("tone is open");
        with_the_exposure_at(&mut rt, id, 2.0);
        let bright = brightness(&drawn_as_far_as_it_can_be(&mut rt.state)).expect("drawn");

        with_the_exposure_at(&mut rt, id, -3.0);
        let eng = rt.state.engine.cloned().expect("an engine");
        eng.fail_next_run_with_a_gpu_error();
        let failed = drawn_as_far_as_it_can_be(&mut rt.state);
        assert_eq!(brightness(&failed), None, "not the bright edit's picture");

        with_the_exposure_at(&mut rt, id, 2.0);
        let bright_again = brightness(&drawn_as_far_as_it_can_be(&mut rt.state));
        assert_eq!(bright_again, Some(bright));

        with_the_exposure_at(&mut rt, id, -3.0);
        let dark = brightness(&drawn_as_far_as_it_can_be(&mut rt.state)).expect("drawn");
        assert!(dark < bright, "{dark} vs {bright}");
    }

    #[test]
    fn a_picture_that_failed_is_not_drawn_again_while_its_edit_stays() {
        let mut rt = opened();
        rt.state
            .engine
            .cloned()
            .expect("an engine")
            .fail_next_run_with_a_gpu_error();
        for _ in 0..3 {
            let failed = drawn_as_far_as_it_can_be(&mut rt.state);
            assert_eq!(brightness(&failed), None);
        }
    }
}
