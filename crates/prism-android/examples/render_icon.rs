use image::{Rgba, RgbaImage};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;

type Rgb = [f32; 3];

#[derive(Clone, Copy)]
struct Point {
    x: f32,
    y: f32,
}

const ADAPTIVE_CANVAS_DP: f32 = 108.0;
const VISIBLE_DP: f32 = 72.0;
const LEGACY_ICON_DP: f32 = 48.0;
const DENSITIES: [(&str, f32); 5] = [
    ("mdpi", 1.0),
    ("hdpi", 1.5),
    ("xhdpi", 2.0),
    ("xxhdpi", 3.0),
    ("xxxhdpi", 4.0),
];
const IOS_PX: u32 = 1024;
const STORE_PX: u32 = 512;
const LEGACY_CORNER_PER_WIDTH: f32 = 0.22;

const CENTER: Point = Point { x: 54.0, y: 56.0 };
const CORNER_RADIUS: f32 = 4.5;
const HALF_FRAME_WIDTH: f32 = 2.8;
const REFRACTION_REACH: f32 = 3.0;
const REFRACTION_PER_CHANNEL: Rgb = [0.82, 1.0, 1.18];
const MONOCHROME_GAP: f32 = 1.5;
const GLOW_STRENGTH: f32 = 0.05;
const GLOW_REACH: f32 = 7.0;
const HIGHLIGHT_TINT: f32 = 0.25;
const LIGHT_FROM: Point = Point { x: -0.55, y: -0.83 };
const SAMPLES_PER_AXIS: u32 = 8;
const TONE_SHOULDER: f32 = 0.75;

const BACKDROP_CENTER: Point = Point { x: 54.0, y: 50.0 };
const BACKDROP_FADE: (f32, f32) = (5.0, 60.0);
const BACKDROP_COLOR: u32 = 0x14151d;

struct Frame {
    circumradius: f32,
    turn_deg: f32,
    color: u32,
    tinted_brightness: f32,
}

const FRAMES_OUTER_TO_INNER: [Frame; 3] = [
    Frame {
        circumradius: 23.5,
        turn_deg: 0.0,
        color: 0xff1f2e,
        tinted_brightness: 0.16,
    },
    Frame {
        circumradius: 18.5,
        turn_deg: 14.0,
        color: 0x12f858,
        tinted_brightness: 0.30,
    },
    Frame {
        circumradius: 13.5,
        turn_deg: 28.0,
        color: 0x2440ff,
        tinted_brightness: 0.62,
    },
];

#[derive(Clone, Copy)]
enum Look {
    Color,
    ColorOnTransparent,
    TintableGrayscale,
    Monochrome,
}

#[derive(Clone, Copy)]
enum Mask {
    Square,
    Rounded,
    Circle,
}

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| a[i] * (1.0 - t) + b[i] * t)
}

