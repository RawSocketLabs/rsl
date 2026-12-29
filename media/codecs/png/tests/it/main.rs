//! Tests of PNG files, which are also read by the decoder of the `png` crate. It is told to check all of their checksums.

mod decoder;
mod info;
mod put;

use std::io::Cursor;

use media_picture::{Color, Edges, Format, Frame, Layout, Picture, Range, Sample};
use media_png::{EncodeError, Encoder};
use png::{BitDepth, ColorType, DecodeOptions, Decoder, ScaledFloat};
use proptest::prelude::*;

/// Enough for any frame here.
const MOST: u64 = 1 << 28;

/// What another decoder finds in a file.
#[derive(Debug, PartialEq)]
struct Image {
    width: u32,
    height: u32,
    color: ColorType,
    depth: BitDepth,
    bytes: Vec<u8>,
}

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

/// The bytes that a decoder should give for it: each pixel's samples together, the high byte of each first.
fn expected(picture: &Picture, alpha: Option<&Picture>) -> Vec<u8> {
    fn sample(picture: &Picture, plane: usize, x: usize, y: usize) -> u16 {
        match picture {
            Picture::Eight(frame) => frame.plane(plane).row(y)[x].into(),
            Picture::Sixteen(frame) => frame.plane(plane).row(y)[x],
        }
    }
    let format = picture.format();
    let mut bytes = Vec::new();
    for y in 0..format.height as usize {
        for x in 0..format.width as usize {
            let colors = (0..format.layout.planes()).map(|plane| sample(picture, plane, x, y));
            for sample in colors.chain(alpha.map(|alpha| sample(alpha, 0, x, y))) {
                let [high, low] = sample.to_be_bytes();
                if format.luma_bits == 16 {
                    bytes.push(high);
                }
                bytes.push(low);
            }
        }
    }
    bytes
}

/// Decodes a file.
fn decode(file: &[u8]) -> Image {
    let mut options = DecodeOptions::default();
    options.set_ignore_checksums(false);
    options.set_skip_ancillary_crc_failures(false);
    let decoder = Decoder::new_with_options(Cursor::new(file), options);
    let mut reader = decoder.read_info().expect("a header");
    let mut bytes = vec![0; reader.output_buffer_size().expect("a size")];
    let info = reader.next_frame(&mut bytes).expect("an image");
    reader.finish().expect("an end");
    Image {
        width: info.width,
        height: info.height,
        color: info.color_type,
        depth: info.bit_depth,
        bytes,
    }
}

/// The type and data of each chunk of a file.
fn chunks(file: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut rest = &file[8..];
    let mut chunks = Vec::new();
    while let Some((length, more)) = rest.split_first_chunk() {
        let (kind, more) = more.split_at(4);
        let (data, more) = more.split_at(u32::from_be_bytes(*length) as usize);
        chunks.push((kind, data));
        rest = &more[4..];
    }
    chunks
}

/// Encodes a picture, compares what comes back, and returns the file.
fn check(picture: &Picture, alpha: Option<&Picture>) -> Vec<u8> {
    let format = picture.format();
    let file = match alpha {
        Some(alpha) => Encoder::new().encode_with_alpha(picture, alpha),
        None => Encoder::new().encode(picture),
    };
    let file = file.expect("a good picture");
    let wanted = Image {
        width: format.width,
        height: format.height,
        color: match (format.layout, alpha) {
            (Layout::Rgb, None) => ColorType::Rgb,
            (Layout::Rgb, Some(_)) => ColorType::Rgba,
            (_, None) => ColorType::Grayscale,
            (_, Some(_)) => ColorType::GrayscaleAlpha,
        },
        depth: if format.luma_bits == 16 {
            BitDepth::Sixteen
        } else {
            BitDepth::Eight
        },
        bytes: expected(picture, alpha),
    };
    assert!(decode(&file) == wanted, "{format:?}");
    file
}

