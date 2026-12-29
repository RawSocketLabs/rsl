//! Tests of the decoder, with files from [`put`](crate::put).

use std::io::Cursor;

use media_picture::{Color, Edges, Format, Frame, Layout, Picture, Range};
use media_png::{Decoded, Decoder, Encoder, Error};
use png::{DecodeOptions, Transformations};
use proptest::prelude::*;

use crate::put::{Image, PASSES, START, images, put, stored};

/// Enough for any picture here.
const MOST: u64 = 1 << 24;

/// Decodes a file.
pub(crate) fn decode(file: &[u8]) -> Result<Decoded, Error> {
    Decoder::new(MOST).decode(file)
}

/// The samples of each pixel of a picture, together with its alpha, if there is one.
fn pixels(decoded: &Decoded) -> Vec<Vec<u16>> {
    let format = decoded.picture.format();
    let mut pixels = vec![Vec::new(); format.width as usize * format.height as usize];
    for picture in [Some(&decoded.picture), decoded.alpha.as_ref()]
        .into_iter()
        .flatten()
    {
        for plane in 0..picture.format().layout.planes() {
            let samples: Vec<u16> = match picture {
                Picture::Eight(frame) => {
                    let rows = frame.plane(plane).rows();
                    rows.flatten().copied().map(u16::from).collect()
                }
                Picture::Sixteen(frame) => frame.plane(plane).rows().flatten().copied().collect(),
            };
            assert_eq!(samples.len(), pixels.len());
            for (pixel, sample) in pixels.iter_mut().zip(samples) {
                pixel.push(sample);
            }
        }
    }
    pixels
}

/// What should be shown of an image if only its first rows are there.
///
/// The standard has code for it in section 13.10: each pixel that arrives is painted over the ones that are still
/// missing to the right of it and below.
fn painted(image: &Image, rows: usize) -> Vec<Vec<u16>> {
    let (width, height) = (image.width, image.height);
    let mut other = image.shown(0, 0);
    let has_alpha = other.len().is_multiple_of(2);
    let (middle, most) = if image.bits == 16 {
        (0x8080, u16::MAX)
    } else {
        (0x80, 255)
    };
    let colors = other.len() - usize::from(has_alpha);
    other[..colors].fill(middle);
    other[colors..].fill(most);
    let mut painted = vec![other; width * height];
    let sizes = [[8, 8], [4, 8], [4, 4], [2, 4], [2, 2], [1, 2], [1, 1]];
    for row in image.rows().iter().take(rows) {
        let [across, down] = if image.is_interlaced {
            sizes[row.pass]
        } else {
            [1, 1]
        };
        for &x in &row.columns {
            for y in row.y..height.min(row.y + down) {
                for x_to in x..width.min(x + across) {
                    painted[y * width + x_to] = image.shown(x, row.y);
                }
            }
        }
    }
    painted
}

/// A small gray image with a different number for each pixel.
fn small() -> Image {
    Image::new((3, 2), 0, 8, vec![10, 20, 30, 40, 50, 60])
}

/// The same with these chunks before the rows.
fn with(notes: &[(&[u8; 4], &[u8])]) -> Image {
    let mut image = small();
    image.notes = notes
        .iter()
        .map(|&(kind, data)| (*kind, data.to_vec()))
        .collect();
    image
}

/// The place of a chunk in a file.
fn place(file: &[u8], kind: [u8; 4]) -> usize {
    let mut all = file.windows(4);
    all.position(|bytes| bytes == kind).expect("the chunk") - 4
}