fn linear_from_hex(hex: u32) -> Rgb {
    [16, 8, 0].map(|shift| {
        let encoded = (hex >> shift & 0xff) as f32 / 255.0;
        if encoded <= 0.04045 {
            encoded / 12.92
        } else {
            ((encoded + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn tone_mapped_srgb(linear: f32) -> f32 {
    let headroom = 1.0 - TONE_SHOULDER;
    let x = linear.max(0.0);
    let mapped = if x < TONE_SHOULDER {
        x
    } else {
        TONE_SHOULDER + headroom * (1.0 - (-(x - TONE_SHOULDER) / headroom).exp())
    };
    if mapped <= 0.0031308 {
        12.92 * mapped
    } else {
        1.055 * mapped.powf(1.0 / 2.4) - 0.055
    }
}

impl Frame {
    fn corners(&self) -> [Point; 3] {
        [0.0, 120.0, 240.0].map(|step: f32| {
            let angle = (-90.0 + self.turn_deg + step).to_radians();
            Point {
                x: CENTER.x + self.circumradius * angle.cos(),
                y: CENTER.y + self.circumradius * angle.sin(),
            }
        })
    }

    fn distance_to_outline(&self, p: Point) -> f32 {
        let corners = self.corners();
        let mut nearest = f32::MAX;
        let mut inside = true;
        for i in 0..3 {
            let (a, b) = (corners[i], corners[(i + 1) % 3]);
            let edge = Point {
                x: b.x - a.x,
                y: b.y - a.y,
            };
            let from_a = Point {
                x: p.x - a.x,
                y: p.y - a.y,
            };
            let along = ((from_a.x * edge.x + from_a.y * edge.y)
                / (edge.x * edge.x + edge.y * edge.y))
                .clamp(0.0, 1.0);
            nearest = nearest.min((from_a.x - edge.x * along).hypot(from_a.y - edge.y * along));
            inside &= edge.x * from_a.y - edge.y * from_a.x >= 0.0;
        }
        (if inside { -nearest } else { nearest }) - CORNER_RADIUS
    }

    fn distance_to_band(&self, p: Point) -> f32 {
        (self.distance_to_outline(p) + HALF_FRAME_WIDTH).abs() - HALF_FRAME_WIDTH
    }

    fn outward_normal(&self, p: Point) -> Point {
        let step = 0.05;
        let x = self.distance_to_band(Point { x: p.x + step, ..p })
            - self.distance_to_band(Point { x: p.x - step, ..p });
        let y = self.distance_to_band(Point { y: p.y + step, ..p })
            - self.distance_to_band(Point { y: p.y - step, ..p });
        let length = x.hypot(y).max(1e-6);
        Point {
            x: x / length,
            y: y / length,
        }
    }

    fn light(&self, look: Look) -> Rgb {
        match look {
            Look::TintableGrayscale => [self.tinted_brightness; 3],
            _ => linear_from_hex(self.color),
        }
    }
}

fn highlight(normal: Point, distance: f32, edge_closeness: f32) -> f32 {
    let facing_light = LIGHT_FROM.x * normal.x + LIGHT_FROM.y * normal.y;
    let rim = smoothstep(-1.5, -0.55, distance) * (1.0 - smoothstep(-0.35, 0.0, distance));
    let body = edge_closeness * edge_closeness;
    facing_light.clamp(0.0, 1.0).powi(2) * (0.95 * rim + 0.30 * body)
        + (-facing_light).clamp(0.0, 1.0).powi(3) * (0.6 * rim + 0.18 * body)
        + 0.12 * rim
}

fn backdrop(p: Point, look: Look) -> Rgb {
    match look {
        Look::Color => {
            let from_center = (p.x - BACKDROP_CENTER.x).hypot(p.y - BACKDROP_CENTER.y);
            let fade = smoothstep(BACKDROP_FADE.0, BACKDROP_FADE.1, from_center);
            mix(linear_from_hex(BACKDROP_COLOR), [0.0; 3], fade)
        }
        _ => [0.0; 3],
    }
}

fn glass_light(p: Point, look: Look) -> Rgb {
    let mut bend = Point { x: 0.0, y: 0.0 };
    let mut light = backdrop(p, look);
    for frame in &FRAMES_OUTER_TO_INNER {
        let distance = frame.distance_to_band(p);
        if distance >= 0.0 {
            continue;
        }
        let normal = frame.outward_normal(p);
        let edge_closeness = (1.0 + distance / HALF_FRAME_WIDTH).clamp(0.0, 1.0);
        let strength = edge_closeness.powi(3) * REFRACTION_REACH;
        bend.x -= normal.x * strength;
        bend.y -= normal.y * strength;
        let shine = mix([1.0; 3], frame.light(look), HIGHLIGHT_TINT);
        let amount = highlight(normal, distance, edge_closeness);
        light = std::array::from_fn(|i| light[i] + shine[i] * amount);
    }
    let falloff_down_the_glass = 1.0 - 0.22 * ((p.y - 40.0) / 45.0).clamp(0.0, 1.0);
    for frame in &FRAMES_OUTER_TO_INNER {
        let here = frame.distance_to_band(p);
        let covered = 1.0 - smoothstep(-0.12, 0.12, here);
        let glow = GLOW_STRENGTH * (-here.max(0.0) / GLOW_REACH).exp();
        let color = frame.light(look);
        for channel in 0..3 {
            let reach = REFRACTION_PER_CHANNEL[channel];
            let seen_through = frame.distance_to_band(Point {
                x: p.x + bend.x * reach,
                y: p.y + bend.y * reach,
            });
            let body = covered * (0.35 + 0.65 * (1.0 - smoothstep(-0.6, 0.6, seen_through)));
            light[channel] +=
                color[channel] * (body * falloff_down_the_glass + glow * (1.0 - body));
        }
    }
    light
}

fn monochrome_coverage(p: Point) -> f32 {
    FRAMES_OUTER_TO_INNER
        .iter()
        .rev()
        .map(|frame| frame.distance_to_band(p))
        .find(|distance| *distance < MONOCHROME_GAP)
        .map_or(0.0, |distance| if distance < 0.0 { 1.0 } else { 0.0 })
}

fn pixel(look: Look, samples: &[Point]) -> [f32; 4] {
    let average = |shade: &dyn Fn(Point) -> Rgb| -> Rgb {
        let sum = samples.iter().fold([0.0; 3], |sum, p| {
            let shaded = shade(*p);
            std::array::from_fn(|i| sum[i] + shaded[i])
        });
        sum.map(|channel: f32| channel / samples.len() as f32)
    };
    let displayed = |p| glass_light(p, look).map(tone_mapped_srgb);
    match look {
        Look::Monochrome => {
            let [coverage, ..] = average(&|p| [monochrome_coverage(p); 3]);
            [1.0, 1.0, 1.0, coverage]
        }
        Look::ColorOnTransparent => {
            let [r, g, b] = average(&displayed);
            let alpha = r.max(g).max(b);
            let [r, g, b] = [r, g, b].map(|channel| channel / alpha.max(f32::MIN_POSITIVE));
            [r, g, b, alpha]
        }
        Look::Color | Look::TintableGrayscale => {
            let [r, g, b] = average(&displayed);
            [r, g, b, 1.0]
        }
    }
}

fn mask_coverage(mask: Mask, x: u32, y: u32, px: u32) -> f32 {
    let half = px as f32 / 2.0;
    let radius = match mask {
        Mask::Square => return 1.0,
        Mask::Rounded => px as f32 * LEGACY_CORNER_PER_WIDTH,
        Mask::Circle => half,
    };
    let past_corner_center = |at: u32| ((at as f32 + 0.5 - half).abs() - (half - radius)).max(0.0);
    (radius - past_corner_center(x).hypot(past_corner_center(y)) + 0.5).clamp(0.0, 1.0)
}

fn render(look: Look, mask: Mask, span_dp: f32, px: u32) -> RgbaImage {
    let origin = (ADAPTIVE_CANVAS_DP - span_dp) / 2.0;
    let dp_per_sample = span_dp / (px * SAMPLES_PER_AXIS) as f32;
    let at = |index: u32| origin + (index as f32 + 0.5) * dp_per_sample;
    let shade_row = |y: u32| -> Vec<Rgba<u8>> {
        (0..px)
            .map(|x| {
                let samples: Vec<Point> = (0..SAMPLES_PER_AXIS * SAMPLES_PER_AXIS)
                    .map(|i| Point {
                        x: at(x * SAMPLES_PER_AXIS + i % SAMPLES_PER_AXIS),
                        y: at(y * SAMPLES_PER_AXIS + i / SAMPLES_PER_AXIS),
                    })
                    .collect();
                let [r, g, b, a] = pixel(look, &samples);
                let a = a * mask_coverage(mask, x, y, px);
                Rgba([r, g, b, a].map(|channel| (channel * 255.0).round() as u8))
            })
            .collect()
    };
    let workers = thread::available_parallelism().map_or(1, |n| n.get() as u32);
    let mut image = RgbaImage::new(px, px);
    thread::scope(|scope| {
        let interleaved_rows: Vec<_> = (0..workers)
            .map(|worker| {
                let shade_row = &shade_row;
                scope.spawn(move || {
                    (worker..px)
                        .step_by(workers as usize)
                        .map(|y| (y, shade_row(y)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for rows in interleaved_rows {
            for (y, row) in rows.join().expect("a render worker finishes") {
                for (x, rgba) in row.into_iter().enumerate() {
                    image.put_pixel(x as u32, y, rgba);
                }
            }
        }
    });
    image
}

fn frame_as_svg_layer(frame: &Frame) -> String {
    let px_per_dp = IOS_PX as f32 / VISIBLE_DP;
    let origin = (ADAPTIVE_CANVAS_DP - VISIBLE_DP) / 2.0;
    let radius = CORNER_RADIUS - HALF_FRAME_WIDTH;
    let mut path = String::new();
    for (i, corner) in frame.corners().into_iter().enumerate() {
        let outward = -90.0 + frame.turn_deg + 120.0 * i as f32;
        let [(x0, y0), (x1, y1)] = [outward - 60.0, outward + 60.0].map(|deg| {
            let (sin, cos) = deg.to_radians().sin_cos();
            (
                (corner.x + radius * cos - origin) * px_per_dp,
                (corner.y + radius * sin - origin) * px_per_dp,
            )
        });
        let command = if i == 0 { 'M' } else { 'L' };
        let r = radius * px_per_dp;
        write!(
            path,
            "{command}{x0:.2} {y0:.2} A{r:.2} {r:.2} 0 0 1 {x1:.2} {y1:.2} "
        )
        .expect("writing to a string succeeds");
    }
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {IOS_PX} {IOS_PX}\">\
         <path d=\"{path}Z\" fill=\"none\" stroke=\"#{:06X}\" stroke-width=\"{:.2}\"/></svg>\n",
        frame.color,
        2.0 * HALF_FRAME_WIDTH * px_per_dp
    )
}

fn save(image: RgbaImage, path: PathBuf) {
    image
        .save(&path)
        .unwrap_or_else(|e| panic!("{} is written: {e}", path.display()));
}

fn write_android_resources(res: &Path) {
    for (density, px_per_dp) in DENSITIES {
        let dir = res.join(format!("mipmap-{density}"));
        let adaptive_px = (ADAPTIVE_CANVAS_DP * px_per_dp) as u32;
        let legacy_px = (LEGACY_ICON_DP * px_per_dp) as u32;
        for (name, look, mask, span_dp, px) in [
            (
                "ic_launcher_foreground",
                Look::Color,
                Mask::Square,
                ADAPTIVE_CANVAS_DP,
                adaptive_px,
            ),
            (
                "ic_launcher_monochrome",
                Look::Monochrome,
                Mask::Square,
                ADAPTIVE_CANVAS_DP,
                adaptive_px,
            ),
            (
                "ic_launcher",
                Look::Color,
                Mask::Rounded,
                VISIBLE_DP,
                legacy_px,
            ),
            (
                "ic_launcher_round",
                Look::Color,
                Mask::Circle,
                VISIBLE_DP,
                legacy_px,
            ),
        ] {
            save(
                render(look, mask, span_dp, px),
                dir.join(format!("{name}.png")),
            );
        }
    }
}

fn write_store_and_ios_sources(res_src: &Path) {
    let ios = res_src.join("ios");
    fs::create_dir_all(&ios).expect("the ios folder can be made");
    for (path, look, mask, px) in [
        (
            res_src.join("icon-512.png"),
            Look::Color,
            Mask::Rounded,
            STORE_PX,
        ),
        (
            res_src.join("play-store-512.png"),
            Look::Color,
            Mask::Square,
            STORE_PX,
        ),
        (
            ios.join("icon-default.png"),
            Look::Color,
            Mask::Square,
            IOS_PX,
        ),
        (
            ios.join("icon-dark.png"),
            Look::ColorOnTransparent,
            Mask::Square,
            IOS_PX,
        ),
        (
            ios.join("icon-tinted.png"),
            Look::TintableGrayscale,
            Mask::Square,
            IOS_PX,
        ),
    ] {
        save(render(look, mask, VISIBLE_DP, px), path);
    }
    for (frame, name) in FRAMES_OUTER_TO_INNER
        .iter()
        .zip(["outer", "middle", "inner"])
    {
        fs::write(
            ios.join(format!("layer-{name}.svg")),
            frame_as_svg_layer(frame),
        )
        .expect("the layer is written");
    }
}

fn main() {
    let android_crate = Path::new(env!("CARGO_MANIFEST_DIR"));
    write_android_resources(&android_crate.join("res"));
    write_store_and_ios_sources(&android_crate.join("res-src"));
}
