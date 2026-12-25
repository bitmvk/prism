use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameExtent {
    pub pt: [f32; 2],
}

impl FrameExtent {
    pub fn px(&self, long_edge: f32, scale: ReadScale) -> Size {
        let f = |v: f32| ((v * long_edge * scale.get()).round() as u32).max(1);
        Size::new(f(self.pt[0]), f(self.pt[1]))
    }
    pub fn rect(&self) -> Rect {
        Rect::from_size(self.pt[0], self.pt[1])
    }
}

pub(crate) fn sees_captured_frame(def: &crate::tool::Tool) -> bool {
    def.input == crate::tool::InputKind::Mosaic || matches!(def.kind, ToolKind::Demosaic(_))
}

pub(crate) fn source_frame(size: Size) -> FrameExtent {
    let l = size.long_edge() as f32;
    FrameExtent {
        pt: [size.w as f32 / l, size.h as f32 / l],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub(super) fn floor_to(v: i32, a: i32) -> i32 {
    v.div_euclid(a) * a
}

pub(super) fn ceil_to(v: i32, a: i32) -> i32 {
    -(-v).div_euclid(a) * a
}

impl Region {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub(crate) fn covering(view: Rect, long_edge: f32, scale: ReadScale) -> Self {
        let size = FrameExtent {
            pt: [view.width(), view.height()],
        }
        .px(long_edge, scale);
        let origin = |v: f32| (v * long_edge * scale.get()).round() as i32;
        Self::new(
            origin(view.min.x),
            origin(view.min.y),
            size.w as i32,
            size.h as i32,
        )
    }
    pub(super) fn from_bounds(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }
    pub(super) fn x1(&self) -> i32 {
        self.x + self.w
    }
    pub(super) fn y1(&self) -> i32 {
        self.y + self.h
    }
    pub fn size(&self) -> Size {
        Size::new(self.w.max(1) as u32, self.h.max(1) as u32)
    }
    pub fn origin(&self) -> [i32; 2] {
        [self.x, self.y]
    }
    pub(super) fn expand(self, m: i32) -> Self {
        Self::from_bounds(self.x - m, self.y - m, self.x1() + m, self.y1() + m)
    }
    pub(super) fn reaching(self, reach: crate::tool::ReachPx) -> Self {
        let (x, y) = (reach.x as i32, reach.y as i32);
        Self::from_bounds(self.x - x, self.y - y, self.x1() + x, self.y1() + y)
    }
    pub(super) fn union(self, o: Self) -> Self {
        Self::from_bounds(
            self.x.min(o.x),
            self.y.min(o.y),
            self.x1().max(o.x1()),
            self.y1().max(o.y1()),
        )
    }
    pub fn intersect(self, o: Self) -> Self {
        Self::from_bounds(
            self.x.max(o.x),
            self.y.max(o.y),
            self.x1().min(o.x1()),
            self.y1().min(o.y1()),
        )
    }
    fn align(self) -> Self {
        Self::from_bounds(
            floor_to(self.x, ALIGN),
            floor_to(self.y, ALIGN),
            ceil_to(self.x1(), ALIGN),
            ceil_to(self.y1(), ALIGN),
        )
    }
    pub(super) fn fit(self, bound: Self) -> Self {
        let r = self.align().intersect(bound);
        if r.w > 0 && r.h > 0 {
            r
        } else {
            Region::new(bound.x, bound.y, ALIGN, ALIGN)
        }
    }
    pub(super) fn texels(&self) -> u64 {
        self.w.max(0) as u64 * self.h.max(0) as u64
    }
    pub(super) fn is_worth_cropping_to(self, part: Self) -> bool {
        const PERCENT_OF_THE_PART_A_CROP_MUST_SAVE: u64 = 50;
        let saved = self.texels().saturating_sub(part.texels());
        self.intersect(part) == part
            && !part.is_empty()
            && saved * 100 >= part.texels() * PERCENT_OF_THE_PART_A_CROP_MUST_SAVE
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

pub(crate) fn padded(px: Size) -> Region {
    Region::new(
        0,
        0,
        ceil_to(px.w as i32, ALIGN),
        ceil_to(px.h as i32, ALIGN),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crop_is_worth_it_only_when_it_drops_half_of_what_stays_and_stays_inside() {
        let part = Region::new(64, 64, 256, 256);
        assert!(part.expand(64).is_worth_cropping_to(part));
        assert!(!part.expand(16).is_worth_cropping_to(part));
        assert!(!part.is_worth_cropping_to(part));
        let partly_outside = Region::new(0, 0, 512, 128);
        assert!(!partly_outside.is_worth_cropping_to(part));
        let nothing = Region::new(64, 64, 0, 0);
        assert!(!part.is_worth_cropping_to(nothing));
    }
}