proptest! {
    /// Images of all kinds, with all filters, against what the standard says and what another decoder finds.
    #[test]
    fn all_kinds_of_images(image in images(20)) {
        let file = image.file();
        let decoded = decode(&file).expect("a good file");
        prop_assert!(!decoded.is_damaged);
        prop_assert_eq!(decoded.size, file.len());
        let format = decoded.picture.format();
        prop_assert_eq!([format.width, format.height].map(|size| size as usize), [image.width, image.height]);
        let layout = if [0, 4].contains(&image.kind) { Layout::Gray } else { Layout::Rgb };
        prop_assert_eq!(format.layout, layout);
        prop_assert_eq!(format.luma_bits, image.bits.max(8));
        prop_assert_eq!(matches!(decoded.picture, Picture::Sixteen(_)), image.bits == 16);
        if let Some(alpha) = &decoded.alpha {
            let format = alpha.format();
            prop_assert_eq!(format.layout, Layout::Gray);
            prop_assert_eq!(format.color.range, Range::Full);
            prop_assert_eq!(format.luma_bits, image.bits.max(8));
            prop_assert_eq!(matches!(alpha, Picture::Sixteen(_)), image.bits == 16);
        }

        let ours = pixels(&decoded);
        let shown: Vec<Vec<u16>> = (0..image.height)
            .flat_map(|y| (0..image.width).map(move |x| (x, y)))
            .map(|(x, y)| image.shown(x, y))
            .collect();
        prop_assert_eq!(&ours, &shown);
        prop_assert_eq!(&ours, &painted(&image, usize::MAX));

        let mut options = DecodeOptions::default();
        options.set_ignore_checksums(false);
        options.set_skip_ancillary_crc_failures(false);
        // It doesn't leave out the bits of a transparent color that samples don't have.
        let mut masked = image.clone();
        for (kind, data) in &mut masked.notes {
            if *kind == *b"tRNS" && image.kind < 3 && image.bits < 16 {
                for key in data.as_chunks_mut::<2>().0 {
                    *key = [0, key[1] & (u8::MAX >> (8 - image.bits))];
                }
            }
        }
        let mut other = png::Decoder::new_with_options(Cursor::new(masked.file()), options);
        other.set_transformations(Transformations::EXPAND);
        let mut other = other.read_info().expect("a header");
        let mut bytes = vec![0; other.output_buffer_size().expect("a size")];
        other.next_frame(&mut bytes).expect("an image");
        let ours = ours.concat();
        let ours: Vec<u8> = if image.bits == 16 {
            ours.iter().flat_map(|sample| sample.to_be_bytes()).collect()
        } else {
            ours.iter().map(|&sample| u8::try_from(sample).expect("8 bits")).collect()
        };
        prop_assert_eq!(ours, bytes);
    }

    /// A file that ends anywhere is shown as far as it goes.
    #[test]
    fn a_part_of_a_file(image in images(12), end in any::<prop::sample::Index>()) {
        let mut image = image;
        // So that it is known where each row ends.
        image.parts = vec![usize::MAX];
        let file = image.file();
        let end = end.index(file.len());
        // Two bytes that say how the stream is compressed and five for the block come before the first row.
        let start = place(&file, *b"IDAT") + 8 + 2 + 5;
        let mut there = end.saturating_sub(start);
        let lines = image.lines();
        let rows = lines.iter().take_while(|line| {
            let is_there = line.len() <= there;
            there = there.saturating_sub(line.len());
            is_there
        });
        let rows = rows.count();
        match decode(&file[..end]) {
            Ok(decoded) => {
                prop_assert_eq!(decoded.is_damaged, rows < lines.len());
                prop_assert_eq!(decoded.size, end);
                prop_assert_eq!(pixels(&decoded), painted(&image, rows));
            }
            Err(error) => {
                prop_assert_eq!(error, Error::Short);
                prop_assert_eq!(rows, 0);
            }
        }
    }

    /// Any bytes in place of the chunks of an image, with right checksums, so that all of them are looked at.
    #[test]
    fn any_chunks(
        image in images(12),
        chunks in prop::collection::vec(
            (
                prop::sample::select(vec![
                    *b"IHDR", *b"PLTE", *b"IDAT", *b"IDAT", *b"IDAT", *b"IEND", *b"tRNS", *b"cICP", *b"sRGB", *b"iCCP",
                ]),
                prop::collection::vec(any::<u8>(), 0..40),
            ),
            0..6,
        ),
        flips in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..3),
        is_compressed: bool,
        at in any::<prop::sample::Index>(),
    ) {
        let lines = image.lines().concat();
        let mut stream = if is_compressed {
            compression::zlib::Encoder::encode(&lines)
        } else {
            stored(&lines)
        };
        for (place, byte) in flips {
            let place = place.index(stream.len());
            stream[place] = byte;
        }
        let file = image.file_with(&stream);
        let mut more = Vec::new();
        for (kind, data) in chunks {
            put(&mut more, kind, &data);
        }
        let mut places = vec![START.len()];
        while let Some((length, _)) = file[*places.last().expect("one")..].split_first_chunk() {
            let next = places.last().expect("one") + u32::from_be_bytes(*length) as usize + 12;
            places.push(next);
        }
        let place = places[at.index(places.len())];
        let file = [&file[..place], &more, &file[place..]].concat();
        if let Ok(decoded) = decode(&file) {
            prop_assert!(decoded.size <= file.len());
            prop_assert_eq!(pixels(&decoded).len(), image.width * image.height);
        }
    }

    /// Any bytes at all, after what every file starts with or without it.
    #[test]
    fn any_bytes(bytes in prop::collection::vec(any::<u8>(), 0..200), is_started: bool) {
        let file = if is_started { [START, &bytes].concat() } else { bytes };
        let _ = decode(&file);
    }
}

