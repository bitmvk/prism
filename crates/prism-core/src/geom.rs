//! Coordinates, sizes and small matrix math.
//!
//! Positions (`Pt`) are normalized to the ORIGINAL image's long edge: a 6000×4000 source
//! spans `0..1.0 × 0..0.667`. The origin is the top-left of the frame at the point in the
//! stack where the position is used. Positions are never mapped through geometry tools.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

impl Pt {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
    pub fn dist(self, o: Pt) -> f32 {
        ((self.x - o.x).powi(2) + (self.y - o.y).powi(2)).sqrt()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub min: Pt,
    pub max: Pt,
}

impl Rect {
    pub const fn new(min: Pt, max: Pt) -> Self {
        Self { min, max }
    }
    pub fn from_size(w: f32, h: f32) -> Self {
        Self::new(Pt::new(0.0, 0.0), Pt::new(w, h))
    }
    pub fn width(&self) -> f32 {
        self.max.x - self.min.x
    }
    pub fn height(&self) -> f32 {
        self.max.y - self.min.y
    }
    pub fn center(&self) -> Pt {
        Pt::new(
            (self.min.x + self.max.x) * 0.5,
            (self.min.y + self.max.y) * 0.5,
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Size {
    pub w: u32,
    pub h: u32,
}

impl Size {
    pub const fn new(w: u32, h: u32) -> Self {
        Self { w, h }
    }
    pub fn long_edge(&self) -> u32 {
        self.w.max(self.h)
    }
}

/// Row-major 3×3 matrix. Color math runs in f64 on the CPU and is uploaded as f32.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mat3(pub [[f64; 3]; 3]);

impl Default for Mat3 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat3 {
    pub const IDENTITY: Mat3 = Mat3([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);

    pub fn from_cols(c0: [f64; 3], c1: [f64; 3], c2: [f64; 3]) -> Self {
        Mat3([
            [c0[0], c1[0], c2[0]],
            [c0[1], c1[1], c2[1]],
            [c0[2], c1[2], c2[2]],
        ])
    }

    pub fn diag(d: [f64; 3]) -> Self {
        Mat3([[d[0], 0.0, 0.0], [0.0, d[1], 0.0], [0.0, 0.0, d[2]]])
    }

    pub fn mul(&self, o: &Mat3) -> Mat3 {
        let mut r = [[0.0; 3]; 3];
        for (i, row) in r.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = (0..3).map(|k| self.0[i][k] * o.0[k][j]).sum();
            }
        }
        Mat3(r)
    }

    pub fn apply(&self, v: [f64; 3]) -> [f64; 3] {
        let m = &self.0;
        [
            m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
            m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
            m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
        ]
    }

    pub fn apply_pt(&self, p: Pt) -> Pt {
        let r = self.apply([p.x as f64, p.y as f64, 1.0]);
        Pt::new((r[0] / r[2]) as f32, (r[1] / r[2]) as f32)
    }

    pub fn det(&self) -> f64 {
        let m = &self.0;
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    }

    pub fn inverse(&self) -> Option<Mat3> {
        let d = self.det();
        if d.abs() < 1e-14 {
            return None;
        }
        let m = &self.0;
        let c = |a: usize, b: usize, c: usize, e: usize| m[a][b] * m[c][e] - m[a][e] * m[c][b];
        Some(Mat3([
            [c(1, 1, 2, 2) / d, -c(0, 1, 2, 2) / d, c(0, 1, 1, 2) / d],
            [-c(1, 0, 2, 2) / d, c(0, 0, 2, 2) / d, -c(0, 0, 1, 2) / d],
            [c(1, 0, 2, 1) / d, -c(0, 0, 2, 1) / d, c(0, 0, 1, 1) / d],
        ]))
    }

    /// `x` with `self · x = b`, by Gaussian elimination with partial pivoting; `None` when
    /// a pivot is below 1e-12 (singular, or close to it).
    pub fn solve(&self, mut b: [f64; 3]) -> Option<[f64; 3]> {
        let mut a = self.0;
        for col in 0..3 {
            let piv = (col..3).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
            if a[piv][col].abs() < 1e-12 {
                return None;
            }
            a.swap(col, piv);
            b.swap(col, piv);
            let pivot = a[col];
            for row in col + 1..3 {
                let f = a[row][col] / pivot[col];
                for (k, v) in a[row][col..].iter_mut().enumerate() {
                    *v -= f * pivot[col + k];
                }
                b[row] -= f * b[col];
            }
        }
        let mut x = [0.0; 3];
        for i in (0..3).rev() {
            let s: f64 = (i + 1..3).map(|k| a[i][k] * x[k]).sum();
            x[i] = (b[i] - s) / a[i][i];
        }
        Some(x)
    }

    /// Column-major f32 with WGSL `mat3x3f` padding (3 columns × vec4).
    pub fn to_wgsl(&self) -> [f32; 12] {
        let m = &self.0;
        let mut out = [0.0f32; 12];
        for col in 0..3 {
            for row in 0..3 {
                out[col * 4 + row] = m[row][col] as f32;
            }
        }
        out
    }
}

/// 2D affine rotation helper used by tools and handle mapping.
pub fn rotate(p: Pt, degrees: f32, center: Pt) -> Pt {
    let (s, c) = degrees.to_radians().sin_cos();
    let (dx, dy) = (p.x - center.x, p.y - center.y);
    Pt::new(center.x + dx * c - dy * s, center.y + dx * s + dy * c)
}

/// Four-point homography mapping `from[i]` to `to[i]`.
#[allow(clippy::needless_range_loop)] // index-based Gaussian elimination reads clearer
pub fn homography(from: [Pt; 4], to: [Pt; 4]) -> Option<Mat3> {
    // Solve the 8×8 system with Gaussian elimination.
    let mut a = [[0.0f64; 9]; 8];
    for i in 0..4 {
        let (x, y) = (from[i].x as f64, from[i].y as f64);
        let (u, v) = (to[i].x as f64, to[i].y as f64);
        a[2 * i] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u];
        a[2 * i + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v];
    }
    for col in 0..8 {
        let piv = (col..8).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[piv][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, piv);
        for row in 0..8 {
            if row != col {
                let f = a[row][col] / a[col][col];
                for k in col..9 {
                    a[row][k] -= f * a[col][k];
                }
            }
        }
    }
    let h: Vec<f64> = (0..8).map(|i| a[i][8] / a[i][i]).collect();
    Some(Mat3([
        [h[0], h[1], h[2]],
        [h[3], h[4], h[5]],
        [h[6], h[7], 1.0],
    ]))
}

/// Numerically inverts `f` at `target` (Newton with a finite-difference Jacobian).
/// Used when a geometry tool provides only its inverse map.
pub fn solve_inverse(f: &dyn Fn(Pt) -> Pt, target: Pt) -> Pt {
    let mut p = target;
    for _ in 0..32 {
        let fp = f(p);
        let (ex, ey) = (fp.x - target.x, fp.y - target.y);
        if ex.abs() < 1e-7 && ey.abs() < 1e-7 {
            break;
        }
        let h = 1e-4;
        let fx = f(Pt::new(p.x + h, p.y));
        let fy = f(Pt::new(p.x, p.y + h));
        let (a, b) = ((fx.x - fp.x) / h, (fy.x - fp.x) / h);
        let (c, d) = ((fx.y - fp.y) / h, (fy.y - fp.y) / h);
        let det = a * d - b * c;
        if det.abs() < 1e-12 {
            break;
        }
        p.x -= (d * ex - b * ey) / det;
        p.y -= (-c * ex + a * ey) / det;
    }
    p
}
