//! The Library's bento layout: every photo at its own aspect ratio, uncropped, in full-width
//! bands with exact gutters and no gaps. Pure (no UI), so it is tested on its own.
//!
//! - A band is a guillotine [`Template`]: a split tree where `H(..)` puts its children side by
//!   side and `V(..)` stacks them. A leaf's aspect (w/h) is its photo's; with gutter `g`,
//!   every subtree's width is affine in its height, `w = A·h + B`, so fixing the band's width
//!   fixes every tile's size exactly ([`Node::span`], [`Node::place`]).
//! - Bands are chosen one at a time: each template is filled with the next photos, those
//!   breaking the band limits ([`Limits`]) are rejected, and one of the rest is picked at
//!   random by weight, never the previous band's template nor a second big band in a row.
//!   A choice after which no template fits the next photos is taken only when every choice
//!   is like that (one band of lookahead). Fallbacks (one photo full width, two side by
//!   side) make sure there is always a band.
//!   Outliers fall out of the limits: a panorama only fits as a row of its own (alone, or
//!   above or below a row of others), a tall photo as a column beside the rest.
//! - The random choice is seeded by the band's index, and a band's choice depends only on the
//!   next `2 × MAX_PHOTOS` photos (its own and the next band's). Bands are laid from the *end* of the list (the oldest photo, as
//!   the Library lists newest first) and shown in list order: an import adds photos at the
//!   front and never moves the bands of photos more than `2 × MAX_PHOTOS` older than the newest
//!   before it; a removal re-lays the bands from the removed photo toward the front.

use std::sync::OnceLock;

/// Seed of the Library's layout.
pub(crate) const LIBRARY_SEED: u64 = 0x0050_5249_534d;
/// Most photos a template takes.
pub(crate) const MAX_PHOTOS: usize = 10;
/// How many photos a band's choice sees: its own and the next band's (the lookahead).
#[cfg(test)]
const SETTLED: usize = 2 * MAX_PHOTOS;
/// Aspect ratios outside this range are treated as its bounds (a corrupt size can't make a
/// tile vanish).
const ASPECT_RANGE: (f32, f32) = (0.1, 10.0);

/// A split tree: a photo, or children side by side (`H`) or stacked (`V`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    Leaf,
    H(Vec<Node>),
    V(Vec<Node>),
}

impl Node {
    /// Parses `x` (a photo), `H(..)` and `V(..)`, children separated by commas.
    fn parse(src: &str) -> Node {
        fn node(s: &[u8], at: &mut usize) -> Node {
            let c = s[*at];
            *at += 1;
            match c {
                b'x' => Node::Leaf,
                b'H' | b'V' => {
                    assert_eq!(s[*at], b'(', "a split needs children");
                    *at += 1;
                    let mut kids = Vec::new();
                    loop {
                        kids.push(node(s, at));
                        let c = s[*at];
                        *at += 1;
                        match c {
                            b',' => {}
                            b')' => break,
                            _ => panic!("unexpected {:?}", c as char),
                        }
                    }
                    if c == b'H' {
                        Node::H(kids)
                    } else {
                        Node::V(kids)
                    }
                }
                _ => panic!("unexpected {:?}", c as char),
            }
        }
        let s: Vec<u8> = src.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        let mut at = 0;
        let n = node(&s, &mut at);
        assert_eq!(at, s.len(), "trailing input in {src}");
        n
    }

    /// Photos in the tree.
    pub(crate) fn leaves(&self) -> usize {
        match self {
            Node::Leaf => 1,
            Node::H(k) | Node::V(k) => k.iter().map(Node::leaves).sum(),
        }
    }

    /// The tree mirrored left to right.
    fn mirrored(&self) -> Node {
        match self {
            Node::Leaf => Node::Leaf,
            Node::H(k) => Node::H(k.iter().rev().map(Node::mirrored).collect()),
            Node::V(k) => Node::V(k.iter().map(Node::mirrored).collect()),
        }
    }

