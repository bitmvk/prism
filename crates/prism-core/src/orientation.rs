use image::metadata::Orientation;
use image::{DynamicImage, ImageBuffer, Pixel};

const TILE_SIDE_PX: usize = 32;

#[derive(Clone, Copy)]
struct Turn {
    swaps_axes: bool,
    mirrors_source_x: bool,
    mirrors_source_y: bool,
}

impl Turn {
    fn of(orientation: Orientation) -> Option<Turn> {
        let (swaps_axes, mirrors_source_x, mirrors_source_y) = match orientation {
            Orientation::NoTransforms => return None,
            Orientation::FlipHorizontal => (false, true, false),
            Orientation::FlipVertical => (false, false, true),
            Orientation::Rotate180 => (false, true, true),
            Orientation::Rotate90FlipH => (true, false, false),
            Orientation::Rotate90 => (true, false, true),
            Orientation::Rotate270 => (true, true, false),
            Orientation::Rotate270FlipH => (true, true, true),
        };
        Some(Turn {
            swaps_axes,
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
    fn over(turn: Turn, width: usize, height: usize) -> SourceWalk {
        let step = |mirrored: bool, stride: usize| {
            let stride = stride as isize;
            if mirrored { -stride } else { stride }
        };
        let along_x = step(turn.mirrors_source_x, 1);
        let along_y = step(turn.mirrors_source_y, width);
        let start_x = if turn.mirrors_source_x { width - 1 } else { 0 };
        let start_y = if turn.mirrors_source_y { height - 1 } else { 0 };
        let (per_output_x, per_output_y) = if turn.swaps_axes {
            (along_y, along_x)
        } else {
            (along_x, along_y)
        };
        SourceWalk {
            first: (start_y * width + start_x) as isize,
            per_output_x,
            per_output_y,
        }
    }

    fn source_index(self, x: usize, y: usize) -> usize {
        (self.first + x as isize * self.per_output_x + y as isize * self.per_output_y) as usize
    }
}

pub(crate) fn apply_orientation(image: &mut DynamicImage, orientation: Orientation) {
    let Some(turn) = Turn::of(orientation) else {
        return;
    };
    match image {
        DynamicImage::ImageLuma8(buffer) => turn_buffer::<_, 1>(buffer, turn),
        DynamicImage::ImageLumaA8(buffer) => turn_buffer::<_, 2>(buffer, turn),
        DynamicImage::ImageRgb8(buffer) => turn_buffer::<_, 3>(buffer, turn),
        DynamicImage::ImageRgba8(buffer) => turn_buffer::<_, 4>(buffer, turn),
        DynamicImage::ImageLuma16(buffer) => turn_buffer::<_, 1>(buffer, turn),
        DynamicImage::ImageLumaA16(buffer) => turn_buffer::<_, 2>(buffer, turn),
        DynamicImage::ImageRgb16(buffer) => turn_buffer::<_, 3>(buffer, turn),
        DynamicImage::ImageRgba16(buffer) => turn_buffer::<_, 4>(buffer, turn),
        DynamicImage::ImageRgb32F(buffer) => turn_buffer::<_, 3>(buffer, turn),
        DynamicImage::ImageRgba32F(buffer) => turn_buffer::<_, 4>(buffer, turn),
        other => other.apply_orientation(orientation),
    }
}

fn turn_buffer<P, const CHANNELS: usize>(buffer: &mut ImageBuffer<P, Vec<P::Subpixel>>, turn: Turn)
where
    P: Pixel,
    P::Subpixel: Default + Send + Sync,
{
    assert_eq!(usize::from(P::CHANNEL_COUNT), CHANNELS);
    let (width, height) = (buffer.width() as usize, buffer.height() as usize);
    let (turned_width, turned_height) = if turn.swaps_axes {
        (height, width)
    } else {
        (width, height)
    };
    let mut turned = vec![P::Subpixel::default(); buffer.as_raw().len()];
    if width > 0 && height > 0 {
        let (source, _) = buffer.as_raw().as_chunks::<CHANNELS>();
        let walk = SourceWalk::over(turn, width, height);
        let (pixels, _) = turned.as_chunks_mut::<CHANNELS>();
        let pixels_per_band = TILE_SIDE_PX * turned_width;
        crate::util::for_each_row_in_parallel(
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
}
