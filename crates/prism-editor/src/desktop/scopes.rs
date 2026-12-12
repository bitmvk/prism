use crate::State;
use crate::editor::Histogram;
use crate::render::Quality;
use crate::readback::{PreviewConsumers, PreviewLook, PreviewPixels};
use crate::state::Layout;
use super::Side;
use rune::Pixels;
use std::cell::RefCell;
use std::sync::Arc;

const SCOPE_ROWS: usize = 128;
const VECTOR_SIZE: usize = 128;
const VECTOR_REACH: f32 = 1.9;
const CLIP_SHARE: f32 = 0.0005;
const OVERLAY_EDGE: u32 = 1024;
const DENSITY: f32 = 6.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Histogram,
    Wave,
    Parade,
    Vector,
}

impl Mode {
    pub(crate) const ALL: [Mode; 4] = [Mode::Histogram, Mode::Wave, Mode::Parade, Mode::Vector];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Mode::Histogram => "RGB",
            Mode::Wave => "Wave",
            Mode::Parade => "Parade",
            Mode::Vector => "Vector",
        }
    }

    pub(crate) fn help(self) -> &'static str {
        match self {
            Mode::Histogram => "Histogram",
            Mode::Wave => "Luma waveform",
            Mode::Parade => "RGB parade",
            Mode::Vector => "Vectorscope",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Channel {
    #[default]
    All,
    Luma,
    Red,
    Green,
    Blue,
}

impl Channel {
    pub(crate) const ALL: [Channel; 5] = [
        Channel::All,
        Channel::Luma,
        Channel::Red,
        Channel::Green,
        Channel::Blue,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScopeView {
    pub(crate) mode: Mode,
    pub(crate) channel: Channel,
    pub(crate) show_shadows: bool,
    pub(crate) show_highlights: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Clipping {
    pub(crate) shadows: bool,
    pub(crate) highlights: bool,
}

#[derive(Default)]
pub(crate) struct Derived {
    scopes: RefCell<Option<Scopes>>,
    clip_overlay: RefCell<Option<ClipOverlay>>,
}

#[derive(Clone)]
pub(crate) struct Scopes {
    of: Arc<PreviewLook>,
    pub(crate) hist: Arc<Histogram>,
    pub(crate) clipping: Clipping,
    pub(crate) thumb: Pixels,
    pub(crate) wave: Pixels,
    pub(crate) parade: Pixels,
    pub(crate) vector: Pixels,
}

#[derive(Clone)]
enum ClipSource {
    Look(Arc<PreviewLook>),
    Pixels(Arc<PreviewPixels>),
}

impl ClipSource {
    fn of(s: &State) -> Option<Self> {
        let look = published(s)?;
        let pixels = s
            .session
            .published
            .pixels
            .as_ref()
            .filter(|p| p.edit_rev == look.edit_rev && p.crop_view == look.crop_view);
        Some(match pixels {
            Some(p) => Self::Pixels(p.clone()),
            None => Self::Look(look.clone()),
        })
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Look(a), Self::Look(b)) => Arc::ptr_eq(a, b),
            (Self::Pixels(a), Self::Pixels(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    fn rgba(&self) -> (u32, u32, &[u8]) {
        match self {
            Self::Look(l) => (l.width, l.height, &l.rgba),
            Self::Pixels(p) => (p.width, p.height, &p.rgba),
        }
    }
}

#[derive(Clone)]
struct ClipOverlay {
    of: ClipSource,
    shadows: bool,
    highlights: bool,
    pub(crate) pixels: Pixels,
}

fn published(s: &State) -> Option<&Arc<PreviewLook>> {
    s.session.published.look.as_ref().filter(|_| s.has_preview)
}

pub(crate) fn preview_consumers(s: &State) -> PreviewConsumers {
    let desktop = s.layout == Layout::Desktop;
    PreviewConsumers { look_now: look_is_shown(s), look_once_settled: desktop, full_pixels: desktop && clipping_is_shown(s) }
}

fn clipping_is_shown(s: &State) -> bool {
    s.scope.show_shadows || s.scope.show_highlights
}

pub(crate) fn show_clipping(s: &mut State, shadows: bool, highlights: bool) {
    let was_shown = clipping_is_shown(s);
    s.scope.show_shadows = shadows;
    s.scope.show_highlights = highlights;
    if !was_shown && clipping_is_shown(s) && !full_pixels_of_the_look(s) {
        s.preview_asks.forget_the_ask();
        s.render_fit(Quality::Final);
    }
}

fn full_pixels_of_the_look(s: &State) -> bool {
    matches!(ClipSource::of(s), Some(ClipSource::Pixels(_)))
}

pub(crate) fn look_is_shown(s: &State) -> bool {
    s.layout == Layout::Desktop
        && (s.sides.shown(Side::Left) || s.sides.shown(Side::Right) || clipping_is_shown(s))
}

pub(crate) fn scopes(s: &State) -> Option<Scopes> {
    let of = published(s)?;
    if let Some(c) = s.session.published.scopes.scopes.borrow().as_ref().filter(|c| Arc::ptr_eq(&c.of, of)) {
        return Some(c.clone());
    }
    let built = build(of);
    *s.session.published.scopes.scopes.borrow_mut() = Some(built.clone());
    Some(built)
}

pub(crate) fn clip_overlay(s: &State) -> Option<Pixels> {
    let v = s.scope;
    if !(v.show_shadows || v.show_highlights) {
        return None;
    }
    let of = ClipSource::of(s)?;
    if let Some(c) = s
        .session
        .published
        .scopes
        .clip_overlay
        .borrow()
        .as_ref()
        .filter(|c| c.of.same(&of) && c.shadows == v.show_shadows && c.highlights == v.show_highlights)
    {
        return Some(c.pixels.clone());
    }
    let (w, h, rgba) = of.rgba();
    let (sw, sh, small) = downsample(w, h, rgba, OVERLAY_EDGE);
    let pixels = Pixels::new();
    pixels.set(sw, sh, clip_map(&small, v.show_shadows, v.show_highlights));
    *s.session.published.scopes.clip_overlay.borrow_mut() = Some(ClipOverlay {
        of,
        shadows: v.show_shadows,
        highlights: v.show_highlights,
        pixels: pixels.clone(),
    });
    Some(pixels)
}

fn build(of: &Arc<PreviewLook>) -> Scopes {
    let hist = of.histogram.clone();
    let (sw, sh, small) = (of.width, of.height, &of.rgba);
    let image = |iw: usize, ih: usize, data: Vec<u8>| {
        let px = Pixels::new();
        px.set(iw as u32, ih as u32, data);
        px
    };
    let thumb = image(sw as usize, sh as usize, small.clone());
    let cols = sw as usize;
    let wave = image(cols, SCOPE_ROWS, waveform(small, cols, sh as usize));
    let parade = image(cols * 3, SCOPE_ROWS, parade(small, cols, sh as usize));
    let vector = image(VECTOR_SIZE, VECTOR_SIZE, vectorscope(small));
    Scopes {
        of: of.clone(),
        clipping: clipping(&hist),
        hist,
        thumb,
        wave,
        parade,
        vector,
    }
}

pub(crate) fn clipping(h: &Histogram) -> Clipping {
    let total: u32 = h.luma.iter().sum();
    let limit = (total as f32 * CLIP_SHARE).max(1.0) as u32;
    let at = |i: usize| {
        [h.red[i], h.green[i], h.blue[i]]
            .into_iter()
            .any(|n| n >= limit)
    };
    Clipping {
        shadows: at(0),
        highlights: at(255),
    }
}

fn downsample(w: u32, h: u32, rgba: &[u8], edge: u32) -> (u32, u32, Vec<u8>) {
    let step = w.max(h).div_ceil(edge).max(1);
    let (sw, sh) = (w.div_ceil(step), h.div_ceil(step));
    let mut out = Vec::with_capacity((sw * sh * 4) as usize);
    for y in 0..sh {
        for x in 0..sw {
            let i = (((y * step).min(h - 1) * w + (x * step).min(w - 1)) * 4) as usize;
            out.extend_from_slice(&[rgba[i], rgba[i + 1], rgba[i + 2], 255]);
        }
    }
    (sw, sh, out)
}

fn luma(r: u8, g: u8, b: u8) -> f32 {
    crate::export::bt709_luma(f32::from(r), f32::from(g), f32::from(b))
}

fn row_of(v: f32) -> usize {
    SCOPE_ROWS - 1 - ((v / 255.0) * (SCOPE_ROWS - 1) as f32).round() as usize
}

fn shade(count: u32, rows: usize, color: [f32; 3]) -> [u8; 4] {
    let a = 1.0 - (-(count as f32) * DENSITY / rows.max(1) as f32).exp();
    let c = |v: f32| ((0.35 + 0.65 * a) * v * 255.0) as u8;
    [c(color[0]), c(color[1]), c(color[2]), (a * 255.0) as u8]
}

fn paint(counts: &[u32], w: usize, rows: usize, color: impl Fn(usize) -> [f32; 3]) -> Vec<u8> {
    let mut out = vec![0u8; w * SCOPE_ROWS * 4];
    for (i, &n) in counts.iter().enumerate().filter(|(_, n)| **n > 0) {
        let x = i % w;
        out[i * 4..i * 4 + 4].copy_from_slice(&shade(n, rows, color(x)));
    }
    out
}

fn waveform(small: &[u8], cols: usize, rows: usize) -> Vec<u8> {
    let mut counts = vec![0u32; cols * SCOPE_ROWS];
    for (i, p) in small.as_chunks::<4>().0.iter().enumerate() {
        let x = i % cols;
        counts[row_of(luma(p[0], p[1], p[2])) * cols + x] += 1;
    }
    paint(&counts, cols, rows, |_| [0.8, 0.95, 0.85])
}

fn parade(small: &[u8], cols: usize, rows: usize) -> Vec<u8> {
    let w = cols * 3;
    let mut counts = vec![0u32; w * SCOPE_ROWS];
    for (i, p) in small.as_chunks::<4>().0.iter().enumerate() {
        let x = i % cols;
        for c in 0..3 {
            counts[row_of(p[c] as f32) * w + c * cols + x] += 1;
        }
    }
    paint(&counts, w, rows, |x| match x / cols {
        0 => [1.0, 0.35, 0.35],
        1 => [0.4, 1.0, 0.45],
        _ => [0.45, 0.6, 1.0],
    })
}

fn vectorscope(small: &[u8]) -> Vec<u8> {
    let n = VECTOR_SIZE;
    let mut counts = vec![0u32; n * n];
    let mut sums = vec![[0f32; 3]; n * n];
    for p in small.as_chunks::<4>().0.iter() {
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let y = luma(p[0], p[1], p[2]);
        let cb = (b - y) / 1.8556 / 255.0;
        let cr = (r - y) / 1.5748 / 255.0;
        let half = (n / 2) as f32;
        let x = (half + cb * VECTOR_REACH * half).clamp(0.0, (n - 1) as f32) as usize;
        let yy = (half - cr * VECTOR_REACH * half).clamp(0.0, (n - 1) as f32) as usize;
        let i = yy * n + x;
        counts[i] += 1;
        sums[i] = [sums[i][0] + r, sums[i][1] + g, sums[i][2] + b];
    }
    let samples = small.len() / 4;
    let mut out = vec![0u8; n * n * 4];
    for i in (0..n * n).filter(|i| counts[*i] > 0) {
        let k = counts[i] as f32;
        let mean = sums[i].map(|v| v / k / 255.0);
        let peak = mean.iter().copied().fold(0.05, f32::max);
        let color = mean.map(|v| (v / peak).min(1.0));
        out[i * 4..i * 4 + 4].copy_from_slice(&shade(counts[i], samples / n, color));
    }
    out
}

fn clip_map(small: &[u8], shadows: bool, highlights: bool) -> Vec<u8> {
    small
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let rgb = [p[0], p[1], p[2]];
            if highlights && rgb.contains(&255) {
                [255, 40, 40, 220]
            } else if shadows && rgb.contains(&0) {
                [40, 110, 255, 220]
            } else {
                [0, 0, 0, 0]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hist_with(dark: u32, bright: u32, mid: u32) -> Histogram {
        let mut h = Histogram {
            red: [0; 256],
            green: [0; 256],
            blue: [0; 256],
            luma: [0; 256],
        };
        h.red[0] = dark;
        h.green[255] = bright;
        h.luma[128] = mid + dark + bright;
        h
    }

    #[test]
    fn a_handful_of_clipped_pixels_does_not_raise_a_warning_but_a_patch_does() {
        assert_eq!(clipping(&hist_with(1, 1, 100_000)), Clipping::default());
        let c = clipping(&hist_with(500, 0, 100_000));
        assert!(c.shadows && !c.highlights);
        let c = clipping(&hist_with(0, 500, 100_000));
        assert!(!c.shadows && c.highlights);
    }

    #[test]
    fn the_waveform_puts_bright_pixels_at_the_top_and_dark_at_the_bottom() {
        let small = [255, 255, 255, 255, 0, 0, 0, 255];
        let out = waveform(&small, 2, 1);
        let alpha = |x: usize, row: usize| out[(row * 2 + x) * 4 + 3];
        assert!(alpha(0, 0) > 0 && alpha(1, SCOPE_ROWS - 1) > 0);
        assert_eq!(alpha(0, SCOPE_ROWS - 1), 0);
    }

    #[test]
    fn the_vectorscope_puts_grey_at_the_centre_and_red_up_and_left_of_it() {
        let n = VECTOR_SIZE;
        let at = |small: &[u8]| {
            let out = vectorscope(small);
            let i = (0..n * n).find(|i| out[i * 4 + 3] > 0).unwrap();
            (i % n, i / n)
        };
        let (gx, gy) = at(&[128, 128, 128, 255]);
        assert!(gx.abs_diff(n / 2) <= 1 && gy.abs_diff(n / 2) <= 1);
        let (rx, ry) = at(&[255, 0, 0, 255]);
        assert!(
            ry < n / 2 && rx < n / 2,
            "red sits up and to the left: {rx} {ry}"
        );
    }

    #[test]
    fn the_clip_map_marks_highlights_red_and_shadows_blue_only_when_asked() {
        let px = [255, 10, 10, 255, 0, 50, 50, 255, 120, 120, 120, 255];
        let both = clip_map(&px, true, true);
        assert_eq!(&both[0..4], &[255, 40, 40, 220]);
        assert_eq!(&both[4..8], &[40, 110, 255, 220]);
        assert_eq!(both[11], 0);
        assert_eq!(clip_map(&px, false, true)[7], 0, "shadows stay unmarked");
    }
}
