//! Tests of JPEG files. They are taken apart here, which shows that they say what they should, and also read by the
//! decoder of the `zune-jpeg` crate.

mod decoder;
mod file;
mod info;
mod put;

use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::io::Cursor;

use media_jpeg::{Chroma, EncodeError, Encoder};
use media_picture::{Color, Edges, Format, Frame, Layout, Picture, Range, Sample};
use proptest::prelude::*;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use crate::file::File;

/// Enough for any frame here.
const MOST: u64 = 1 << 28;

/// A picture whose stored samples come from a function of plane, column and row.
fn picture<S: Sample>(
    format: Format,
    hidden: Edges,
    sample: impl Fn(usize, usize, usize) -> S,
) -> Picture {
    let mut frame = Frame::new(format, hidden, MOST).expect("a good format");
    for plane in 0..format.layout.planes() {
        for (y, row) in frame.stored_mut(plane).rows_mut().enumerate() {
            for (x, value) in row.iter_mut().enumerate() {
                *value = sample(plane, x, y);
            }
        }
    }
    frame.into()
}

/// What is shown of each plane of a picture, rows first.
fn shown(picture: &Picture) -> Vec<Vec<i64>> {
    fn of<S: Sample>(frame: &Frame<S>) -> Vec<Vec<i64>> {
        let planes = 0..frame.format().layout.planes();
        let plane = |plane| {
            let samples = frame.plane(plane).rows().flatten().copied();
            samples.map(|sample| i64::from(sample.into())).collect()
        };
        planes.map(plane).collect()
    }
    match picture {
        Picture::Eight(frame) => of(frame),
        Picture::Sixteen(frame) => of(frame),
    }
}

/// A sample of a plane of a file as clause 7 of ITU-T T.871 has it, for the sum of `count` pixels. Only halves are
/// rounded down for the planes of color, not up.
fn converted(plane: usize, [r, g, b]: [i64; 3], count: i64) -> i64 {
    match plane {
        0 => (299 * r + 587 * g + 114 * b + 500 * count).div_euclid(1000 * count),
        1 => 128 + (-299 * r - 587 * g + 886 * b + 886 * count - 1).div_euclid(1772 * count),
        _ => 128 + (701 * r - 587 * g - 114 * b + 701 * count - 1).div_euclid(1402 * count),
    }
}

/// Encodes a picture and checks that each number of the file is the nearest one that it can have. This returns the file.
fn check(picture: &Picture, quality: u8, chroma: Chroma) -> Vec<u8> {
    let encoder = Encoder::new(quality).expect("a good quality");
    let bytes = encoder
        .chroma(chroma)
        .encode(picture)
        .expect("a good picture");
    let file = File::new(&bytes);
    let format = picture.format();
    let (width, height) = (format.width as usize, format.height as usize);
    assert_eq!((file.width, file.height), (width, height));
    assert_eq!(file.planes.len(), format.layout.planes());
    let is_gray = format.layout == Layout::Gray;
    let step = if is_gray || chroma == Chroma::Full {
        1
    } else {
        2
    };
    assert_eq!(file.planes[0].step, step);

    let shown = shown(picture);
    let cosines: [[f64; 8]; 8] = std::array::from_fn(|wave| {
        let scale = if wave == 0 { FRAC_1_SQRT_2 } else { 1.0 };
        std::array::from_fn(|place| {
            let angle = f64::from(u8::try_from((2 * place + 1) * wave).unwrap());
            (angle * PI / 16.0).cos() * scale / 2.0
        })
    });
    for (number, plane) in file.planes.iter().enumerate() {
        let shared = step / plane.step;
        // Beyond the image, its last row and column go on.
        let pixel = |x: usize, y: usize| {
            let at = y.min(height - 1) * width + x.min(width - 1);
            [0, 1, 2].map(|color| shown[if is_gray { 0 } else { color }][at])
        };
        let sample = |x: usize, y: usize| {
            let mut sum = [0; 3];
            for at in 0..shared * shared {
                let pixel = pixel(shared * x + at % shared, shared * y + at / shared);
                (sum.iter_mut().zip(pixel)).for_each(|(sum, value)| *sum += value);
            }
            let count = i64::try_from(shared * shared).unwrap();
            f64::from(i32::try_from(converted(number, sum, count) - 128).unwrap())
        };
        for (index, block) in plane.blocks.iter().enumerate() {
            let (left, top) = (8 * (index % plane.across), 8 * (index / plane.across));
            let samples: [[f64; 8]; 8] =
                std::array::from_fn(|y| std::array::from_fn(|x| sample(left + x, top + y)));
            for (place, (&count, &step)) in block.iter().zip(&plane.steps).enumerate() {
                let (v, u) = (place / 8, place % 8);
                let rows = samples.iter().zip(cosines[v]);
                let ideal: f64 = rows
                    .map(|(row, down)| {
                        let across = row.iter().zip(cosines[u]).map(|(a, b)| a * b);
                        down * across.sum::<f64>()
                    })
                    .sum();
                let away = (f64::from(count * step) - ideal).abs();
                // The second number is how exact the transform is.
                assert!(
                    away <= f64::from(step) / 2.0 + 0.13,
                    "plane {number}, block {index}, {v} {u}: {count} times {step} for {ideal}"
                );
            }
        }
    }
    bytes
}