proptest! {
    #[test]
    fn a_picture_comes_back(
        (width, height) in (1_u32..70, 1_u32..20),
        (left, right, top, bottom) in (0_u32..3, 0_u32..3, 0_u32..3, 0_u32..3),
        is_rgb in any::<bool>(),
        kind in 0..4,
        has_alpha: bool,
        samples in prop::collection::vec(any::<u16>(), 97),
    ) {
        let layout = if is_rgb { Layout::Rgb } else { Layout::Gray };
        let hidden = Edges { left, right, top, bottom };
        // Noise, which is left as it is, or slopes in all directions, for which each filter is the best at times.
        let at = |plane: usize, x: usize, y: usize| {
            let noise = samples[(plane * 31 + x * 7 + y * 13) % samples.len()];
            let [a, b, c, d] = [0, 1, 2, 3].map(|index| usize::from(samples[plane * 4 + index]));
            let slope = (a * x + b * y) % 9_000 + c * x * y / 1_000 + d;
            let slope = u16::try_from(slope % 65_536).expect("small");
            if kind == 0 { noise } else { slope.wrapping_add(noise % 400) }
        };
        let eight = |plane, x, y| at(plane, x, y).to_be_bytes()[0];
        // Other samples are hidden than in the picture, and it has a plane more than any of them.
        let other = Edges { left: 2, right: 1, top: 1, bottom: 0 };
        let gray = |bits| Format::new(width, height, Layout::Gray, bits);
        let alpha = has_alpha.then(|| picture::<u8>(gray(8), other, |_, x, y| eight(3, x, y)));
        let small = picture::<u8>(Format::new(width, height, layout, 8), hidden, eight);
        check(&small, alpha.as_ref());
        // Also if they are kept in a larger type.
        let large = |plane, x, y| eight(plane, x, y).into();
        let large = picture::<u16>(Format::new(width, height, layout, 8), hidden, large);
        check(&large, alpha.as_ref());
        let alpha = has_alpha.then(|| picture::<u16>(gray(16), other, |_, x, y| at(3, x, y)));
        check(&picture::<u16>(Format::new(width, height, layout, 16), hidden, at), alpha.as_ref());
    }
}

/// Put down by hand from the specification. Its row is filtered with `Sub`: 1 for that, 10, and twice 10 more.
#[test]
fn a_file_byte_by_byte() {
    let format = Format::new(3, 1, Layout::Gray, 8);
    let picture = picture::<u8>(format, Edges::default(), |_, x, _| [10, 20, 30][x]);
    let file = Encoder::new().encode(&picture).expect("a good picture");
    let chunks = [
        &b"\0\0\0\x0dIHDR\0\0\0\x03\0\0\0\x01\x08\0\0\0\0\x3e\x8b\x4b\x68"[..],
        // The same as Python's zlib makes of it.
        b"\0\0\0\x0cIDAT\x78\x9c\x63\xe4\xe2\xe2\x02\0\0\x44\0\x20\xb2\x02\x2c\xff",
        b"\0\0\0\0IEND\xae\x42\x60\x82",
    ];
    assert_eq!(file, [b"\x89PNG\r\n\x1a\n", &chunks.concat()[..]].concat());
}

#[test]
fn what_the_colors_mean() {
    let encoded = |color: Color| {
        let mut format = Format::new(1, 1, Layout::Rgb, 8);
        format.color = color;
        let picture = picture::<u8>(format, Edges::default(), |_, _, _| 0);
        Encoder::new().encode(&picture).expect("a good picture")
    };
    let color = |primaries, transfer, range| Color {
        primaries,
        transfer,
        matrix: 0,
        range,
    };
    // Also if the range is not known, but not if it is another one.
    for range in [Range::Full, Range::Unspecified] {
        let file = encoded(color(1, 13, range));
        let wanted = [(&b"sRGB"[..], &[0][..]), (b"gAMA", &[0, 0, 0xb1, 0x8f])];
        assert_eq!(chunks(&file)[1..3], wanted);
        let reader = Decoder::new(Cursor::new(&file)).read_info().expect("info");
        assert!(reader.info().srgb.is_some());
        assert_eq!(
            reader.info().gama_chunk,
            Some(ScaledFloat::from_scaled(45_455))
        );
    }
    for (color, data) in [
        (color(1, 13, Range::Limited), [1, 13, 0, 0]),
        (color(9, 16, Range::Full), [9, 16, 0, 1]),
        (color(12, 13, Range::Unspecified), [12, 13, 0, 1]),
        (color(1, 1, Range::Limited), [1, 1, 0, 0]),
    ] {
        let file = encoded(color);
        let chunks = chunks(&file);
        assert_eq!(chunks[1], (&b"cICP"[..], &data[..]));
        assert_eq!(chunks[2].0, b"IDAT");
        // Even if the picture is not from red, green and blue: PNG has nothing else.
        assert_eq!(encoded(Color { matrix: 9, ..color }), file);
        let reader = Decoder::new(Cursor::new(&file)).read_info().expect("info");
        let points = reader.info().coding_independent_code_points;
        let points = points.expect("a cICP chunk");
        assert_eq!(points.color_primaries, color.primaries);
        assert_eq!(points.transfer_function, color.transfer);
        assert_eq!(points.is_video_full_range_image, data[3] == 1);
    }
    // What H.273 has no meaning for, or leaves open.
    let reserved = [(2, 13), (0, 1), (3, 1), (13, 1), (21, 1), (23, 1), (255, 1)];
    let reserved_too = [(1, 2), (1, 0), (1, 3), (1, 19), (1, 255)];
    for (primaries, transfer) in reserved.into_iter().chain(reserved_too) {
        let file = encoded(color(primaries, transfer, Range::Full));
        assert_eq!(chunks(&file)[1].0, b"IDAT", "{primaries} {transfer}");
    }
    for (primaries, transfer) in [(22, 18), (4, 4)] {
        let file = encoded(color(primaries, transfer, Range::Full));
        assert_eq!(chunks(&file)[1].0, b"cICP", "{primaries} {transfer}");
    }
}

