use crate::geom::Size;

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct RenderScale(f32);

impl RenderScale {
    pub const SOURCE: Self = Self(1.0);

    pub const fn new(render_px_per_source_px: f32) -> Self {
        Self(render_px_per_source_px)
    }

    pub fn fitting(long_edge_px: f32, frame_at_source_scale: Size) -> Self {
        Self(fit_long_edge(long_edge_px, frame_at_source_scale))
    }

    pub fn get(self) -> f32 {
        self.0
    }

    pub(crate) fn reading(self, opened: Size, read: Size) -> ReadScale {
        let read_px_per_opened_px = opened.long_edge() as f32 / read.long_edge().max(1) as f32;
        ReadScale(self.0 * read_px_per_opened_px)
    }

    pub(crate) fn reading_opened(self) -> ReadScale {
        ReadScale(self.0)
    }
}

fn fit_long_edge(long_edge_px: f32, size: Size) -> f32 {
    (long_edge_px / size.long_edge().max(1) as f32).min(1.0)
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub(crate) struct ReadScale(f32);

impl ReadScale {
    pub(crate) const SOURCE: Self = Self(1.0);

    pub(crate) fn fitting(long_edge_px: f32, read: Size) -> Self {
        Self(fit_long_edge(long_edge_px, read))
    }

    pub(crate) fn from_policy(render_px_per_read_px: f32) -> Self {
        Self(render_px_per_read_px)
    }

    pub(crate) fn get(self) -> f32 {
        self.0
    }

    pub(crate) fn bits(self) -> u32 {
        self.0.to_bits()
    }

    pub(crate) fn per(self, other: ReadScale) -> f32 {
        self.0 / other.0
    }

    pub(crate) fn per_nonzero(self, other: ReadScale) -> f32 {
        const SMALLEST_DIVISOR: f32 = 1e-6;
        self.0 / other.0.max(SMALLEST_DIVISOR)
    }

    pub(crate) fn render_px_per_pt(self, read_long_edge: f32) -> f32 {
        self.0 * read_long_edge
    }

    pub(crate) fn per_full_res_source_px(self, bin_factor: u32) -> f32 {
        self.0 / bin_factor as f32
    }

    pub(crate) fn on_other_read(self, read: Size, other: Size) -> ReadScale {
        ReadScale(self.0 * read.long_edge() as f32 / other.long_edge().max(1) as f32)
    }

    pub(crate) fn max(self, other: ReadScale) -> ReadScale {
        ReadScale(self.0.max(other.0))
    }
}