/// Made by hand. The rows are filtered with `Sub` and `Up`.
#[test]
fn a_file_byte_by_byte() {
    let file = [
        &b"\x89PNG\r\n\x1a\n"[..],
        b"\0\0\0\x0dIHDR\0\0\0\x03\0\0\0\x01\x08\0\0\0\0\x3e\x8b\x4b\x68",
        // Python's zlib made this of 1, 10, 10 and 10.
        b"\0\0\0\x0cIDAT\x78\x9c\x63\xe4\xe2\xe2\x02\0\0\x44\0\x20\xb2\x02\x2c\xff",
        b"\0\0\0\0IEND\xae\x42\x60\x82",
    ]
    .concat();
    let decoded = decode(&[&file[..], b"more"].concat()).expect("a good file");
    assert_eq!(pixels(&decoded), [[10], [20], [30]]);
    assert_eq!(decoded.size, file.len());
    assert!(!decoded.is_damaged && decoded.alpha.is_none());
}

/// Values that the standard doesn't have, and what is missing before the image.
#[test]
fn files_that_can_not_be_decoded() {
    let refusal = |file: &[u8]| decode(file).expect_err("nothing to show");
    let good = small().file();
    assert_eq!(refusal(b""), Error::Short);
    assert_eq!(refusal(&START[..7]), Error::Short);
    assert_eq!(refusal(START), Error::Short);
    assert_eq!(refusal(b"\x89PNG\n\x1a\n\0"), Error::NoStart);
    assert_eq!(refusal(&good[1..]), Error::NoStart);

    // Each byte of the header after the size, and which of them there are.
    let header = |header: &[u8]| {
        let mut file = START.to_vec();
        put(&mut file, *b"IHDR", header);
        file.extend(&good[place(&good, *b"IDAT")..]);
        file
    };
    let own = small().header();
    assert!(decode(&header(&own)).is_ok());
    for (place, values, part) in [
        (3, &[0][..], "image size"),
        (0, &[0x80, 0xff], "image size"),
        (7, &[0], "image size"),
        (4, &[0x80], "image size"),
        (8, &[0, 3, 5, 7, 9, 32], "color type"),
        (9, &[1, 5, 7, 8], "color type"),
        (10, &[1, 255], "compression method"),
        (11, &[1, 64], "filter method"),
        (12, &[2, 255], "interlace method"),
    ] {
        for &value in values {
            let mut changed = own.clone();
            changed[place] = value;
            assert_eq!(
                refusal(&header(&changed)),
                Error::Value(part),
                "{value} at {place}"
            );
        }
    }
    for (kind, bits) in [
        (2, [1, 2, 4]),
        (3, [16, 0, 3]),
        (4, [1, 2, 4]),
        (6, [1, 2, 4]),
    ] {
        for bits in bits {
            let mut changed = own.clone();
            changed[8..10].copy_from_slice(&[bits, kind]);
            assert_eq!(refusal(&header(&changed)), Error::Value("color type"));
        }
    }
    assert_eq!(refusal(&header(&own[..12])), Error::Value("image header"));
    let long = [&own[..], &[0]].concat();
    assert_eq!(refusal(&header(&long)), Error::Value("image header"));

    // What comes first is not the header.
    let first = |kind: &[u8; 4]| {
        let mut file = START.to_vec();
        put(&mut file, *kind, &[1, 2, 3]);
        file.extend(&good[START.len()..]);
        file
    };
    for kind in [b"IDAT", b"IEND", b"PLTE", b"gAMA"] {
        assert_eq!(refusal(&first(kind)), Error::Missing("image header"));
    }
    assert_eq!(refusal(&first(b"CgBI")), Error::UnknownChunk(*b"CgBI"));

    // What comes between it and the image.
    let between = |notes: &[(&[u8; 4], &[u8])]| refusal(&with(notes).file());
    assert_eq!(
        between(&[(b"IHDR", &own)]),
        Error::Value("second image header")
    );
    assert_eq!(between(&[(b"IEND", &[])]), Error::NoImage);
    assert_eq!(between(&[(b"NEWS", &[])]), Error::UnknownChunk(*b"NEWS"));
    assert_eq!(between(&[(b"a1cd", &[])]), Error::Value("type of a chunk"));
    // The third letter is for later versions, and nobody has to refuse it now: section 13.5.
    let reserved = decode(&with(&[(b"abcd", b"news")]).file()).expect("a file");
    assert!(!reserved.is_damaged);
    let mut long = good.clone();
    long[place(&good, *b"IDAT")] = 0x80;
    assert_eq!(refusal(&long), Error::Value("length of a chunk"));
}

