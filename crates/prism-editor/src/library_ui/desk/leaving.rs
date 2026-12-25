use super::*;
use rune::{Curve, Easing, Transition};

const GLIDE_SECS: f32 = 0.22;
const LEAVE_SECS: f32 = 0.18;
const LEAVES_AT_SCALE: f32 = 0.8;

fn glide() -> Curve {
    Curve::tween(GLIDE_SECS, Easing::cubic(0.2, 0.0, 0.0, 1.0))
}

pub(super) fn glides_to_its_place(tile: El, id: PhotoId) -> El {
    tile.animated_changes()
        .matched(format!("desk-photo-{id}"))
        .matched_motion(glide())
        .matched_in_place()
        .transition(Transition::opacity())
        .transition_motion(glide(), glide())
}

#[derive(Default)]
pub(super) struct LeavingTiles {
    tiles: Vec<LeavingTile>,
    drawn: std::cell::Cell<bool>,
}

struct LeavingTile {
    id: PhotoId,
    place: [f32; 4],
    pixels: Pixels,
}

pub(crate) fn fade_out_the_tiles_that_left(s: &mut State) {
    let Some((_, items)) = s.lib.desk.rows.last() else {
        return;
    };
    let still_shown: HashSet<PhotoId> = shown(s).ids().into_iter().collect();
    let in_view = s.lib.thumbs.rows_in_view();
    let mut row_top = -s.lib.desk.grid_scroll_y.get();
    let mut leaving = Vec::new();
    for (at, item) in items.iter().enumerate().take(in_view.end) {
        if let Item::Row { h, tiles } = item
            && in_view.contains(&at)
        {
            let left = tiles.iter().filter(|(id, ..)| !still_shown.contains(id));
            leaving.extend(left.filter_map(|&(id, x, w)| {
                Some(LeavingTile {
                    id,
                    place: [GRID_PAD + x, row_top, w, *h],
                    pixels: s.lib.thumbs.shown(&ThumbKey::Library(id))?,
                })
            }));
        }
        row_top += item.height();
    }
    s.lib.desk.leaving = LeavingTiles {
        tiles: leaving,
        drawn: false.into(),
    };
}

pub(super) fn leaving_tiles(s: &State) -> impl Iterator<Item = El> {
    s.lib.desk.leaving.drawn.set(true);
    s.lib.desk.leaving.tiles.iter().map(|tile| {
        let [x, y, w, h] = tile.place;
        el().key(keys::leaving(tile.id))
            .pin(Some(x), Some(y), None, None)
            .size(w, h)
            .radius(TILE_RADIUS)
            .pixels_fit(&tile.pixels, SurfaceFit::Fill)
            .instant_entrances()
            .transition(Transition::scale(LEAVES_AT_SCALE).combined(Transition::opacity()))
            .transition_motion(Curve::Instant, Curve::tween(LEAVE_SECS, Easing::EASE_OUT))
            .a11y_hidden()
    })
}

pub(super) fn start_fading_the_leaving_tiles(s: &mut State, tx: &mut Tx) -> bool {
    if s.lib.desk.leaving.tiles.is_empty() {
        return false;
    }
    if !s.lib.desk.leaving.drawn.get() {
        tx.wake_after(Duration::ZERO);
        return false;
    }
    s.lib.desk.leaving.tiles.clear();
    tx.animated();
    true
}

pub(crate) mod keys {
    use crate::library::PhotoId;

    pub(crate) fn leaving(id: PhotoId) -> String {
        format!("desk-lib-leaving-{id}")
    }
}
