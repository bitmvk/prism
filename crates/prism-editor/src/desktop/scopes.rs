use super::Side;
use crate::State;
use crate::editor::Histogram;
use crate::readback::{OffTheUiThread, PreviewConsumers, PreviewLook};
use rune::Pixels;
use std::sync::Arc;

const SCOPE_ROWS: usize = 128;
const VECTOR_SIZE: usize = 128;
const VECTOR_REACH: f32 = 1.9;
const CLIP_SHARE: f32 = 0.0005;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClipMarks {
    pub(crate) shadows: bool,
    pub(crate) highlights: bool,
}

impl ClipMarks {
    pub(crate) fn any(self) -> bool {
        self.shadows || self.highlights
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LookConsumers {
    pub(crate) scope: Option<Mode>,
}

impl LookConsumers {
    pub(crate) const NONE: Self = Self { scope: None };

    pub(crate) fn any(self) -> bool {
        self != Self::NONE
    }

    fn graph(self) -> Option<Mode> {
        self.scope.filter(|m| *m != Mode::Histogram)
    }

    fn covered_by(self, built: Self) -> bool {
        self.graph().is_none_or(|m| built.graph() == Some(m))
    }
}

pub(crate) fn look_consumers(s: &State) -> LookConsumers {
    if s.phone() {
        return LookConsumers::NONE;
    }
    let scopes_shown = match s.tablet() {
        true => {
            crate::tablet::Drawer::of(s) == Some(crate::tablet::Drawer::Layers)
                && !s.session.stage.chrome_hidden
        }
        false => s.desk.sides.shown(Side::Right),
    };
    LookConsumers {
        scope: scopes_shown.then_some(s.desk.scope.mode),
    }
}

pub(crate) struct BuiltFromTheLook {
    of: Arc<PreviewLook>,
    built_for: LookConsumers,
    graph: Option<Pixels>,
}

impl BuiltFromTheLook {
    pub(crate) fn build(
        of: Arc<PreviewLook>,
        built_for: LookConsumers,
        _: &OffTheUiThread,
    ) -> Self {
        let image = |iw: usize, ih: usize, data: Vec<u8>| {
            let px = Pixels::new();
            px.set(iw as u32, ih as u32, data);
            px
        };
        let (sw, sh, small) = (of.width as usize, of.height as usize, &of.rgba);
        let graph = built_for.graph().map(|mode| match mode {
            Mode::Wave => image(sw, SCOPE_ROWS, waveform(small, sw, sh)),
            Mode::Parade => image(sw * 3, SCOPE_ROWS, parade(small, sw, sh)),
            Mode::Vector | Mode::Histogram => image(VECTOR_SIZE, VECTOR_SIZE, vectorscope(small)),
        });
        Self {
            of,
            built_for,
            graph,
        }
    }

    fn shows(&self, look: &Arc<PreviewLook>, wanted: LookConsumers) -> bool {
        Arc::ptr_eq(&self.of, look) && wanted.covered_by(self.built_for)
    }
}

pub(crate) struct Scopes {
    pub(crate) hist: Arc<Histogram>,
    graph: Option<(Mode, Pixels)>,
}

impl Scopes {
    pub(crate) fn graph(&self, mode: Mode) -> Option<&Pixels> {
        self.graph
            .as_ref()
            .filter(|(m, _)| *m == mode)
            .map(|(_, px)| px)
    }
}

fn published(s: &State) -> Option<&Arc<PreviewLook>> {
    s.session.published.look.as_ref().filter(|_| s.has_preview)
}

fn built(s: &State) -> Option<&BuiltFromTheLook> {
    let look = published(s)?;
    s.session
        .published
        .built
        .as_ref()
        .filter(|b| Arc::ptr_eq(&b.of, look))
}

pub(crate) fn preview_consumers(s: &State) -> PreviewConsumers {
    let scopes_are_on_the_side = !s.phone();
    let shown = look_consumers(s);
    PreviewConsumers {
        shown,
        look_once_settled: scopes_are_on_the_side || s.shell_shows_the_histogram,
    }
}

pub(crate) fn show_clipping(s: &mut State, shadows: bool, highlights: bool) {
    s.desk.scope.show_shadows = shadows;
    s.desk.scope.show_highlights = highlights;
}

pub(crate) fn scopes(s: &State) -> Option<Scopes> {
    let look = published(s)?;
    let built = built(s);
    Some(Scopes {
        hist: look.histogram.clone(),
        graph: built.and_then(|b| Some((b.built_for.graph()?, b.graph.clone()?))),
    })
}

pub(crate) fn clip_marks_shown(s: &State) -> Option<ClipMarks> {
    let wanted = ClipMarks {
        shadows: s.desk.scope.show_shadows,
        highlights: s.desk.scope.show_highlights,
    };
    (!s.phone() && s.has_preview && wanted.any()).then_some(wanted)
}

pub(crate) fn build_what_the_look_shows(s: &mut State) -> crate::Needs {
    let landed = s.session.jobs.look_builds.take();
    let shown_now = landed.is_some_and(|b| {
        let current = published(s).is_some_and(|look| Arc::ptr_eq(&b.of, look));
        if current {
            s.session.published.built = Some(b);
        }
        current
    });
    let wanted = look_consumers(s);
    if let Some(look) = published(s).cloned()
        && wanted.any()
        && !s.session.jobs.look_builds.in_flight()
    {
        let shows = s
            .session
            .published
            .built
            .as_ref()
            .is_some_and(|b| b.shows(&look, wanted));
        if !shows {
            s.session.jobs.look_builds.request(move || {
                BuiltFromTheLook::build(look, wanted, &OffTheUiThread::on_this_worker())
            });
        }
    }
    crate::Needs::rebuild_if(shown_now)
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
}
