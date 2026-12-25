#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub(crate) struct Aspect(f32);

impl Aspect {
    pub(crate) const SQUARE: Self = Self(1.0);

    pub(crate) fn width_per_height(width: f32, height: f32) -> Self {
        Self(width / height)
    }

    pub(crate) fn of_ratio(width_per_height: f32) -> Self {
        Self(width_per_height)
    }

    pub(crate) fn of_frame(ImageSize { width, height }: ImageSize) -> Self {
        Self(width as f32 / height.max(1) as f32)
    }

    pub(crate) fn ratio(self) -> f32 {
        self.0
    }

    pub(crate) fn width_at_height(self, height: f32) -> f32 {
        height * self.0
    }

    pub(crate) fn height_at_width(self, width: f32) -> f32 {
        width / self.0
    }

    pub(crate) fn or_square_unless_usable(self) -> Self {
        match self.0.is_finite() && self.0 > 0.0 {
            true => self,
            false => Self::SQUARE,
        }
    }

    pub(crate) fn fitted_in(self, rect: StageRect) -> StageRect {
        StageRect::of_xywh(self.fitted_in_xywh(rect.to_xywh()))
    }

    pub(crate) fn fitted_in_device_px(self, device_px_xywh: [f32; 4]) -> [f32; 4] {
        self.fitted_in_xywh(device_px_xywh)
    }