/// The rules for a table of colors, and what images that don't use it do with it.
#[test]
fn tables_of_colors() {
    let mut image = Image::new((2, 1), 3, 8, vec![0, 1]);
    let mut refusal = |notes: &[&[u8]]| {
        image.notes = notes.iter().map(|data| (*b"PLTE", data.to_vec())).collect();
        decode(&image.file()).map_err(Some).err()
    };
    assert_eq!(refusal(&[&[1; 6]]), None);
    assert_eq!(refusal(&[&[1; 768]]), None);
    assert_eq!(refusal(&[]), Some(Some(Error::Missing("palette"))));
    for data in [&[][..], &[1; 5], &[1; 7], &[1; 771]] {
        assert_eq!(refusal(&[data]), Some(Some(Error::Value("palette"))));
    }
    assert_eq!(
        refusal(&[&[1; 6], &[1; 6]]),
        Some(Some(Error::Value("palette")))
    );

    // More colors than there are numbers for.
    let mut image = Image::new((2, 1), 3, 1, vec![0, 1]);
    image.notes = vec![(*b"PLTE", (0..9).collect())];
    let decoded = decode(&image.file()).expect("a good file");
    assert_eq!(pixels(&decoded), [[0, 1, 2], [3, 4, 5]]);
    assert!(!decoded.is_damaged);

    // They would only be a suggestion.
    let decoded = decode(&with(&[(b"PLTE", &[]), (b"PLTE", &[1; 5])]).file()).expect("a file");
    assert!(!decoded.is_damaged);
}

/// Pixels with a color that isn't there are black: section 13.1. What fills up the last byte of a row is no pixel.
#[test]
fn colors_that_are_missing() {
    for alphas in [None, Some(vec![7])] {
        for (bits, samples, is_damaged) in [
            (2, vec![1, 0, 2, 0, 1, 3], true),
            (2, vec![1, 0, 1, 0, 1, 1], false),
            (8, vec![1, 0, 2, 0, 1, 255], true),
        ] {
            let mut image = Image::new((3, 2), 3, bits, samples.clone());
            image.notes = vec![(*b"PLTE", vec![1, 2, 3, 4, 5, 6])];
            image
                .notes
                .extend(alphas.clone().map(|alphas| (*b"tRNS", alphas)));
            let decoded = decode(&image.file()).expect("a file");
            assert_eq!(decoded.is_damaged, is_damaged);
            let wanted: Vec<Vec<u16>> = samples
                .iter()
                .map(|&sample| {
                    let (color, alpha) = match sample {
                        0 => ([1, 2, 3], 7),
                        1 => ([4, 5, 6], 255),
                        _ => ([0, 0, 0], 255),
                    };
                    let alpha = alphas.is_some().then_some(alpha);
                    color.into_iter().chain(alpha).collect()
                })
                .collect();
            assert_eq!(pixels(&decoded), wanted);
        }
    }
}

