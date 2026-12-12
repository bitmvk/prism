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

    pub(crate) fn fitted_in(self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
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

    pub(crate) fn of_array([x, y]: [f32; 2]) -> Self {
        Self { x, y }
    }

    pub(crate) fn length(self) -> f32 {
        self.x.hypot(self.y)
    }
}

impl std::ops::Add for StagePt {
    type Output = Self;

    fn add(self, by: Self) -> Self {
        Self { x: self.x + by.x, y: self.y + by.y }
    }
}

impl std::ops::Sub for StagePt {
    type Output = Self;

    fn sub(self, by: Self) -> Self {
        Self { x: self.x - by.x, y: self.y - by.y }
    }
}

impl std::ops::Mul<f32> for StagePt {
    type Output = Self;

    fn mul(self, by: f32) -> Self {
        Self { x: self.x * by, y: self.y * by }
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
        self.width <= 0.0 || self.height <= 0.0
    }
}

impl StagePt {
    pub(crate) fn at_drag(d: &rune::Drag) -> Self {
        Self { x: d.x, y: d.y }
    }

    pub(crate) fn start_of_drag(d: &rune::Drag) -> Self {
        Self { x: d.start_x, y: d.start_y }
    }

    pub(crate) fn travel_of_drag(d: &rune::Drag) -> Self {
        Self { x: d.dx, y: d.dy }
    }
}

impl StageSize {
    pub(crate) fn of_dragged(d: &rune::Drag) -> Self {
        Self { width: d.w, height: d.h }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct ImageSize {
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl ImageSize {
    pub(crate) const EMPTY: Self = Self { width: 0, height: 0 };

    pub(crate) const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub(crate) fn of_pair((width, height): (u32, u32)) -> Self {
        Self { width, height }
    }

    pub(crate) fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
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
    pub(crate) const WHOLE: Self = Self { u0: 0.0, v0: 0.0, u1: 1.0, v1: 1.0 };

    pub(crate) const fn new(u0: f32, v0: f32, u1: f32, v1: f32) -> Self {
        Self { u0, v0, u1, v1 }
    }

    pub(crate) fn overlaps(self, other: Self) -> bool {
        self.u0 < other.u1 && other.u0 < self.u1 && self.v0 < other.v1 && other.v0 < self.v1
    }
}
