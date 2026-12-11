#[derive(Clone, Debug, PartialEq)]
pub struct LensWarp {
    pub(crate) centre: [f32; 2],
    pub(crate) captured_over_corrected_radius: [Vec<f32>; 3],
}

impl LensWarp {
    pub fn centre(&self) -> [f32; 2] {
        self.centre
    }

    pub fn ratios(&self) -> &[Vec<f32>; 3] {
        &self.captured_over_corrected_radius
    }

    pub(crate) fn ratio(&self, plane: usize, r: f32) -> f32 {
        let Some(t) = self.captured_over_corrected_radius.get(plane) else {
            return 1.0;
        };
        let n = t.len();
        if n < 2 {
            return t.first().copied().unwrap_or(1.0);
        }
        let x = r.clamp(0.0, 1.0) * (n - 1) as f32;
        let i = (x.floor() as usize).min(n - 2);
        t[i] + (t[i + 1] - t[i]) * (x - i as f32)
    }

    pub(crate) fn max_radius(&self, size: [f32; 2]) -> f32 {
        let c = [self.centre[0] * size[0], self.centre[1] * size[1]];
        let mx = c[0].max(size[0] - c[0]);
        let my = c[1].max(size[1] - c[1]);
        (mx * mx + my * my).sqrt()
    }

    pub(crate) fn source(&self, plane: usize, size: [f32; 2], p: [f32; 2]) -> [f32; 2] {
        let c = [self.centre[0] * size[0], self.centre[1] * size[1]];
        let d = [p[0] - c[0], p[1] - c[1]];
        let m = self.max_radius(size).max(f32::MIN_POSITIVE);
        let k = self.ratio(plane, (d[0] * d[0] + d[1] * d[1]).sqrt() / m);
        [c[0] + d[0] * k, c[1] + d[1] * k]
    }

    pub fn covers(&self, size: [f32; 2], p: [f32; 2]) -> bool {
        let q = self.source(1, size, p);
        q[0] >= 0.0 && q[1] >= 0.0 && q[0] <= size[0] && q[1] <= size[1]
    }
}

#[cfg(feature = "test-util")]
#[doc(hidden)]
impl LensWarp {
    pub fn for_tests(centre: [f32; 2], ratios: [Vec<f32>; 3]) -> Self {
        Self {
            centre,
            captured_over_corrected_radius: ratios,
        }
    }
    pub fn test_centre(&self) -> [f32; 2] {
        self.centre
    }
    pub fn test_ratio(&self, plane: usize, r: f32) -> f32 {
        self.ratio(plane, r)
    }
    pub fn test_max_radius(&self, size: [f32; 2]) -> f32 {
        self.max_radius(size)
    }
    pub fn test_source(&self, plane: usize, size: [f32; 2], p: [f32; 2]) -> [f32; 2] {
        self.source(plane, size, p)
    }
}