/// What says which pixels are transparent can be of no use. The image is shown without it then.
#[test]
fn transparency_that_makes_no_sense() {
    let table = (*b"PLTE", vec![1, 2, 3, 4, 5, 6]);
    for (kind, notes, is_damaged) in [
        (0, vec![vec![0]], true),
        (0, vec![vec![0; 3]], true),
        (0, vec![vec![]], true),
        (2, vec![vec![0; 2]], true),
        (3, vec![vec![]], true),
        (3, vec![vec![0; 3]], true),
        // These have their own.
        (4, vec![vec![0; 2]], false),
        (6, vec![vec![0; 6]], false),
    ] {
        let mut image = Image::new((1, 1), kind, 8, vec![0; Image::count(kind)]);
        if kind == 3 {
            image.notes.push(table.clone());
        }
        let good = decode(&image.file()).expect("a good file");
        assert_eq!(good.alpha.is_some(), kind > 3);
        image
            .notes
            .extend(notes.into_iter().map(|data| (*b"tRNS", data)));
        let decoded = decode(&image.file()).expect("a file");
        assert_eq!(decoded.is_damaged, is_damaged, "{:?}", image.notes);
        assert_eq!(pixels(&decoded), pixels(&good));
    }

    // The first one counts.
    let image = with(&[(b"tRNS", &[0, 10]), (b"tRNS", &[0, 20]), (b"tRNS", &[1])]);
    let decoded = decode(&image.file()).expect("a file");
    let alphas: Vec<u16> = pixels(&decoded).iter().map(|pixel| pixel[1]).collect();
    assert_eq!(alphas, [0, 255, 255, 255, 255, 255]);
    assert!(!decoded.is_damaged);

    // Only the bits that a sample has count: section 11.3.1.1. All of them do if it has 16, before anything is rounded.
    let mut image = Image::new((2, 1), 0, 2, vec![2, 1]);
    image.notes = vec![(*b"tRNS", vec![0xff, 0xfe])];
    let decoded = decode(&image.file()).expect("a file");
    assert_eq!(pixels(&decoded), [[170, 0], [85, 255]]);
    let mut image = Image::new((2, 1), 0, 16, vec![0x1234, 0x1235]);
    image.notes = vec![(*b"tRNS", vec![0x12, 0x34])];
    let decoded = decode(&image.file()).expect("a file");
    assert_eq!(pixels(&decoded), [[0x1234, 0], [0x1235, 0xffff]]);
}

#[test]
fn what_the_colors_mean() {
    let decoded = |notes: &[(&[u8; 4], &[u8])]| {
        let decoded = decode(&with(notes).file()).expect("a file");
        (decoded.picture.format().color, decoded.is_damaged)
    };
    let color = |notes: &[(&[u8; 4], &[u8])]| {
        let (color, is_damaged) = decoded(notes);
        assert!(!is_damaged);
        color
    };
    let of = |primaries, transfer, range| Color {
        primaries,
        transfer,
        matrix: 0,
        range,
    };
    let unknown = of(2, 2, Range::Full);
    assert_eq!(color(&[]), unknown);
    for intent in 0..=3 {
        assert_eq!(color(&[(b"sRGB", &[intent])]), Color::SRGB);
    }
    for data in [&[][..], &[4], &[200], &[0, 0]] {
        assert_eq!(decoded(&[(b"sRGB", data)]), (unknown, true), "{data:?}");
    }
    let wide: (&[u8; 4], &[u8]) = (b"cICP", &[9, 16, 0, 1]);
    assert_eq!(color(&[wide]), of(9, 16, Range::Full));
    let narrow: (&[u8; 4], &[u8]) = (b"cICP", &[1, 1, 0, 0]);
    assert_eq!(color(&[narrow]), of(1, 1, Range::Limited));
    // The first of the same kind counts, and among different ones that with the most to say.
    assert_eq!(color(&[wide, narrow]), of(9, 16, Range::Full));
    assert_eq!(color(&[(b"sRGB", &[0]), wide]), of(9, 16, Range::Full));
    assert_eq!(color(&[(b"iCCP", b"a"), wide]), of(9, 16, Range::Full));
    for notes in [
        [(b"iCCP", &b"a"[..]), (b"sRGB", &[0])],
        [(b"sRGB", &[0]), (b"iCCP", b"a")],
    ] {
        assert_eq!(color(&notes), unknown);
    }
    // No image can have another matrix, and ranges are only these two.
    for data in [&[9, 16, 9, 1][..], &[9, 16, 0, 2], &[9, 16, 0], &[9; 5]] {
        assert_eq!(
            decoded(&[(b"sRGB", &[0]), (b"cICP", data)]),
            (Color::SRGB, true),
            "{data:?}"
        );
    }
}