/// The pixels that another decoder finds in a file, with the samples of each together.
fn decode(file: &[u8], format: &Format) -> Vec<u8> {
    let space = if format.layout == Layout::Gray {
        ColorSpace::Luma
    } else {
        ColorSpace::RGB
    };
    let options = DecoderOptions::default().set_strict_mode(true);
    let options = options.jpeg_set_out_colorspace(space);
    let mut decoder = JpegDecoder::new_with_options(Cursor::new(file), options);
    let pixels = decoder.decode().expect("an image");
    let info = decoder.info().expect("a header");
    let size = (u32::from(info.width), u32::from(info.height));
    assert_eq!(size, (format.width, format.height));
    pixels
}

/// Numbers that look random, the same ones each time.
fn noise(plane: usize, x: usize, y: usize) -> u8 {
    let number = (plane * 7919 + x * 104_729 + y * 1_299_709 + 1).wrapping_mul(0x9E37_79B9);
    number.wrapping_mul(number >> 7).to_le_bytes()[3]
}

proptest! {
    #[test]
    fn numbers_are_the_nearest_ones(
        (width, height) in (1..50_u32, 1..50_u32),
        is_gray: bool,
        is_full: bool,
        is_wide: bool,
        quality in 1..=100_u8,
        // How many bits of the noise are left, how much there is of a slope, and what is hidden.
        (fine, slope) in (0..=8_u32, 0..20_usize),
        hidden in (0..3_u32, 0..3_u32, 0..3_u32, 0..3_u32),
    ) {
        let layout = if is_gray { Layout::Gray } else { Layout::Rgb };
        let format = Format::new(width, height, layout, 8);
        let (left, right, top, bottom) = hidden;
        let hidden = Edges { left, right, top, bottom };
        let sample = |plane, x, y| {
            let noise = u32::from(noise(plane, x, y)) >> (8 - fine);
            let sum = noise + u32::try_from(slope * (x + 2 * y + 30 * plane)).unwrap();
            u8::try_from(sum.min(255)).unwrap()
        };
        let picture = if is_wide {
            picture::<u16>(format, hidden, |plane, x, y| sample(plane, x, y).into())
        } else {
            picture::<u8>(format, hidden, sample)
        };
        check(&picture, quality, if is_full { Chroma::Full } else { Chroma::Half });
    }

    #[test]
    fn numbers_are_the_nearest_ones_for_black_and_white(
        pixels in prop::collection::vec(0..8_u8, 256),
        is_full: bool,
    ) {
        // Each color is there or not. This makes for the largest numbers.
        let format = Format::new(16, 16, Layout::Rgb, 8);
        let picture = picture::<u8>(format, Edges::default(), |plane, x, y| {
            if pixels[16 * y + x] >> plane & 1 == 1 { 255 } else { 0 }
        });
        check(&picture, 100, if is_full { Chroma::Full } else { Chroma::Half });
    }
}

#[test]
fn another_decoder_sees_the_picture() {
    // Colors change slowly, so that sharing them loses little.
    let colors = |plane: usize, x: usize, y: usize| -> u8 {
        let sample = [40 + x, 200 - y, 100 + usize::midpoint(x, y)][plane]
            + usize::from(noise(0, x, y) >> 6);
        u8::try_from(sample).unwrap()
    };
    for (layout, chroma) in [
        (Layout::Gray, Chroma::Half),
        (Layout::Rgb, Chroma::Half),
        (Layout::Rgb, Chroma::Full),
    ] {
        for (width, height) in [(1, 1), (8, 8), (17, 9), (150, 101)] {
            let format = Format::new(width, height, layout, 8);
            let picture = picture::<u8>(format, Edges::default(), colors);
            let pixels = decode(&check(&picture, 100, chroma), &format);
            let shown = shown(&picture);
            assert_eq!(pixels.len(), shown.len() * shown[0].len());
            for (at, &found) in pixels.iter().enumerate() {
                let expected = shown[at % shown.len()][at / shown.len()];
                let away = (i64::from(found) - expected).abs();
                assert!(
                    away <= 4,
                    "{format:?} {chroma:?}, {at}: {found} for {expected}"
                );
            }
        }
    }
}