    fn fitted_in_xywh(self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        if w <= 0.0 || h <= 0.0 {
            return [x, y, 0.0, 0.0];
        }
        let aspect = self.or_square_unless_usable();
        let (fw, fh) = match w / h > aspect.ratio() {
            true => (aspect.width_at_height(h), h),
            false => (w, aspect.height_at_width(w)),
        };
        [x + (w - fw) * 0.5, y + (h - fh) * 0.5, fw, fh]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct StagePt {
    pub(crate) x: f32,
    pub(crate) y: f32,
}

impl StagePt {
    pub(crate) const ORIGIN: Self = Self { x: 0.0, y: 0.0 };

    pub(crate) const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    #[cfg(test)]
    pub(crate) fn of_array([x, y]: [f32; 2]) -> Self {
        Self { x, y }
    }

    pub(crate) fn to_array(self) -> [f32; 2] {
        [self.x, self.y]
    }

    pub(crate) fn length(self) -> f32 {
        self.x.hypot(self.y)
    }

    pub(crate) fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

impl std::ops::Add for StagePt {
    type Output = Self;

    fn add(self, by: Self) -> Self {
        Self {
            x: self.x + by.x,
            y: self.y + by.y,
        }
    }
}

impl std::ops::Sub for StagePt {
    type Output = Self;

    fn sub(self, by: Self) -> Self {
        Self {
            x: self.x - by.x,
            y: self.y - by.y,
        }
    }
}

impl std::ops::Mul<f32> for StagePt {
    type Output = Self;

    fn mul(self, by: f32) -> Self {
        Self {
            x: self.x * by,
            y: self.y * by,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct StageSize {
    pub(crate) width: f32,
    pub(crate) height: f32,
}

impl StageSize {
    pub(crate) const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }

    pub(crate) fn to_array(self) -> [f32; 2] {
        [self.width, self.height]
    }

    pub(crate) fn centre(self) -> StagePt {
        StagePt::new(self.width * 0.5, self.height * 0.5)
    }

    pub(crate) fn is_empty(self) -> bool {
        !(self.width > 0.0 && self.height > 0.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct StageRect {
    pub(crate) origin: StagePt,
    pub(crate) size: StageSize,
}

impl StageRect {
    pub(crate) const fn new(origin: StagePt, size: StageSize) -> Self {
        Self { origin, size }
    }

    pub(crate) const fn of_size(size: StageSize) -> Self {
        Self {
            origin: StagePt::ORIGIN,
            size,
        }
    }

    pub(crate) const fn of_xywh([x, y, width, height]: [f32; 4]) -> Self {
        Self {
            origin: StagePt::new(x, y),
            size: StageSize::new(width, height),
        }
    }

    pub(crate) fn to_xywh(self) -> [f32; 4] {
        [
            self.origin.x,
            self.origin.y,
            self.size.width,
            self.size.height,
        ]
    }

    pub(crate) fn right(self) -> f32 {
        self.origin.x + self.size.width
    }

    pub(crate) fn bottom(self) -> f32 {
        self.origin.y + self.size.height
    }

    pub(crate) fn centre(self) -> StagePt {
        self.origin + self.size.centre()
    }

    pub(crate) fn contains(self, p: StagePt) -> bool {
        (self.origin.x..=self.right()).contains(&p.x)
            && (self.origin.y..=self.bottom()).contains(&p.y)
    }

    pub(crate) fn at_uv(self, uv: UvPt) -> StagePt {
        StagePt::new(
            self.origin.x + uv.u * self.size.width,
            self.origin.y + uv.v * self.size.height,
        )
    }

    pub(crate) fn scaled(self, by: f32) -> Self {
        Self::of_xywh(self.to_xywh().map(|v| v * by))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct StageInsets {
    pub(crate) top: f32,
    pub(crate) right: f32,
    pub(crate) bottom: f32,
    pub(crate) left: f32,
}

impl StageInsets {
    pub(crate) const NONE: Self = Self {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };

    pub(crate) fn to_array(self) -> [f32; 4] {
        [self.top, self.right, self.bottom, self.left]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct StageChrome {
    pub(crate) above: f32,
    pub(crate) below: f32,
}

impl StageChrome {
    pub(crate) const NONE: Self = Self {
        above: 0.0,
        below: 0.0,
    };

    pub(crate) const fn new(above: f32, below: f32) -> Self {
        Self { above, below }
    }

    pub(crate) fn to_array(self) -> [f32; 2] {
        [self.above, self.below]
    }

    pub(crate) fn of_array([above, below]: [f32; 2]) -> Self {
        Self { above, below }
    }
}

impl StagePt {
    pub(crate) fn at_drag(d: &rune::Drag) -> Self {
        Self { x: d.x, y: d.y }
    }

    pub(crate) fn start_of_drag(d: &rune::Drag) -> Self {
        Self {
            x: d.start_x,
            y: d.start_y,
        }
    }

    pub(crate) fn travel_of_drag(d: &rune::Drag) -> Self {
        Self { x: d.dx, y: d.dy }
    }
}

impl StageSize {
    pub(crate) fn of_dragged(d: &rune::Drag) -> Self {
        Self {
            width: d.w,
            height: d.h,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct ImageSize {
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl ImageSize {
    pub(crate) const EMPTY: Self = Self {
        width: 0,
        height: 0,
    };

    pub(crate) const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    #[cfg(test)]
    pub(crate) fn of_pair((width, height): (u32, u32)) -> Self {
        Self { width, height }
    }

    pub(crate) fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub(crate) fn at_scale(self, scale: f32) -> UnroundedSize {
        UnroundedSize {
            width: self.width as f32 * scale,
            height: self.height as f32 * scale,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UnroundedSize {
    pub(crate) width: f32,
    pub(crate) height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CoveredShare {
    pub(crate) of_width: f32,
    pub(crate) of_height: f32,
}

impl CoveredShare {
    pub(crate) const ALL: Self = Self {
        of_width: 1.0,
        of_height: 1.0,
    };

    pub(crate) fn by_whole_pixels(pixels: ImageSize, place: UnroundedSize) -> Self {
        if pixels.is_empty() || !(place.width > 0.0 && place.height > 0.0) {
            return Self::ALL;
        }
        Self {
            of_width: pixels.width as f32 / place.width,
            of_height: pixels.height as f32 / place.height,
        }
    }

    pub(crate) fn aspect_of_the_place_covered_by(self, pixels: ImageSize) -> Aspect {
        Aspect::width_per_height(
            pixels.width as f32 / self.of_width,
            pixels.height.max(1) as f32 / self.of_height,
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct UvPt {
    pub(crate) u: f32,
    pub(crate) v: f32,
}

impl UvPt {
    pub(crate) const fn new(u: f32, v: f32) -> Self {
        Self { u, v }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UvRect {
    pub(crate) u0: f32,
    pub(crate) v0: f32,
    pub(crate) u1: f32,
    pub(crate) v1: f32,
}

impl UvRect {
    pub(crate) const WHOLE: Self = Self {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
    };

    pub(crate) fn part_of_device_px(self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        [
            x + self.u0 * w,
            y + self.v0 * h,
            (self.u1 - self.u0) * w,
            (self.v1 - self.v0) * h,
        ]
    }

    pub(crate) const fn new(u0: f32, v0: f32, u1: f32, v1: f32) -> Self {
        Self { u0, v0, u1, v1 }
    }

    pub(crate) fn overlaps(self, other: Self) -> bool {
        self.u0 < other.u1 && other.u0 < self.u1 && self.v0 < other.v1 && other.v0 < self.v1
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ConvexUvQuad {
    clockwise_from_top_left: [UvPt; 4],
}

impl ConvexUvQuad {
    pub(crate) const WHOLE: Self = Self::of_corners([
        UvPt::new(0.0, 0.0),
        UvPt::new(1.0, 0.0),
        UvPt::new(1.0, 1.0),
        UvPt::new(0.0, 1.0),
    ]);

    pub(crate) const fn of_corners(clockwise_from_top_left: [UvPt; 4]) -> Self {
        Self {
            clockwise_from_top_left,
        }
    }

    pub(crate) fn projected(self, at: UvPt) -> UvPt {
        let [tl, tr, br, bl] = self.clockwise_from_top_left.map(|c| [c.u, c.v]);
        let minus = |a: [f32; 2], b: [f32; 2]| [a[0] - b[0], a[1] - b[1]];
        let cross = |a: [f32; 2], b: [f32; 2]| a[0] * b[1] - a[1] * b[0];
        let (right, bottom) = (minus(tr, br), minus(bl, br));
        let skew = minus(minus(tl, tr), minus(bl, br));
        let area = cross(right, bottom);
        let vanishing = [cross(skew, bottom) / area, cross(right, skew) / area];
        let depth = 1.0 + vanishing[0] * at.u + vanishing[1] * at.v;
        let (along_u, along_v) = (minus(tr, tl), minus(bl, tl));
        let [u, v] = [0, 1].map(|axis| {
            let moved = along_u[axis] * (1.0 + vanishing[0]) * at.u
                + along_v[axis] * (1.0 + vanishing[1]) * at.v;
            tl[axis] + moved / depth
        });
        UvPt::new(u, v)
    }
}

#[cfg(test)]
mod tests;