/// What the encoder writes says the same as the picture did.
#[test]
fn colors_come_back() {
    for layout in [Layout::Gray, Layout::Rgb] {
        for (color, back) in [
            (Color::UNKNOWN, None),
            (Color::SRGB, None),
            (
                Color {
                    primaries: 12,
                    transfer: 16,
                    matrix: 0,
                    range: Range::Limited,
                },
                None,
            ),
            (
                Color {
                    primaries: 1,
                    transfer: 13,
                    matrix: 6,
                    range: Range::Full,
                },
                Some(Color::SRGB),
            ),
        ] {
            let mut format = Format::new(2, 1, layout, 8);
            format.color = color;
            let frame = Frame::<u8>::new(format, Edges::default(), MOST).expect("a frame");
            let file = Encoder::new().encode(&frame.into()).expect("a picture");
            let decoded = decode(&file).expect("a good file");
            let unknown = Color {
                matrix: 0,
                range: Range::Full,
                ..color
            };
            let wanted = back.unwrap_or(if color == Color::UNKNOWN {
                unknown
            } else {
                color
            });
            assert_eq!(decoded.picture.format().color, wanted);
        }
    }
}

/// Wrong checksums of each kind of chunk: what is needed stops everything, and what isn't is left out.
#[test]
fn wrong_checksums() {
    let mut image = Image::new((2, 1), 3, 8, vec![0, 1]);
    image.notes = vec![
        (*b"cICP", vec![9, 16, 0, 1]),
        (*b"sRGB", vec![0]),
        (*b"gAMA", vec![0; 4]),
        (*b"PLTE", vec![1, 2, 3, 4, 5, 6]),
        (*b"tRNS", vec![0]),
    ];
    let good = image.file();
    let broken = |kind: [u8; 4]| {
        let start = place(&good, kind);
        let length = u32::from_be_bytes(*good[start..].first_chunk().expect("a length"));
        let mut file = good.clone();
        file[start + 8 + length as usize] ^= 1;
        decode(&file)
    };
    for kind in [*b"IHDR", *b"PLTE"] {
        assert_eq!(broken(kind).expect_err("not needed"), Error::Checksum(kind));
    }
    let color = |decoded: &Decoded| decoded.picture.format().color.primaries;
    let whole = decode(&good).expect("a good file");
    assert!(!whole.is_damaged && whole.alpha.is_some() && color(&whole) == 9);
    for (kind, is_damaged, primaries, has_alpha) in [
        (*b"cICP", true, 1, true),
        (*b"sRGB", true, 9, true),
        (*b"tRNS", true, 9, false),
        // It is not used.
        (*b"gAMA", false, 9, true),
        (*b"IDAT", true, 9, true),
        (*b"IEND", false, 9, true),
    ] {
        let decoded = broken(kind).expect("an image");
        assert_eq!(
            (decoded.is_damaged, color(&decoded), decoded.alpha.is_some()),
            (is_damaged, primaries, has_alpha),
            "{}",
            kind.escape_ascii()
        );
        let colors = |decoded| {
            let pixels = pixels(decoded);
            pixels
                .iter()
                .map(|pixel| pixel[..3].to_vec())
                .collect::<Vec<_>>()
        };
        assert_eq!(colors(&decoded), colors(&whole));
        assert_eq!(decoded.size, good.len());
    }
}

/// A profile counts more than sRGB, but not if it is damaged.
#[test]
fn a_damaged_profile() {
    let mut file = with(&[(b"iCCP", b"profile"), (b"sRGB", &[0])]).file();
    let sum = place(&file, *b"iCCP") + 8 + 7;
    file[sum] ^= 1;
    let decoded = decode(&file).expect("an image");
    assert_eq!(decoded.picture.format().color, Color::SRGB);
    assert!(decoded.is_damaged);
}

/// Every chunk of the rows has its own checksum, also those that come after all is decompressed.
#[test]
fn checksums_of_all_parts() {
    let mut image = small();
    image.parts = vec![5];
    let good = image.file();
    let extra = good.len() - 12;
    let mut good = good[..extra].to_vec();
    put(&mut good, *b"IDAT", b"");
    put(&mut good, *b"IEND", b"");
    let whole = decode(&good).expect("a good file");
    assert!(!whole.is_damaged);
    let mut start = place(&good, *b"IDAT");
    let mut count = 0;
    while good[start + 4..].starts_with(b"IDAT") {
        let length = u32::from_be_bytes(*good[start..].first_chunk().expect("a length"));
        let sum = start + 8 + length as usize;
        let mut file = good.clone();
        file[sum] ^= 1;
        let decoded = decode(&file).expect("an image");
        assert!(decoded.is_damaged, "part {count}");
        assert_eq!(pixels(&decoded), pixels(&whole));
        start = sum + 4;
        count += 1;
    }
    assert!(count > 3);
}