#[test]
fn pure_colors_stay_as_they_are_where_they_can() {
    // The others are between two steps, or would need half a step more than there is.
    for (color, expected) in [
        ([0, 0, 0], [0, 0, 0]),
        ([255, 0, 0], [254, 0, 0]),
        ([0, 255, 0], [0, 255, 1]),
        ([255, 255, 0], [255, 255, 0]),
        ([0, 0, 255], [0, 0, 254]),
        ([255, 0, 255], [255, 0, 254]),
        ([0, 255, 255], [0, 255, 255]),
        ([255, 255, 255], [255, 255, 255]),
    ] {
        let format = Format::new(8, 8, Layout::Rgb, 8);
        let picture = picture::<u8>(format, Edges::default(), |plane, _, _| color[plane]);
        for chroma in [Chroma::Half, Chroma::Full] {
            let pixels = decode(&check(&picture, 100, chroma), &format);
            assert_eq!(pixels, expected.repeat(64), "{color:?}");
        }
    }
}

#[test]
fn a_file_is_these_bytes() {
    let format = Format::new(8, 8, Layout::Gray, 8);
    let gray = picture::<u8>(format, Edges::default(), |_, _, _| 128);
    let file = Encoder::new(50).unwrap().encode(&gray).unwrap();
    let expected = [
        &b"\xFF\xD8\xFF\xE0\x00\x10JFIF\0\x01\x02\0\0\x01\0\x01\0\0"[..],
        // The steps of table K.1.
        b"\xFF\xDB\x00\x43\x00",
        &[
            16, 11, 12, 14, 12, 10, 16, 14, 13, 14, 18, 17, 16, 19, 24, 40,
        ],
        &[
            26, 24, 22, 22, 24, 49, 35, 37, 29, 40, 58, 51, 61, 60, 57, 51,
        ],
        &[
            56, 55, 64, 72, 92, 78, 64, 68, 87, 69, 55, 56, 80, 109, 81, 87,
        ],
        &[
            95, 98, 103, 104, 103, 62, 77, 113, 121, 112, 100, 120, 92, 101, 103, 99,
        ],
        // 8 by 8, with one plane.
        b"\xFF\xC0\x00\x0B\x08\x00\x08\x00\x08\x01\x01\x11\x00",
        // One code of one bit in each table: "the same as before", and "the rest is zeros".
        b"\xFF\xC4\x00\x14\x00\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x00",
        b"\xFF\xC4\x00\x14\x10\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x00",
        b"\xFF\xDA\x00\x08\x01\x01\x00\x00\x3F\x00",
        // Both codes, and ones to fill the byte.
        b"\x3F\xFF\xD9",
    ];
    assert_eq!(file, expected.concat());
}

/// The scale is that of libjpeg. These are the sums of all steps that it writes for brightness and for color, and the first
/// of each.
#[test]
fn steps_get_smaller_with_quality() {
    let format = Format::new(8, 8, Layout::Rgb, 8);
    let gray = picture::<u8>(format, Edges::default(), |_, _, _| 128);
    for (quality, sums, firsts) in [
        (1, [16320, 16320], [255, 255]),
        (3, [15946, 16320], [255, 255]),
        (10, [12560, 15110], [80, 85]),
        (37, [4976, 7447], [22, 23]),
        (49, [3755, 5614], [16, 17]),
        (50, [3688, 5505], [16, 17]),
        (51, [3621, 5396], [16, 17]),
        (75, [1858, 2780], [8, 9]),
        (90, [736, 1110], [3, 3]),
        (97, [221, 333], [1, 1]),
        (100, [64, 64], [1, 1]),
    ] {
        let file = File::new(&check(&gray, quality, Chroma::Half));
        let [first, second, third] = &file.planes[..] else {
            panic!("three planes")
        };
        let found = [first, second].map(|plane| plane.steps.iter().sum::<i32>());
        assert_eq!(found, sums, "{quality}");
        assert_eq!([first.steps[0], second.steps[0]], firsts, "{quality}");
        assert_eq!(second.steps, third.steps);
    }
}