    /// `(A, B)` with the subtree's width `w = A·h + B` at height `h`, its leaves taking the
    /// aspects `aspects` (in leaf order, consumed) and gutter `g` between siblings.
    fn span(&self, aspects: &mut std::slice::Iter<'_, f32>, g: f32) -> (f32, f32) {
        match self {
            Node::Leaf => (*aspects.next().expect("an aspect per leaf"), 0.0),
            Node::H(kids) => {
                let (mut a, mut b) = (0.0, g * (kids.len() - 1) as f32);
                for k in kids {
                    let (ka, kb) = k.span(aspects, g);
                    a += ka;
                    b += kb;
                }
                (a, b)
            }
            // Each child is `w` wide, so `h_i = (w - B_i) / A_i` and `h = Σ h_i + g (n-1)`.
            Node::V(kids) => {
                let (mut inv, mut off) = (0.0, 0.0);
                for k in kids {
                    let (ka, kb) = k.span(aspects, g);
                    inv += 1.0 / ka;
                    off += kb / ka;
                }
                let a = 1.0 / inv;
                (a, a * (off - g * (kids.len() - 1) as f32))
            }
        }
    }

    /// Places the subtree in `rect` (`x, y, w, h`), pushing one rectangle per leaf, in leaf
    /// order.
    fn place(&self, rect: [f32; 4], aspects: &[f32], g: f32, out: &mut Vec<[f32; 4]>) {
        let [x, y, w, h] = rect;
        match self {
            Node::Leaf => out.push(rect),
            Node::H(kids) => {
                let mut at = x;
                let mut used = 0;
                for (i, k) in kids.iter().enumerate() {
                    let n = k.leaves();
                    let (ka, kb) = k.span(&mut aspects[used..used + n].iter(), g);
                    // The last child takes what is left, so rounding never leaves a gap.
                    let kw = if i + 1 == kids.len() {
                        x + w - at
                    } else {
                        ka * h + kb
                    };
                    k.place([at, y, kw, h], &aspects[used..used + n], g, out);
                    at += kw + g;
                    used += n;
                }
            }
            Node::V(kids) => {
                let mut at = y;
                let mut used = 0;
                for (i, k) in kids.iter().enumerate() {
                    let n = k.leaves();
                    let (ka, kb) = k.span(&mut aspects[used..used + n].iter(), g);
                    let kh = if i + 1 == kids.len() {
                        y + h - at
                    } else {
                        (w - kb) / ka
                    };
                    k.place([x, at, w, kh], &aspects[used..used + n], g, out);
                    at += kh + g;
                    used += n;
                }
            }
        }
    }
}

/// A band shape.
#[derive(Clone, Debug)]
pub(crate) struct Template {
    pub(crate) name: &'static str,
    pub(crate) root: Node,
    /// Relative chance of being picked among the valid ones.
    pub(crate) weight: f32,
    /// Also tried mirrored left to right.
    pub(crate) mirrors: bool,
}

/// Every band shape: the 13 of the reference catalog, then more for variety.
pub(crate) fn templates() -> &'static [Template] {
    static ALL: OnceLock<Vec<Template>> = OnceLock::new();
    ALL.get_or_init(|| {
        let t = |name, src: &str, weight, mirrors| Template {
            name,
            root: Node::parse(src),
            weight,
            mirrors,
        };
        vec![
            // The reference catalog.
            t("pair", "H(x,x)", 1.0, false),
            t("trio", "H(x,x,x)", 3.0, false),
            t("quad", "H(x,x,x,x)", 3.0, false),
            t("six", "H(x,x,x,x,x,x)", 2.0, false),
            t("heroStack", "H(x,V(x,x))", 3.0, true),
            t("heroGrid4", "H(x,V(H(x,x),H(x,x)))", 3.0, true),
            t("tallHero", "H(x,V(x,x,x))", 1.5, true),
            t("heroMix", "H(x,V(x,H(x,x),H(x,x)))", 2.0, true),
            t("cascade", "H(x,V(H(x,V(x,x)),H(x,x,x)))", 2.0, true),
            t("twoHeroes", "V(H(x,x),H(x,x,x,x,x,x))", 1.0, false),
            t("centerStage", "H(V(x,x),x,V(x,x))", 2.0, false),
            t("heroNine", "H(x,V(H(x,x,x),H(x,x,x),H(x,x,x)))", 1.0, true),
            t("spotlight", "x", 0.4, false),
            // More shapes.
            t("columns23", "H(V(x,x),V(x,x,x))", 1.5, true),
            t("heroOverPair", "H(x,V(H(x,x),x))", 1.5, true),
            t("rows32", "V(H(x,x,x),H(x,x))", 1.5, false),
            t("lShape", "H(V(x,H(x,x)),x)", 1.5, true),
            t("twoHeroesColumn", "H(x,x,V(x,x))", 1.5, true),
            t("portraitBesideStack", "H(x,V(x,x,x,x))", 1.0, true),
            t("panoOverTrio", "V(x,H(x,x,x))", 1.0, false),
            t("panoOverPair", "V(x,H(x,x))", 1.0, false),
            t("grid22", "V(H(x,x),H(x,x))", 1.5, false),
            t("columnPairs", "H(V(x,x),V(x,x))", 1.5, false),
            t("columns222", "H(V(x,x),V(x,x),V(x,x))", 1.0, false),
            t("trioOverPano", "V(H(x,x,x),x)", 0.8, false),
            t("pairBesideStack", "H(x,x,V(x,x,x))", 1.0, true),
            // Rows a panorama can take, whichever end of the band it falls at.
            t("stack2", "V(x,x)", 0.5, false),
            t("pairOverPano", "V(H(x,x),x)", 0.8, false),
            t("panoOverQuad", "V(x,H(x,x,x,x))", 0.6, false),
        ]
    })
}

