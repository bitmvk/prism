use crate::STACK_ROW_PITCH;
use prism_core::edit::InstanceId;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Cross {
    Into { mask: InstanceId, at: usize },
    Out { at: usize },
    Refused { mask: InstanceId },
}

#[derive(Clone, Debug)]
pub(crate) struct Group {
    pub(crate) id: InstanceId,
    pub(crate) mask: bool,
    pub(crate) subs: Vec<Sub>,
    pub(crate) movable: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Sub {
    pub(crate) id: InstanceId,
    pub(crate) movable: bool,
    pub(crate) rows: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct Model {
    pub(crate) groups: Vec<Group>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct At {
    group: usize,
    sub: Option<usize>,
}

impl Group {
    fn rows(&self) -> usize {
        1 + self.subs.iter().map(|s| s.rows).sum::<usize>()
    }
}

impl Model {
    fn head(&self, g: usize) -> usize {
        self.groups[..g].iter().map(Group::rows).sum()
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

    fn first_row(&self, at: At) -> usize {
        let subs = &self.groups[at.group].subs;
        let above = |i: usize| 1 + subs[..i].iter().map(|s| s.rows).sum::<usize>();
        self.head(at.group) + at.sub.map_or(0, above)
    }

    fn rows(&self, at: At) -> usize {
        let group = &self.groups[at.group];
        at.sub.map_or_else(|| group.rows(), |i| group.subs[i].rows)
    }

    fn movable(&self, at: At) -> bool {
        let g = &self.groups[at.group];
        at.sub.map_or(g.movable, |i| g.subs[i].movable)
    }

    fn region(&self, g: usize) -> [f32; 2] {
        let head = self.head(g);
        [
            (head as f32 + 0.5) * STACK_ROW_PITCH,
            (head + self.groups[g].rows()) as f32 * STACK_ROW_PITCH,
        ]
    }

    pub(crate) fn cross(&self, id: InstanceId, dy: f32) -> Option<Cross> {
        let at = self.find(id)?;
        let c = (self.first_row(at) as f32 + 0.5) * STACK_ROW_PITCH + dy;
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
            let middle = |k: usize| {
                let sub = At {
                    group: g,
                    sub: Some(k),
                };
                self.first_row(sub) as f32 + self.rows(sub) as f32 * 0.5
            };
            let at = (0..self.groups[g].subs.len())
                .filter(|&k| middle(k) * STACK_ROW_PITCH < c)
                .count();
            return Some(Cross::Into { mask, at });
        }
        at.sub?;
        let at = (0..self.groups.len())
            .filter(|&g| c > (self.head(g) as f32 + 0.5) * STACK_ROW_PITCH)
            .count();
        Some(Cross::Out { at })
    }

    fn without(&self, dragged: At) -> Self {
        let mut left = self.clone();
        match dragged.sub {
            Some(i) => drop(left.groups[dragged.group].subs.remove(i)),
            None => drop(left.groups.remove(dragged.group)),
        }
        left
    }

    fn landing_row(&self, cross: Cross) -> Option<usize> {
        let (group, sub) = match cross {
            Cross::Refused { .. } => return None,
            Cross::Out { at } => return Some(self.head(at.min(self.groups.len()))),
            Cross::Into { mask, at } => (self.find(mask)?.group, at),
        };
        let above = &self.groups[group].subs[..sub.min(self.groups[group].subs.len())];
        Some(self.head(group) + 1 + above.iter().map(|s| s.rows).sum::<usize>())
    }

    pub(crate) fn shift(&self, id: InstanceId, dragged: InstanceId, cross: Cross) -> f32 {
        let (Some(at), Some(from)) = (self.find(id), self.find(dragged)) else {
            return 0.0;
        };
        let left = self.without(from);
        let (Some(among_the_rest), Some(to)) = (left.find(id), left.landing_row(cross)) else {
            return 0.0;
        };
        let row = left.first_row(among_the_rest);
        let new = row + if row >= to { self.rows(from) } else { 0 };
        (new as f32 - self.first_row(at) as f32) * STACK_ROW_PITCH
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> InstanceId {
        InstanceId::for_test(n)
    }

    fn tool1_mask2_holding_3_4_geometry5_empty_mask6() -> Model {
        let g = |n, mask, subs: Vec<u64>, movable| Group {
            id: id(n),
            mask,
            subs: subs
                .into_iter()
                .map(|n| Sub {
                    id: id(n),
                    movable: true,
                    rows: 1,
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
        let m = tool1_mask2_holding_3_4_geometry5_empty_mask6();
        assert_eq!(
            m.cross(id(1), P * 1.2),
            Some(Cross::Into { mask: id(2), at: 0 }),
            "tool 1 over the lower half of mask 2's row lands on top of its adjustments"
        );
        assert_eq!(
            m.cross(id(1), P * 2.7),
            Some(Cross::Into { mask: id(2), at: 1 }),
            "over adjustment 4's upper half it lands after 3"
        );
        assert_eq!(
            m.cross(id(1), P * 0.3),
            None,
            "over the upper half of mask 2's row it moves within the stack"
        );
        assert_eq!(
            m.cross(id(1), P * 5.0),
            Some(Cross::Into { mask: id(6), at: 0 }),
            "the empty mask 6 takes it"
        );
    }

    #[test]
    fn a_masks_adjustment_dragged_out_of_it_goes_to_the_stack() {
        let m = tool1_mask2_holding_3_4_geometry5_empty_mask6();
        assert_eq!(
            m.cross(id(3), P * 0.9),
            None,
            "within its own mask it reorders"
        );
        assert_eq!(
            m.cross(id(3), -P * 1.6),
            Some(Cross::Out { at: 1 }),
            "above its mask's row it lands between tool 1 and mask 2"
        );
        assert_eq!(
            m.cross(id(4), P * 1.8),
            Some(Cross::Out { at: 3 }),
            "below its mask, over geometry 5's lower half, it lands after 5"
        );
        assert_eq!(
            m.cross(id(4), P * 2.0),
            Some(Cross::Into { mask: id(6), at: 0 }),
            "it goes into the other mask"
        );
    }

    #[test]
    fn rows_that_cant_go_inside_a_mask_are_refused_there() {
        let m = tool1_mask2_holding_3_4_geometry5_empty_mask6();
        assert_eq!(
            m.cross(id(5), -P * 2.0),
            Some(Cross::Refused { mask: id(2) })
        );
        assert_eq!(
            m.cross(id(6), -P * 3.0),
            Some(Cross::Refused { mask: id(2) })
        );
        assert_eq!(
            m.cross(id(5), P * 0.2),
            None,
            "elsewhere they reorder as before"
        );
    }

    #[test]
    fn a_frame_changing_adjustment_of_an_old_edit_is_refused_by_another_mask_but_may_leave() {
        let mut m = tool1_mask2_holding_3_4_geometry5_empty_mask6();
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
        let m = tool1_mask2_holding_3_4_geometry5_empty_mask6();
        let into = Cross::Into { mask: id(2), at: 0 };
        assert_eq!(
            m.shift(id(2), id(1), into),
            -P,
            "tool 1 into mask 2's top: mask 2's row moves up into its gap"
        );
        assert_eq!(m.shift(id(3), id(1), into), 0.0);
        assert_eq!(m.shift(id(5), id(1), into), 0.0);
        let out = Cross::Out { at: 1 };
        assert_eq!(m.shift(id(1), id(3), out), 0.0);
        assert_eq!(
            m.shift(id(2), id(3), out),
            P,
            "adjustment 3 out above mask 2: mask 2 moves down"
        );
        assert_eq!(m.shift(id(4), id(3), out), 0.0, "4 closes 3's gap");
        assert_eq!(m.shift(id(5), id(3), out), 0.0);
        let out_at_bottom = Cross::Out { at: 4 };
        assert_eq!(m.shift(id(4), id(3), out_at_bottom), -P);
        assert_eq!(m.shift(id(6), id(3), out_at_bottom), -P);
        assert_eq!(m.shift(id(1), id(3), Cross::Refused { mask: id(2) }), 0.0);
    }

    #[test]
    fn a_mask_inside_a_preset_counts_all_its_rows() {
        let mut m = tool1_mask2_holding_3_4_geometry5_empty_mask6();
        m.groups[1].subs[0].rows = 3;
        assert_eq!(
            m.cross(id(1), P * 3.7),
            Some(Cross::Into { mask: id(2), at: 1 }),
            "past the middle of 3's three rows it lands below them"
        );
        assert_eq!(
            m.cross(id(1), P * 3.0),
            Some(Cross::Into { mask: id(2), at: 0 }),
            "above their middle it lands on top"
        );
        let out = Cross::Out { at: 1 };
        assert_eq!(
            m.shift(id(2), id(3), out),
            P * 3.0,
            "3 takes its rows along"
        );
        assert_eq!(m.shift(id(4), id(3), out), 0.0);
        assert_eq!(m.shift(id(5), id(4), Cross::Out { at: 0 }), 0.0);
        assert_eq!(m.shift(id(1), id(4), Cross::Out { at: 0 }), P);
    }
}
