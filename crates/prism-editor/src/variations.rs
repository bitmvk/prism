use crate::jobs::{AppWake, Jobs};
use crate::library_batch::render_small;
use crate::media::Thumb;
use crate::needs::Needs;
use crate::session::SessionId;
use crate::state::EngineEpoch;
use crate::{State, guard};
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

struct Kept {
    pixels: Pixels,
    made_from: Option<MadeFrom>,
    failed_from: Option<MadeFrom>,
    last_asked: u64,
}

#[derive(Default)]
struct Asked {
    since_the_view_build: Vec<(Tile, Variation)>,
    turn: u64,
}

pub(crate) struct Variations {
    jobs: Jobs<Tile, Thumb>,
    rendering: Option<(Tile, MadeFrom)>,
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

    fn the_record_it_varies(&self, s: &State) -> Option<Arc<EditRecord>> {
        let eng = s.engine.get()?;
        match self {
            Self::Lut { instance, .. } => s.session.doc.snapshot_with(*instance, eng.registry()),
            Self::WithALutOnTop(_) | Self::Preset(_) | Self::Snapshot(_) | Self::TheEditItself => {
                s.session.doc.snapshot()
            }
        }
    }

    fn the_rest_of_the_edit(&self, s: &State, rec: &EditRecord) -> Option<u64> {
        let eng = s.engine.get()?;
        let mut rest = rec.clone();
        match self {
            Self::Lut { instance, path, .. } => {
                rest.edit(eng.registry(), |rec| {
                    crate::params::choose_in_record(
                        eng,
                        rec,
                        *instance,
                        path,
                        ParamValue::Lut3d(None),
                    )
                })
                .ok()?;
            }
            Self::Preset(_) => {
                let at = crate::presets::position_in(rest.stack());
                rest.edit(eng.registry(), |rec| crate::presets::replace_in(rec, None));
                let the_rest = (&rest.source().id, &rest.raw(), rest.stack(), at);
                return Some(the_rest.content_hash());
            }
            Self::Snapshot(id) => {
                let then = rest.snapshot(*id)?;
                let raw = then.raw();
                return Some((&rest.source().id, &raw, then.stack()).content_hash());
            }
            Self::WithALutOnTop(_) | Self::TheEditItself => {}
        }
        Some((&rest.source().id, &rest.raw(), rest.stack()).content_hash())
    }

    fn applied_to(
        self,
        eng: &prism_core::Engine,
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
                let picked = match (preset, dirs.presets.as_deref()) {
                    (Some(id), Some(dir)) => Some((crate::presets::read(eng, dir, &id)?, id)),
                    (Some(_), None) => return Err("there is no app storage".into()),
                    (None, _) => None,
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
    eng: &prism_core::Engine,
    rec: &mut EditRecord,
    luts_dir: Option<&Path>,
    find: impl FnOnce(&mut RecordEdit<'_>) -> (InstanceId, ParamPath),
    lut: Option<Lut3d>,
) -> Result<(), String> {
    let missing = lut
        .as_ref()
        .map(|l| &l.samples)
        .filter(|samples| rec.blobs().iter().all(|(held, _)| held != *samples));
    let samples = match (missing, luts_dir) {
        (Some(samples), Some(dir)) => Some(crate::luts::LUT_FILE.read(dir, samples)?),
        _ => None,
    };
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
            rendering: None,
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
                made_from: None,
                failed_from: None,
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
        let mut landed = false;
        for (tile, thumb) in self.jobs.take_done() {
            let made_from = self
                .rendering
                .take_if(|(rendering, _)| *rendering == tile)
                .map(|(_, made_from)| made_from);
            let mut kept = self.kept.borrow_mut();
            let Some(entry) = kept.get_mut(&tile) else {
                continue;
            };
            match thumb {
                Ok(t) => {
                    entry.pixels.set(t.width, t.height, t.rgba);
                    entry.made_from = made_from;
                    landed = true;
                }
                Err(why) => {
                    eprintln!("prism: a small preview can't be drawn: {why}");
                    entry.failed_from = made_from;
                }
            }
        }
        landed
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

fn next(s: &State) -> Option<Next> {
    let epoch = s.engine.with_epoch()?.epoch;
    let asked = s.variations.asked.borrow();
    let kept = s.variations.kept.borrow();
    let mut the_rest: Option<(Variation, Arc<EditRecord>, u64)> = None;
    for (tile, variation) in &asked.since_the_view_build {
        let known = the_rest
            .as_ref()
            .filter(|(of, ..)| of.varies_the_same_part_as(variation));
        let (rec, the_rest_of_the_edit) = match known {
            Some((_, rec, hash)) => (rec.clone(), *hash),
            None => {
                let rec = variation.the_record_it_varies(s)?;
                let hash = variation.the_rest_of_the_edit(s, &rec)?;
                the_rest = Some((variation.clone(), rec.clone(), hash));
                (rec, hash)
            }
        };
        let made_from = MadeFrom {
            the_rest_of_the_edit,
            epoch,
        };
        let entry = kept.get(tile)?;
        if entry.made_from != Some(made_from) && entry.failed_from != Some(made_from) {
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
    let (Some(eng), Some(next)) = (s.engine.cloned(), next(s)) else {
        return;
    };
    let dirs = ShelfDirs {
        luts: s.luts.dir().map(Path::to_path_buf),
        presets: s.presets.dir().map(Path::to_path_buf),
    };
    s.variations.rendering = Some((next.tile, next.made_from));
    s.variations.jobs.push_back(
        next.tile,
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
