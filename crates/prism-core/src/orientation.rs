use crate::geom::Size;
use image::metadata::Orientation;
use image::{DynamicImage, ImageBuffer, Pixel};

const TILE_SIDE_PX: usize = 32;

#[derive(Clone, Copy)]
struct AxisSwap {
    mirrors_source_x: bool,
    mirrors_source_y: bool,
}

impl AxisSwap {
    fn of(orientation: Orientation) -> Option<AxisSwap> {
        let (mirrors_source_x, mirrors_source_y) = match orientation {
            Orientation::NoTransforms
            | Orientation::FlipHorizontal
            | Orientation::FlipVertical
            | Orientation::Rotate180 => return None,
            Orientation::Rotate90FlipH => (false, false),
            Orientation::Rotate90 => (false, true),
            Orientation::Rotate270 => (true, false),
            Orientation::Rotate270FlipH => (true, true),
        };
        Some(AxisSwap {
            mirrors_source_x,
            mirrors_source_y,
        })
    }
}

#[derive(Clone, Copy)]
struct SourceWalk {
    first: isize,
    per_output_x: isize,
    per_output_y: isize,
}

impl SourceWalk {
    fn over(swap: AxisSwap, width: usize, height: usize) -> SourceWalk {
        let step = |mirrored: bool, stride: usize| {
            let stride = stride as isize;
            if mirrored { -stride } else { stride }
        };
        let start_x = if swap.mirrors_source_x { width - 1 } else { 0 };
        let start_y = if swap.mirrors_source_y { height - 1 } else { 0 };
        SourceWalk {
            first: (start_y * width + start_x) as isize,
            per_output_x: step(swap.mirrors_source_y, width),
            per_output_y: step(swap.mirrors_source_x, 1),
        }
    }

    fn source_index(self, x: usize, y: usize) -> usize {
        (self.first + x as isize * self.per_output_x + y as isize * self.per_output_y) as usize
    }
}

pub fn size_once_upright(stored: Size, orientation: Orientation) -> Size {
    match AxisSwap::of(orientation) {
        Some(_) => Size::new(stored.h, stored.w),
        None => stored,
    }
}

pub fn apply_orientation(image: &mut DynamicImage, orientation: Orientation) {
    let Some(swap) = AxisSwap::of(orientation) else {
        image.apply_orientation(orientation);
        return;
    };
    match image {
        DynamicImage::ImageLuma8(buffer) => swap_buffer_axes::<_, 1>(buffer, swap),
        DynamicImage::ImageLumaA8(buffer) => swap_buffer_axes::<_, 2>(buffer, swap),
        DynamicImage::ImageRgb8(buffer) => swap_buffer_axes::<_, 3>(buffer, swap),
        DynamicImage::ImageRgba8(buffer) => swap_buffer_axes::<_, 4>(buffer, swap),
        DynamicImage::ImageLuma16(buffer) => swap_buffer_axes::<_, 1>(buffer, swap),
        DynamicImage::ImageLumaA16(buffer) => swap_buffer_axes::<_, 2>(buffer, swap),
        DynamicImage::ImageRgb16(buffer) => swap_buffer_axes::<_, 3>(buffer, swap),
        DynamicImage::ImageRgba16(buffer) => swap_buffer_axes::<_, 4>(buffer, swap),
        DynamicImage::ImageRgb32F(buffer) => swap_buffer_axes::<_, 3>(buffer, swap),
        DynamicImage::ImageRgba32F(buffer) => swap_buffer_axes::<_, 4>(buffer, swap),
        other => other.apply_orientation(orientation),
    }
}