/// More than is decompressed at once: in many rows, and in a single one. All of it is in one chunk.
#[test]
fn large_images() {
    for (size, kind) in [((300, 300), 2), ((70_001, 3), 0), ((40_000, 2), 6)] {
        let count = size.0 * size.1 * Image::count(kind);
        let samples = (0..count).map(|at| u16::try_from(at * at / 7 % 251).expect("small"));
        let mut image = Image::new(size, kind, 8, samples.collect());
        image.filters = vec![0, 1, 2, 3, 4];
        let lines = image.lines().concat();
        for stream in [stored(&lines), compression::zlib::Encoder::encode(&lines)] {
            let decoded = decode(&image.file_with(&stream)).expect("a good file");
            assert!(!decoded.is_damaged);
            assert_eq!(pixels(&decoded).concat(), image.samples);
        }
    }
}

/// What can be wrong with the compressed rows, and with what follows them.
#[test]
fn damage_in_the_rows() {
    let image = small();
    let lines = image.lines().concat();
    let first = [[10], [20], [30], [128], [128], [128]];
    let all = [[10], [20], [30], [40], [50], [60]];
    let check = |file: &[u8], wanted: [[u16; 1]; 6], is_damaged: bool| {
        let decoded = decode(file).expect("an image");
        assert_eq!(pixels(&decoded), wanted);
        assert_eq!(decoded.is_damaged, is_damaged);
        assert_eq!(decoded.size, file.len());
    };
    // A filter that isn't there, in the second row and in the first one.
    let mut wrong = lines.clone();
    wrong[4] = 5;
    check(&image.file_with(&stored(&wrong)), first, true);
    wrong[0] = 5;
    let error = decode(&image.file_with(&stored(&wrong)));
    assert_eq!(error.expect_err("no row"), Error::Damaged);

    // The stream ends before the rows do, or goes on after them.
    check(&image.file_with(&stored(&lines[..7])), first, true);
    assert_eq!(
        decode(&image.file_with(&stored(&lines[..3]))).expect_err("no row"),
        Error::Damaged
    );
    let more = [&lines[..], &vec![9; 70_000]].concat();
    check(&image.file_with(&stored(&more)), all, false);
    // The checksum counts then, too, unless it takes too long to get there.
    let mut stream = stored(&more);
    *stream.last_mut().expect("a checksum") ^= 1;
    check(&image.file_with(&stream), all, true);
    let more = [&lines[..], &vec![9; 1 << 20]].concat();
    check(&image.file_with(&stored(&more)), all, false);
    let more = [&lines[..], &vec![9; 1_200_000]].concat();
    check(&image.file_with(&stored(&more)), all, true);

    // The checksum of all rows, wherever the chunks end. Without it, nothing is known to be wrong.
    for size in 1..30 {
        let mut image = image.clone();
        image.parts = vec![size];
        let mut stream = stored(&lines);
        check(&image.file_with(&stream), all, false);
        let end = stream.len();
        check(&image.file_with(&stream[..end - 1]), all, false);
        check(&image.file_with(&stream[..end - 4]), all, false);
        stream[end - 1] ^= 1;
        check(&image.file_with(&stream), all, true);
    }

    // A block of a kind that isn't there comes after the first row.
    let mut stream = vec![0x78, 0x01, 0, 4, 0, 0xfb, 0xff];
    stream.extend(&lines[..4]);
    stream.extend([7, 1, 2, 3]);
    check(&image.file_with(&stream), first, true);
    // Or in its place.
    assert_eq!(
        decode(&image.file_with(&[0x78, 0x01, 7])).expect_err("no row"),
        Error::Damaged
    );

    // The chunks of an image have to follow each other: section 5.6.
    let mut split = image.clone();
    split.parts = vec![12];
    let file = split.file();
    let second = place(&file, *b"IDAT") + 12 + 12;
    let mut note = Vec::new();
    put(&mut note, *b"tEXt", b"between");
    let file = [&file[..second], &note, &file[second..]].concat();
    check(&file, first, true);
}

