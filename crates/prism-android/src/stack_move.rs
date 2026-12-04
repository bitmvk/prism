//! Moving adjustments between the photo's stack and its masks in the stack panel, by drag.
//! The panel lists the stack top (last applied) to bottom, each mask's adjustments indented
//! under its row, all rows one [`STACK_ROW_PITCH`] apart. A dragged adjustment held over a
//! mask's row or its adjustments lands inside that mask; a mask's entry dragged out of its rows
//! lands in the panel's own list. Only adjustments go into a mask: RAW, geometry and masks held
//! over one are refused there (any entry may leave a mask; the move is validated as it lands).

use crate::STACK_ROW_PITCH;
use prism_core::edit::InstanceId;

/// Where a dragged row lands other than in its own list ([`crate::StackDrag::cross`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Cross {
    /// Inside `mask`, `at` rows from the top of its adjustments (as they show without the
    /// dragged row).
    Into { mask: InstanceId, at: usize },
    /// In the panel's own list, `at` rows (top-level entries) from its top, without the
    /// dragged row.
    Out { at: usize },
    /// Held over `mask`, which can't take it: it goes back where it was.
    Refused { mask: InstanceId },
}

/// One top-level row of the stack panel, top to bottom.
#[derive(Clone, Debug)]
pub(crate) struct Group {
    pub(crate) id: InstanceId,
    /// It is a mask, listing `subs` under it (top to bottom).
    pub(crate) mask: bool,
    pub(crate) subs: Vec<Sub>,
    /// It may go inside a mask: an adjustment (a tool that leaves the frame alone).
    pub(crate) movable: bool,
}

/// An entry of a mask, listed under its row.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sub {
    pub(crate) id: InstanceId,
    /// It may go inside another mask ([`Group::movable`]).
    pub(crate) movable: bool,
}

/// The stack panel's rows, for working out where a drag lands.
#[derive(Clone, Debug)]
pub(crate) struct Model {
    pub(crate) groups: Vec<Group>,
}

/// Where a row is in the panel: the top-level row `group`, or `sub` under it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct At {
    group: usize,
    sub: Option<usize>,
}

impl Model {
    /// The flat row index (counting every row, top to bottom) of group `g`'s own row.
    fn head(&self, g: usize) -> usize {
        self.groups[..g].iter().map(|x| 1 + x.subs.len()).sum()
    }

    fn find(&self, id: InstanceId) -> Option<At> {
        self.groups.iter().enumerate().find_map(|(g, x)| {
            if x.id == id {
                return Some(At {
                    group: g,
                    sub: None,
                });
            }
            let i = x.subs.iter().position(|s| s.id == id)?;
            Some(At {
                group: g,
                sub: Some(i),
            })
        })
    }

    /// Whether the row at `at` may go inside a mask.
    fn movable(&self, at: At) -> bool {
        let g = &self.groups[at.group];
        at.sub.map_or(g.movable, |i| g.subs[i].movable)
    }

    /// The span `[top, bottom]` of mask group `g` that takes a row held there: from the middle
    /// of its own row to the bottom of its last adjustment.
    fn region(&self, g: usize) -> [f32; 2] {
        let head = self.head(g) as f32;
        let n = self.groups[g].subs.len() as f32;
        [
            (head + 0.5) * STACK_ROW_PITCH,
            (head + 1.0 + n) * STACK_ROW_PITCH,
        ]
    }

    /// Where row `id`, dragged `dy` points, lands outside its own list, or `None` for a move
    /// within it (or none). The row's middle decides: over another mask's region it goes inside
    /// (or is refused there); a mask's entry held outside that mask's region goes to the
    /// panel's list, below every top-level row whose middle it passed.
    pub(crate) fn cross(&self, id: InstanceId, dy: f32) -> Option<Cross> {
        let at = self.find(id)?;
        let row = self.head(at.group) + at.sub.map_or(0, |i| i + 1);
        let c = (row as f32 + 0.5) * STACK_ROW_PITCH + dy;
        let inside = |g: usize| {
            let [top, bottom] = self.region(g);
            self.groups[g].mask && c >= top && c <= bottom
        };
        if at.sub.is_some() && inside(at.group) {
            return None;
        }
        for g in (0..self.groups.len()).filter(|&g| g != at.group) {
            if !inside(g) {
                continue;
            }
            let mask = self.groups[g].id;
            if !self.movable(at) {
                return Some(Cross::Refused { mask });
            }
            let head = self.head(g);
            let at = (0..self.groups[g].subs.len())
                .filter(|k| (head as f32 + 1.5 + *k as f32) * STACK_ROW_PITCH < c)
                .count();
            return Some(Cross::Into { mask, at });
        }
        at.sub?;
        let at = (0..self.groups.len())
            .filter(|&g| c > (self.head(g) as f32 + 0.5) * STACK_ROW_PITCH)
            .count();
        Some(Cross::Out { at })
    }