/// What a band may look like, from the band width.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// Gutter between tiles and between bands, in points.
    pub(crate) gutter: f32,
    /// Band height as a fraction of its width.
    pub(crate) min_height: f32,
    pub(crate) max_height: f32,
    /// Narrowest tile: a fraction of the width, and never under `min_tile_pt`.
    pub(crate) min_tile: f32,
    pub(crate) min_tile_pt: f32,
    /// Lowest tile, the same way.
    pub(crate) min_tile_h: f32,
    pub(crate) min_tile_h_pt: f32,
    /// A band at least this high (fraction of the width) is big: never two in a row.
    pub(crate) big: f32,
    /// A panorama (wider than this) spans the band's width, and a tall photo (narrower than
    /// `tall`) its height, to `outlier_span` of it: a row or a column of its own.
    pub(crate) panorama: f32,
    pub(crate) tall: f32,
    pub(crate) outlier_span: f32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            gutter: 3.0,
            min_height: 0.3,
            max_height: 1.2,
            min_tile: 0.15,
            min_tile_pt: 64.0,
            min_tile_h: 0.12,
            min_tile_h_pt: 48.0,
            big: 0.7,
            panorama: 2.2,
            tall: 0.6,
            outlier_span: 0.9,
        }
    }
}

/// One photo's place in its band, relative to the band's top left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tile {
    /// The photo's index in the list given to [`layout`].
    pub(crate) index: usize,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
}

/// One full-width band.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Band {
    /// Its template (`None`: a fallback).
    pub(crate) template: Option<&'static str>,
    pub(crate) mirrored: bool,
    pub(crate) height: f32,
    /// In reading order (the list's order).
    pub(crate) tiles: Vec<Tile>,
    /// The tiles don't fill the width: only a last lone photo too tall to fill it within the
    /// height limit.
    pub(crate) partial: bool,
}

/// Small deterministic generator (SplitMix64), seeded per band.
struct Rng(u64);

impl Rng {
    fn new(seed: u64, band: u64) -> Self {
        Self(
            seed ^ band
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(0x6A09_E667),
        )
    }