/// What follows the image matters only if it can't be understood without it.
#[test]
fn chunks_after_the_image() {
    let file = small().file();
    let end = file.len() - 12;
    let more = |kind: &[u8; 4], data: &[u8]| {
        let mut changed = file[..end].to_vec();
        put(&mut changed, *kind, data);
        changed.extend(&file[end..]);
        let decoded = decode(&changed).expect("an image");
        assert_eq!(decoded.size, changed.len());
        decoded.is_damaged
    };
    assert!(!more(b"tEXt", b"text"));
    assert!(!more(b"IDAT", b"more"));
    // A frame of an animation.
    assert!(!more(b"fdAT", b"more"));
    assert!(more(b"NEWS", b"text"));
    // Without an end, all is taken for a part of the image, even what is no chunk.
    for rest in [&b""[..], b"no", b"no chunk that anyone would know"] {
        let changed = [&file[..end], rest].concat();
        let decoded = decode(&changed).expect("an image");
        assert_eq!((decoded.size, decoded.is_damaged), (changed.len(), false));
    }
}

/// The limit is for the picture and its alpha together, and is looked at before anything is decompressed.
#[test]
fn pictures_that_are_too_large() {
    let with_alpha = |mut image: Image, alphas: usize| {
        image.notes.push((*b"tRNS", vec![0; alphas]));
        image
    };
    let gray = |bits| Image::new((5, 3), 0, bits, vec![0; 15]);
    let rgb = |bits| Image::new((5, 3), 2, bits, vec![0; 45]);
    let mut indexed = Image::new((5, 3), 3, 1, vec![0; 15]);
    indexed.notes.push((*b"PLTE", vec![0; 3]));
    for (image, bytes) in [
        (gray(1), 15),
        (gray(16), 30),
        (with_alpha(gray(8), 2), 30),
        (rgb(8), 45),
        (rgb(16), 90),
        (with_alpha(rgb(16), 6), 120),
        (indexed.clone(), 45),
        (with_alpha(indexed, 1), 60),
        (Image::new((5, 3), 4, 8, vec![0; 30]), 30),
        (Image::new((5, 3), 6, 16, vec![0; 60]), 120),
    ] {
        let file = image.file();
        assert!(Decoder::new(bytes).decode(&file).is_ok());
        let error = Decoder::new(bytes - 1).decode(&file);
        assert_eq!(error.expect_err("too large"), Error::OverLimit(bytes - 1));
    }

    // The largest one that a file can describe.
    let mut largest = Image::new((1, 1), 6, 16, vec![0; 4]);
    (largest.width, largest.height) = (0x7fff_ffff, 0x7fff_ffff);
    let mut file = START.to_vec();
    put(&mut file, *b"IHDR", &largest.header());
    put(&mut file, *b"IDAT", b"nothing");
    assert_eq!(
        decode(&file).expect_err("too large"),
        Error::OverLimit(MOST)
    );
}

/// An interlaced image has no rows for the passes that it is too small for: section 13.10.
#[test]
fn small_interlaced_images() {
    for (width, height) in (1..=9).flat_map(|width| (1..=9).map(move |height| (width, height))) {
        let samples = (0..).take(width * height).collect();
        let mut image = Image::new((width, height), 0, 8, samples);
        image.is_interlaced = true;
        image.filters = vec![2, 4];
        let decoded = decode(&image.file()).expect("a good file");
        assert!(!decoded.is_damaged);
        let wanted: Vec<[u16; 1]> = (0..).take(width * height).map(|sample| [sample]).collect();
        assert_eq!(pixels(&decoded), wanted);
        let passes = PASSES
            .iter()
            .filter(|pass| pass[0] < width && pass[1] < height);
        let used: Vec<usize> = image.rows().iter().map(|row| row.pass).collect();
        assert_eq!(used.chunk_by(|a, b| a == b).count(), passes.count());
    }
}

#[test]
fn errors_say_what_is_wrong() {
    for (error, text) in [
        (Error::Short, "the data ends too early"),
        (Error::NoStart, "it doesn't start like a PNG file"),
        (Error::NoImage, "there is no image in it"),
        (Error::Value("image size"), "bad value for the image size"),
        (Error::Missing("palette"), "the palette is missing"),
        (Error::Checksum(*b"PLTE"), "the PLTE chunk is damaged"),
        (
            Error::UnknownChunk(*b"CgBI"),
            "it needs a chunk that is not known, CgBI",
        ),
        (Error::Damaged, "no part of the image can be decoded"),
        (
            Error::OverLimit(5),
            "the picture would take more than 5 bytes",
        ),
        (Error::Memory, "not enough memory for the picture"),
    ] {
        assert_eq!(error.to_string(), text);
    }
}