    /// How far row `id` (not the dragged one) moves down (in points) to make room while row
    /// `dragged` is held at `cross`: up past the gap the dragged row left, down past where it
    /// lands. Measured from the panel, so a mask's adjustment's own shift includes its mask's.
    pub(crate) fn shift(&self, id: InstanceId, dragged: InstanceId, cross: Cross) -> f32 {
        let (Some(at), Some(from)) = (self.find(id), self.find(dragged)) else {
            return 0.0;
        };
        let flat = |a: At| self.head(a.group) + a.sub.map_or(0, |i| i + 1);
        let (k, f) = (flat(at), flat(from));
        let reduced = |k: usize| k - usize::from(k > f);
        // Where the dragged row lands, among the rows without it.
        let to = match cross {
            Cross::Refused { .. } => return 0.0,
            Cross::Into { mask, at } => match self.find(mask) {
                Some(m) => reduced(self.head(m.group)) + 1 + at,
                None => return 0.0,
            },
            Cross::Out { at } => match self.groups.get(at) {
                Some(_) => reduced(self.head(at)),
                None => {
                    reduced(self.head(self.groups.len() - 1))
                        + 1
                        + self.groups.last().map_or(0, |g| g.subs.len())
                }
            },
        };
        let k2 = reduced(k);
        let new = k2 + usize::from(k2 >= to);
        (new as f32 - k as f32) * STACK_ROW_PITCH
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> InstanceId {
        InstanceId(n)
    }

    /// Top to bottom: tool 1, mask 2 (adjustments 3, 4), geometry 5, mask 6 (none).
    fn model() -> Model {
        let g = |n, mask, subs: Vec<u64>, movable| Group {
            id: id(n),
            mask,
            subs: subs
                .into_iter()
                .map(|n| Sub {
                    id: id(n),
                    movable: true,
                })
                .collect(),
            movable,
        };
        Model {
            groups: vec![
                g(1, false, vec![], true),
                g(2, true, vec![3, 4], false),
                g(5, false, vec![], false),
                g(6, true, vec![], false),
            ],
        }
    }

    const P: f32 = STACK_ROW_PITCH;

    #[test]
    fn an_adjustment_held_over_a_mask_goes_inside_it() {
        let m = model();
        // Tool 1 over mask 2's row (its lower half): the top of its adjustments.
        assert_eq!(
            m.cross(id(1), P * 1.2),
            Some(Cross::Into { mask: id(2), at: 0 })
        );
        // Over adjustment 4's upper half: after 3.
        assert_eq!(
            m.cross(id(1), P * 2.7),
            Some(Cross::Into { mask: id(2), at: 1 })
        );
        // Over the upper half of mask 2's row: a move within the stack.
        assert_eq!(m.cross(id(1), P * 0.3), None);
        // Over the empty mask 6.
        assert_eq!(
            m.cross(id(1), P * 5.0),
            Some(Cross::Into { mask: id(6), at: 0 })
        );
    }

    #[test]
    fn a_masks_adjustment_dragged_out_of_it_goes_to_the_stack() {
        let m = model();
        // Within its own mask: a reorder.
        assert_eq!(m.cross(id(3), P * 0.9), None);
        // Above its mask's row: between tool 1 and mask 2.
        assert_eq!(m.cross(id(3), -P * 1.6), Some(Cross::Out { at: 1 }));
        // Below its mask, over geometry 5's lower half: after it.
        assert_eq!(m.cross(id(4), P * 1.8), Some(Cross::Out { at: 3 }));
        // Into the other mask.
        assert_eq!(
            m.cross(id(4), P * 2.0),
            Some(Cross::Into { mask: id(6), at: 0 })
        );
    }

    #[test]
    fn rows_that_cant_go_inside_a_mask_are_refused_there() {
        let m = model();
        assert_eq!(
            m.cross(id(5), -P * 2.0),
            Some(Cross::Refused { mask: id(2) })
        );
        assert_eq!(
            m.cross(id(6), -P * 3.0),
            Some(Cross::Refused { mask: id(2) })
        );
        // Elsewhere they reorder as before.
        assert_eq!(m.cross(id(5), P * 0.2), None);
    }

    #[test]
    fn a_masks_entry_that_cant_go_inside_a_mask_is_refused_by_another_but_may_leave() {
        let mut m = model();
        // Adjustment 4 of mask 2 changes the frame (an old edit).
        m.groups[1].subs[1].movable = false;
        assert_eq!(
            m.cross(id(4), P * 2.0),
            Some(Cross::Refused { mask: id(6) })
        );
        assert_eq!(m.cross(id(4), P * 1.8), Some(Cross::Out { at: 3 }));
        assert_eq!(m.cross(id(4), -P * 0.9), None);
    }

    #[test]
    fn rows_make_room_where_the_dragged_one_lands() {
        let m = model();
        // Tool 1 into mask 2 at the top: mask 2's row moves up into its gap; the rest stay.
        let into = Cross::Into { mask: id(2), at: 0 };
        assert_eq!(m.shift(id(2), id(1), into), -P);
        assert_eq!(m.shift(id(3), id(1), into), 0.0);
        assert_eq!(m.shift(id(5), id(1), into), 0.0);
        // Adjustment 3 out above mask 2: mask 2 moves down, 4 closes 3's gap.
        let out = Cross::Out { at: 1 };
        assert_eq!(m.shift(id(1), id(3), out), 0.0);
        assert_eq!(m.shift(id(2), id(3), out), P);
        assert_eq!(m.shift(id(4), id(3), out), 0.0);
        assert_eq!(m.shift(id(5), id(3), out), 0.0);
        // Out at the very bottom.
        let out = Cross::Out { at: 4 };
        assert_eq!(m.shift(id(4), id(3), out), -P);
        assert_eq!(m.shift(id(6), id(3), out), -P);
        assert_eq!(m.shift(id(1), id(3), Cross::Refused { mask: id(2) }), 0.0);
    }
}