/// Those of table K.2, which are the ones for 50. The table for brightness is in [`a_file_is_these_bytes`].
#[test]
fn steps_for_color_are_those_of_the_standard() {
    let format = Format::new(8, 8, Layout::Rgb, 8);
    let gray = picture::<u8>(format, Edges::default(), |_, _, _| 128);
    let file = File::new(&check(&gray, 50, Chroma::Full));
    let mut expected = [99; 64];
    for (row, steps) in [
        [17, 18, 24, 47],
        [18, 21, 26, 66],
        [24, 26, 56, 99],
        [47, 66, 99, 99],
    ]
    .iter()
    .enumerate()
    {
        expected[8 * row..][..4].copy_from_slice(steps);
    }
    assert_eq!(file.planes[1].steps, expected);
}

#[test]
fn sides_can_be_longer_than_a_byte_says() {
    for (width, height) in [(300, 1), (1, 300), (513, 258)] {
        let format = Format::new(width, height, Layout::Gray, 8);
        check(
            &picture::<u8>(format, Edges::default(), noise),
            90,
            Chroma::Half,
        );
    }
}

#[test]
fn colors_are_half_as_fine_if_nothing_is_said() {
    let format = Format::new(16, 16, Layout::Rgb, 8);
    let picture = picture::<u8>(format, Edges::default(), noise);
    let encoder = Encoder::new(90).unwrap();
    let file = encoder.encode(&picture).unwrap();
    assert_eq!(file, check(&picture, 90, Chroma::Half));
}

#[test]
fn samples_with_too_many_bits_are_the_largest_ones() {
    let format = Format::new(16, 16, Layout::Rgb, 8);
    let encoder = Encoder::new(100).unwrap();
    let encode = |most: u16| {
        let sample = |plane, x, y| if noise(plane, x, y) > 127 { most } else { 0 };
        encoder.encode(&picture::<u16>(format, Edges::default(), sample))
    };
    assert_eq!(encode(u16::MAX), encode(255));
}

#[test]
fn what_would_look_wrong_is_refused() {
    let encoder = Encoder::new(90).unwrap();
    let refusal = |format: Format| {
        let gray = picture::<u16>(format, Edges::default(), |_, _, _| 0);
        encoder.encode(&gray).err()
    };
    let format = Format::new(4, 4, Layout::Rgb, 8);
    let with = |color| {
        let mut format = format;
        format.color = color;
        format
    };
    assert_eq!(refusal(format), None);
    // What is said fits sRGB, even if not all is.
    let part = |primaries, transfer, range| Color {
        primaries,
        transfer,
        range,
        ..Color::UNKNOWN
    };
    for color in [
        Color::SRGB,
        part(1, Color::UNSPECIFIED, Range::Unspecified),
        part(Color::UNSPECIFIED, 13, Range::Unspecified),
        part(Color::UNSPECIFIED, Color::UNSPECIFIED, Range::Full),
    ] {
        assert_eq!(refusal(with(color)), None, "{color:?}");
    }

    let video = Format::new(4, 4, Layout::Yuv420, 8);
    assert_eq!(refusal(video), Some(EncodeError::Layout(Layout::Yuv420)));
    let deep = Format::new(4, 4, Layout::Rgb, 10);
    assert_eq!(refusal(deep), Some(EncodeError::Bits(10)));
    for color in [
        part(9, 13, Range::Full),
        part(5, 13, Range::Full),
        part(6, Color::UNSPECIFIED, Range::Unspecified),
        part(1, 16, Range::Full),
        part(1, 1, Range::Full),
        part(Color::UNSPECIFIED, 1, Range::Unspecified),
        part(1, 13, Range::Limited),
        part(Color::UNSPECIFIED, Color::UNSPECIFIED, Range::Limited),
    ] {
        assert_eq!(refusal(with(color)), Some(EncodeError::Color(color)));
    }
    for (width, height) in [(65_536, 1), (1, 65_536)] {
        let long = Format::new(width, height, Layout::Gray, 8);
        assert_eq!(refusal(long), Some(EncodeError::TooLarge(65_536)));
    }
    for (width, height) in [(65_535, 1), (1, 65_535)] {
        let longest = Format::new(width, height, Layout::Gray, 8);
        assert_eq!(refusal(longest), None);
    }

    for quality in [0, 101] {
        assert_eq!(
            Encoder::new(quality).err(),
            Some(EncodeError::Quality(quality))
        );
    }
}