fn swap_buffer_axes<P, const CHANNELS: usize>(
    buffer: &mut ImageBuffer<P, Vec<P::Subpixel>>,
    swap: AxisSwap,
) where
    P: Pixel,
    P::Subpixel: Default + Send + Sync,
{
    assert_eq!(usize::from(P::CHANNEL_COUNT), CHANNELS);
    let (width, height) = (buffer.width() as usize, buffer.height() as usize);
    let (turned_width, turned_height) = (height, width);
    let mut turned = vec![P::Subpixel::default(); buffer.as_raw().len()];
    if width > 0 && height > 0 {
        let (source, _) = buffer.as_raw().as_chunks::<CHANNELS>();
        let walk = SourceWalk::over(swap, width, height);
        let (pixels, _) = turned.as_chunks_mut::<CHANNELS>();
        let pixels_per_band = TILE_SIDE_PX * turned_width;
        crate::parallel::for_each_row_in_parallel(
            pixels.chunks_mut(pixels_per_band).collect(),
            pixels_per_band * CHANNELS,
            |band, rows| {
                let first_y = band * TILE_SIDE_PX;
                for tile_x in (0..turned_width).step_by(TILE_SIDE_PX) {
                    let tile_end = turned_width.min(tile_x + TILE_SIDE_PX);
                    for (y, row) in (first_y..).zip(rows.chunks_mut(turned_width)) {
                        for (x, pixel) in (tile_x..).zip(&mut row[tile_x..tile_end]) {
                            *pixel = source[walk.source_index(x, y)];
                        }
                    }
                }
            },
        );
    }
    let color_space = buffer.color_space();
    *buffer = ImageBuffer::from_raw(turned_width as u32, turned_height as u32, turned)
        .expect("turning keeps the number of samples");
    buffer
        .set_color_space(color_space)
        .expect("a buffer accepts the colour space it had");
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Luma, LumaA, Rgb, Rgba};

    const EVERY_ORIENTATION: [Orientation; 8] = [
        Orientation::NoTransforms,
        Orientation::Rotate90,
        Orientation::Rotate180,
        Orientation::Rotate270,
        Orientation::FlipHorizontal,
        Orientation::FlipVertical,
        Orientation::Rotate90FlipH,
        Orientation::Rotate270FlipH,
    ];

    fn numbered<P: Pixel>(
        w: u32,
        h: u32,
        sample: impl Fn(u32) -> P::Subpixel,
    ) -> ImageBuffer<P, Vec<P::Subpixel>> {
        let samples = w * h * u32::from(P::CHANNEL_COUNT);
        ImageBuffer::from_raw(w, h, (0..samples).map(sample).collect()).expect("enough samples")
    }

    fn every_layout(w: u32, h: u32) -> [DynamicImage; 10] {
        let byte = |i: u32| (i % 251) as u8;
        let word = |i: u32| (i % 65_521) as u16;
        let float = |i: u32| i as f32;
        [
            numbered::<Luma<u8>>(w, h, byte).into(),
            numbered::<LumaA<u8>>(w, h, byte).into(),
            numbered::<Rgb<u8>>(w, h, byte).into(),
            numbered::<Rgba<u8>>(w, h, byte).into(),
            numbered::<Luma<u16>>(w, h, word).into(),
            numbered::<LumaA<u16>>(w, h, word).into(),
            numbered::<Rgb<u16>>(w, h, word).into(),
            numbered::<Rgba<u16>>(w, h, word).into(),
            numbered::<Rgb<f32>>(w, h, float).into(),
            numbered::<Rgba<f32>>(w, h, float).into(),
        ]
    }

    #[test]
    fn every_orientation_turns_every_layout_as_the_image_crate_does() {
        let across_tiles_and_threads = [(515, 389), (389, 515)];
        let small = [(1, 1), (1, 7), (7, 1), (5, 3), (32, 33), (64, 31)];
        for (w, h) in small.into_iter().chain(across_tiles_and_threads) {
            for original in every_layout(w, h) {
                for orientation in EVERY_ORIENTATION {
                    let mut ours = original.clone();
                    apply_orientation(&mut ours, orientation);
                    let mut theirs = original.clone();
                    theirs.apply_orientation(orientation);
                    assert!(
                        ours == theirs,
                        "{w}x{h} {:?} {orientation:?}",
                        original.color()
                    );
                }
            }
        }
    }

    #[test]
    fn the_size_once_upright_is_the_size_the_turned_image_has() {
        for orientation in EVERY_ORIENTATION {
            let mut turned = DynamicImage::new_luma8(5, 3);
            apply_orientation(&mut turned, orientation);
            assert_eq!(
                size_once_upright(Size::new(5, 3), orientation),
                Size::new(turned.width(), turned.height()),
                "{orientation:?}"
            );
        }
    }

    #[test]
    fn orientations_that_keep_the_axes_turn_the_buffer_where_it_is() {
        let keeping_the_axes = [
            Orientation::Rotate180,
            Orientation::FlipHorizontal,
            Orientation::FlipVertical,
        ];
        for mut image in every_layout(515, 389) {
            for orientation in keeping_the_axes {
                let before = image.as_bytes().as_ptr();
                apply_orientation(&mut image, orientation);
                assert_eq!(
                    image.as_bytes().as_ptr(),
                    before,
                    "{:?} {orientation:?} took a second buffer",
                    image.color()
                );
            }
        }
    }
}