    /// Uniform in `[0, 1)`.
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Solves `root` filled with `aspects` (leaf order) at `width`: each leaf's rectangle and the
/// band height.
pub(crate) fn solve(root: &Node, aspects: &[f32], width: f32, gutter: f32) -> (f32, Vec<[f32; 4]>) {
    let (a, b) = root.span(&mut aspects.iter(), gutter);
    let height = (width - b) / a;
    let mut rects = Vec::with_capacity(aspects.len());
    root.place([0.0, 0.0, width, height], aspects, gutter, &mut rects);
    (height, rects)
}

/// Whether a solved band keeps `limits` at `width`.
fn fits(height: f32, rects: &[[f32; 4]], width: f32, l: &Limits) -> bool {
    let min_w = (l.min_tile * width).max(l.min_tile_pt).min(width);
    let min_h = (l.min_tile_h * width).max(l.min_tile_h_pt);
    height.is_finite()
        && height >= l.min_height * width
        && height <= l.max_height * width
        && rects.iter().all(|r| {
            let a = r[2] / r[3];
            r[2] >= min_w - 1e-3
                && r[3] >= min_h - 1e-3
                && (a <= l.panorama || r[2] >= l.outlier_span * width)
                && (a >= l.tall || r[3] >= l.outlier_span * height)
        })
}

/// The Library's layout of photos with `aspects` (w/h, in list order) at `width`.
pub(crate) fn layout(aspects: &[f32], width: f32) -> Vec<Band> {
    layout_with(aspects, width, LIBRARY_SEED, &Limits::default())
}

/// [`layout`] with its seed and limits.
pub(crate) fn layout_with(aspects: &[f32], width: f32, seed: u64, l: &Limits) -> Vec<Band> {
    let n = aspects.len();
    let width = width.max(1.0);
    let aspect = |i: usize| -> f32 {
        let a = aspects[i];
        if a.is_finite() && a > 0.0 {
            a.clamp(ASPECT_RANGE.0, ASPECT_RANGE.1)
        } else {
            1.0
        }
    };
    // Laid from the end (`start` counts photos from the end), shown in list order.
    let mut bands = Vec::new();
    let mut start = 0;
    let mut prev: Option<(&'static str, bool)> = None;
    while start < n {
        let remaining = n - start;
        // The window, in list order: the `k` photos just before the ones already laid.
        let window = |k: usize| -> (usize, Vec<f32>) {
            let first = n - start - k;
            (first, (first..first + k).map(aspect).collect())
        };
        let mut rng = Rng::new(seed, bands.len() as u64);
        let mut options = candidates(&aspect, n - start, width, l, prev, false);
        // Lookahead: keep the choices after which the next band has a template too.
        let next_ok = |b: &Band| {
            let end = b.tiles[0].index;
            end == 0 || !candidates(&aspect, end, width, l, None, true).is_empty()
        };
        if options.iter().any(|o| next_ok(&o.1)) {
            options.retain(|o| next_ok(&o.1));
        }
        let pick = if options.is_empty() {
            fallback(remaining, &window, width, l)
        } else {
            let total: f32 = options.iter().map(|o| o.0).sum();
            let mut r = rng.next() * total;
            let mut at = options.len() - 1;
            for (i, o) in options.iter().enumerate() {
                if r < o.0 {
                    at = i;
                    break;
                }
                r -= o.0;
            }
            options.swap_remove(at).1
        };
        start += pick.tiles.len();
        prev = Some((pick.template.unwrap_or(""), pick.height >= l.big * width));
        bands.push(pick);
    }
    bands.reverse();
    bands
}

/// The bands that may come next, each with its weight: every template (and mirror) filled
/// with the photos just before index `end`, within the limits, never `prev`'s template nor a
/// second big band. With `any`, stops at the first one found.
fn candidates(
    aspect: &dyn Fn(usize) -> f32,
    end: usize,
    width: f32,
    l: &Limits,
    prev: Option<(&'static str, bool)>,
    any: bool,
) -> Vec<(f32, Band)> {
    let mut options = Vec::new();
    for t in templates() {
        let k = t.root.leaves();
        debug_assert!(k <= MAX_PHOTOS, "a band's choice sees MAX_PHOTOS photos");
        if k > end {
            continue;
        }
        let first = end - k;
        let asp: Vec<f32> = (first..end).map(aspect).collect();
        let mirrors: &[bool] = if t.mirrors { &[false, true] } else { &[false] };
        for &mirrored in mirrors {
            let root = if mirrored {
                t.root.mirrored()
            } else {
                t.root.clone()
            };
            let (height, rects) = solve(&root, &asp, width, l.gutter);
            if !fits(height, &rects, width, l) {
                continue;
            }
            let big = height >= l.big * width;
            if prev.is_some_and(|(name, was_big)| name == t.name || (big && was_big)) {
                continue;
            }
            options.push((
                t.weight / mirrors.len() as f32,
                band(Some(t.name), mirrored, height, first, &rects, false),
            ));
            if any {
                return options;
            }
        }
    }
    options
}

fn band(
    template: Option<&'static str>,
    mirrored: bool,
    height: f32,
    first: usize,
    rects: &[[f32; 4]],
    partial: bool,
) -> Band {
    Band {
        template,
        mirrored,
        height,
        tiles: rects
            .iter()
            .enumerate()
            .map(|(i, r)| Tile {
                index: first + i,
                x: r[0],
                y: r[1],
                w: r[2],
                h: r[3],
            })
            .collect(),
        partial,
    }
}

/// The band when no template fits: one photo full width or two side by side, whichever
/// height is nearer the limits (two only when two are left). A lone photo too tall to fill
/// the width within the height limit (only ever the last one) keeps that height, partial.
fn fallback(
    remaining: usize,
    window: &dyn Fn(usize) -> (usize, Vec<f32>),
    width: f32,
    l: &Limits,
) -> Band {
    let miss = |h: f32| {
        let r = h / width;
        if r < l.min_height {
            l.min_height / r
        } else if r > l.max_height {
            r / l.max_height
        } else {
            1.0
        }
    };
    let (first1, a1) = window(1);
    let (h1, r1) = solve(&Node::Leaf, &a1, width, l.gutter);
    if remaining >= 2 {
        let (first2, a2) = window(2);
        let pair = Node::H(vec![Node::Leaf, Node::Leaf]);
        let (h2, r2) = solve(&pair, &a2, width, l.gutter);
        if miss(h2) < miss(h1) {
            return band(None, false, h2, first2, &r2, false);
        }
        return band(None, false, h1, first1, &r1, false);
    }
    let max_h = l.max_height * width;
    if h1 > max_h {
        let w = a1[0] * max_h;
        return band(None, false, max_h, first1, &[[0.0, 0.0, w, max_h]], true);
    }
    band(None, false, h1, first1, &r1, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 400.0;

    /// A deterministic mix of photo shapes, weighted like a phone's library.
    fn mix(n: usize, seed: u64) -> Vec<f32> {
        let mut rng = Rng::new(seed, 7);
        (0..n)
            .map(|_| {
                let r = rng.next();
                match (r * 100.0) as u32 {
                    0..=34 => 1.5,
                    35..=54 => 1.0 / 1.5,
                    55..=69 => 4.0 / 3.0,
                    70..=79 => 3.0 / 4.0,
                    80..=86 => 1.0,
                    87..=91 => 16.0 / 9.0,
                    92..=94 => 2.4 + rng.next() * 2.0,
                    _ => 0.35 + rng.next() * 0.2,
                }
            })
            .collect()
    }

    fn all_tiles(bands: &[Band]) -> Vec<Tile> {
        bands.iter().flat_map(|b| b.tiles.clone()).collect()
    }

    /// Each tile keeps its photo's aspect within 0.5%.
    fn assert_exact(bands: &[Band], aspects: &[f32]) {
        for t in all_tiles(bands) {
            let want = aspects[t.index].clamp(ASPECT_RANGE.0, ASPECT_RANGE.1);
            let got = t.w / t.h;
            assert!(
                (got / want - 1.0).abs() < 0.005,
                "photo {} is {got} wide per high, not {want}",
                t.index
            );
        }
    }

    /// The tiles of each band cover it exactly with gutters between them: no overlap and,
    /// but for a partial band, no gap.
    fn assert_tiled(bands: &[Band], g: f32) {
        for b in bands {
            let area: f32 = b.tiles.iter().map(|t| t.w * t.h).sum();
            for (i, t) in b.tiles.iter().enumerate() {
                assert!(t.x >= -1e-3 && t.y >= -1e-3, "{b:?}");
                assert!(
                    t.x + t.w <= W + 1e-2 && t.y + t.h <= b.height + 1e-2,
                    "{b:?}"
                );
                for u in &b.tiles[i + 1..] {
                    let ox = (t.x + t.w + g).min(u.x + u.w + g) - t.x.max(u.x);
                    let oy = (t.y + t.h + g).min(u.y + u.h + g) - t.y.max(u.y);
                    assert!(
                        ox <= g + 1e-2 || oy <= g + 1e-2,
                        "tiles overlap or touch without a gutter: {t:?} {u:?}"
                    );
                }
            }
            if !b.partial {
                // Covered area = band minus gutters: check that every point off the
                // gutters is in a tile by sampling a grid.
                let steps = 60;
                for sy in 0..steps {
                    for sx in 0..steps {
                        let (px, py) = (
                            (sx as f32 + 0.5) / steps as f32 * W,
                            (sy as f32 + 0.5) / steps as f32 * b.height,
                        );
                        let inside = b.tiles.iter().any(|t| {
                            px >= t.x - g
                                && px <= t.x + t.w + g
                                && py >= t.y - g
                                && py <= t.y + t.h + g
                        });
                        assert!(inside, "gap at {px},{py} in {b:?}");
                    }
                }
                assert!(area <= W * b.height + 1e-2);
            }
        }
    }

    /// Every photo is in exactly one tile, the bands in list order.
    fn assert_complete(bands: &[Band], n: usize) {
        let idx: Vec<usize> = all_tiles(bands).iter().map(|t| t.index).collect();
        assert_eq!(idx, (0..n).collect::<Vec<_>>());
    }

    #[test]
    fn every_template_parses_solves_and_mirrors() {
        let ts = templates();
        assert!(
            ts.len() >= 23,
            "the 13 reference shapes and at least 10 more"
        );
        let mut names: Vec<&str> = ts.iter().map(|t| t.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ts.len(), "names are unique");
        let mut shapes: Vec<String> = ts.iter().map(|t| format!("{:?}", t.root)).collect();
        shapes.sort();
        shapes.dedup();
        assert_eq!(shapes.len(), ts.len(), "shapes are unique");
        for t in ts {
            let k = t.root.leaves();
            assert!((1..=MAX_PHOTOS).contains(&k), "{}", t.name);
            assert!(t.weight > 0.0);
            let asp: Vec<f32> = (0..k).map(|i| [1.5, 0.75, 1.0][i % 3]).collect();
            for root in [t.root.clone(), t.root.mirrored()] {
                let (h, rects) = solve(&root, &asp, W, 3.0);
                let bands = [band(Some(t.name), false, h, 0, &rects, false)];
                assert_exact(&bands, &asp);
                assert_tiled(&bands, 3.0);
            }
        }
        // The reference's heroStack and centerStage are these trees.
        let tree = |n: &str| &ts.iter().find(|t| t.name == n).unwrap().root;
        use Node::*;
        assert_eq!(*tree("heroStack"), H(vec![Leaf, V(vec![Leaf, Leaf])]));
        assert_eq!(
            *tree("centerStage"),
            H(vec![V(vec![Leaf, Leaf]), Leaf, V(vec![Leaf, Leaf])])
        );
    }

    #[test]
    fn the_solve_is_exact_with_gutters() {
        // heroStack: a 3:2 hero beside two stacked 3:2 photos, 3 pt gutters.
        let root = Node::parse("H(x,V(x,x))");
        let (h, r) = solve(&root, &[1.5, 1.5, 1.5], W, 3.0);
        // Stack: w = (h - 3) / 2 · 1.5; hero: 1.5 h; sum + 3 = W.
        let want = (W - 3.0 + 2.25) / (1.5 + 0.75);
        assert!((h - want).abs() < 1e-3, "{h} vs {want}");
        assert!((r[1][3] + r[2][3] + 3.0 - h).abs() < 1e-3);
        assert!((r[0][2] + 3.0 + r[1][2] - W).abs() < 1e-3);
    }

    #[test]
    fn layouts_are_exact_complete_and_gapless_across_many_mixes() {
        let l = Limits::default();
        for seed in 0..120 {
            let n = 1 + (seed as usize * 7) % 90;
            let aspects = mix(n, seed);
            let bands = layout(&aspects, W);
            assert_complete(&bands, n);
            assert_exact(&bands, &aspects);
            assert_tiled(&bands, l.gutter);
            for (i, b) in bands.iter().enumerate() {
                // Only a fallback may break the limits, and only a last lone photo is partial.
                if b.template.is_some() {
                    assert!(
                        b.height >= l.min_height * W - 1e-2 && b.height <= l.max_height * W + 1e-2
                    );
                    for t in &b.tiles {
                        assert!(t.w >= (0.15 * W).max(64.0) - 1e-2, "{b:?}");
                    }
                }
                if b.partial {
                    assert_eq!(b.tiles.len(), 1);
                }
                if let Some(next) = bands.get(i + 1) {
                    // Laid from the end, so the rules hold between neighbours either way.
                    if b.template.is_some() && next.template.is_some() {
                        assert_ne!(b.template, next.template, "a template twice in a row");
                        assert!(
                            !(b.height >= l.big * W && next.height >= l.big * W),
                            "two big bands in a row"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_layout_is_deterministic() {
        let aspects = mix(200, 3);
        assert_eq!(layout(&aspects, W), layout(&aspects, W));
        assert_ne!(
            layout_with(&aspects, W, 1, &Limits::default()),
            layout_with(&aspects, W, 2, &Limits::default()),
            "the seed matters"
        );
    }

    #[test]
    fn adding_photos_at_the_front_never_moves_older_bands() {
        let all = mix(300, 11);
        for (old, added) in [(120, 1), (120, 9), (200, 37), (50, 250)] {
            let older = &all[all.len() - old..];
            let before = layout(older, W);
            let after = layout(&all[all.len() - old - added..], W);
            // A band is settled once SETTLED photos lie before its end in the old list (its
            // choice saw everything it looks at).
            let mut seen = 0;
            let settled: Vec<&Band> = before
                .iter()
                .rev()
                .take_while(|b| {
                    let first = b.tiles[0].index;
                    seen += b.tiles.len();
                    first >= SETTLED
                })
                .collect();
            assert!(seen > 0 && !settled.is_empty());
            for (i, b) in settled.iter().enumerate() {
                let a = &after[after.len() - 1 - i];
                assert_eq!(a.template, b.template);
                assert_eq!(a.height, b.height);
                let shifted: Vec<usize> = a.tiles.iter().map(|t| t.index - added).collect();
                let idx: Vec<usize> = b.tiles.iter().map(|t| t.index).collect();
                assert_eq!(shifted, idx);
            }
        }
    }

    #[test]
    fn outliers_fall_out_of_the_solve() {
        let (mut wide, mut column) = (0, 0);
        for seed in 0..50 {
            // A panorama among ordinary photos mostly gets a row to itself.
            let mut aspects = mix(40, seed);
            aspects[20] = 3.2;
            let bands = layout(&aspects, W);
            let b = bands
                .iter()
                .find(|b| b.tiles.iter().any(|t| t.index == 20))
                .unwrap();
            let pano = b.tiles.iter().find(|t| t.index == 20).unwrap();
            wide += usize::from(pano.w > 0.95 * W);
            // A tall photo mostly stands as a full-height column beside others.
            let mut aspects = mix(40, seed + 100);
            aspects[20] = 0.4;
            let bands = layout(&aspects, W);
            let b = bands
                .iter()
                .find(|b| b.tiles.iter().any(|t| t.index == 20))
                .unwrap();
            let tall = b.tiles.iter().find(|t| t.index == 20).unwrap();
            assert!(
                tall.w < 0.6 * W,
                "a tall photo never fills the width: {b:?}"
            );
            column += usize::from(b.tiles.len() >= 2 && tall.h > 0.9 * b.height);
        }
        assert!(wide >= 45, "panoramas full width in {wide} of 50");
        assert!(column >= 45, "tall photos as columns in {column} of 50");
    }

    #[test]
    fn there_is_always_a_band() {
        let g = Limits::default().gutter;
        // Extreme shapes no template takes: everything still lands, exactly.
        for aspects in [
            vec![0.1; 7],
            vec![10.0; 5],
            vec![0.12, 9.0, 0.12, 9.0, 0.2],
            vec![0.3],
            vec![5.0],
            vec![1.5],
        ] {
            let bands = layout(&aspects, W);
            assert_complete(&bands, aspects.len());
            assert_exact(&bands, &aspects);
            assert_tiled(&bands, g);
        }
        assert!(layout(&[], W).is_empty());
        // A lone very tall last photo keeps the height limit instead of filling the width.
        let b = &layout(&[0.3], W)[0];
        assert!(b.partial && (b.height - 1.2 * W).abs() < 1e-3);
    }
}