/// Only a decoder that breaks its promise puts such samples into a frame, and they stay as close as they can.
#[test]
fn samples_with_too_many_bits() {
    let format = Format::new(3, 1, Layout::Gray, 8);
    let samples = |_, x: usize, _| [255, 256, 511][x];
    let picture = picture::<u16>(format, Edges::default(), samples);
    let file = Encoder::new().encode(&picture).expect("a good picture");
    assert_eq!(decode(&file).bytes, [255; 3]);
}

#[test]
fn pictures_that_can_not_be_png() {
    let refusal = |format| {
        let frame = Frame::<u16>::new(format, Edges::default(), u64::MAX).expect("a good format");
        Encoder::new().encode(&frame.into()).expect_err("no PNG")
    };
    for layout in [Layout::Yuv420, Layout::Yuv422, Layout::Yuv444] {
        assert_eq!(
            refusal(Format::new(2, 2, layout, 8)),
            EncodeError::Layout(layout)
        );
    }
    for bits in [1, 4, 10, 12] {
        for layout in [Layout::Gray, Layout::Rgb] {
            assert_eq!(
                refusal(Format::new(2, 2, layout, bits)),
                EncodeError::Bits(bits)
            );
        }
    }
}

#[test]
fn opacity_that_does_not_fit() {
    let picture = |width, height, layout, bits| {
        let format = Format::new(width, height, layout, bits);
        picture::<u16>(format, Edges::default(), |_, _, _| 7)
    };
    let encoded = |alpha: &Picture| {
        let picture = picture(3, 2, Layout::Rgb, 8);
        Encoder::new().encode_with_alpha(&picture, alpha)
    };
    let file = encoded(&picture(3, 2, Layout::Gray, 8)).expect("a good one");
    let decoded = media_png::Decoder::new(MOST).decode(&file).expect("ours");
    assert_eq!(expected(&decoded.picture, decoded.alpha.as_ref()), [7; 24]);
    for alpha in [
        picture(2, 2, Layout::Gray, 8),
        picture(3, 3, Layout::Gray, 8),
        picture(3, 2, Layout::Gray, 16),
        picture(3, 2, Layout::Rgb, 8),
    ] {
        assert_eq!(encoded(&alpha), Err(EncodeError::Alpha));
    }
}

/// The compressed bytes are split into several chunks, also in the middle of a long row.
#[test]
fn large_images() {
    let noise = |plane: usize, x: usize, y: usize| {
        let place = u32::try_from(3 * (y * 1_000 + x) + plane).expect("small");
        let mixed = place.wrapping_mul(0x9e37_79b1);
        (mixed ^ mixed >> 15)
            .wrapping_mul(0x85eb_ca77)
            .to_be_bytes()[0]
    };
    for (width, height) in [(200, 500), (100_000, 1)] {
        let format = Format::new(width, height, Layout::Rgb, 8);
        let file = check(&picture::<u8>(format, Edges::default(), noise), None);
        let chunks = chunks(&file);
        let parts = &chunks[1..chunks.len() - 1];
        assert!(parts.len() > 3);
        for (kind, data) in parts {
            assert_eq!(kind, b"IDAT");
            assert!(!data.is_empty() && data.len() < 1 << 18);
        }
    }
}
