//! Tests of the decoder. What it finds is compared with the equation of the standard.

use media_jpeg::{Chroma, Decoded, Decoder, Encoder, Error, Feature};
use media_picture::{Color, Edges, Format, Layout, Picture, Range, Rendering, Siting};
use proptest::prelude::*;

use crate::file::ORDER;
use crate::put::{Image, Random, Table, segment};
use crate::{MOST, picture, shown};

/// The planes of each layout with the blocks that they can have in a unit. Not all are as few as they could be.
const SHAPES: [(Layout, &[(usize, usize)]); 12] = [
    (Layout::Gray, &[(1, 1)]),
    // This says nothing if there is only one plane.
    (Layout::Gray, &[(2, 4)]),
    (Layout::Yuv444, &[(1, 1), (1, 1), (1, 1)]),
    (Layout::Yuv444, &[(1, 2), (1, 2), (1, 2)]),
    (Layout::Yuv444, &[(3, 1), (3, 1), (3, 1)]),
    (Layout::Yuv422, &[(2, 1), (1, 1), (1, 1)]),
    (Layout::Yuv422, &[(2, 2), (1, 2), (1, 2)]),
    (Layout::Yuv422, &[(4, 1), (2, 1), (2, 1)]),
    (Layout::Yuv440, &[(1, 2), (1, 1), (1, 1)]),
    (Layout::Yuv440, &[(1, 4), (1, 2), (1, 2)]),
    (Layout::Yuv420, &[(2, 2), (1, 1), (1, 1)]),
    (Layout::Yuv411, &[(4, 1), (1, 1), (1, 1)]),
];

fn decode(file: &[u8]) -> Result<Decoded, Error> {
    Decoder::new(MOST).decode(file)
}

/// The picture of a file in which nothing is wrong.
fn whole(file: &[u8]) -> Picture {
    let decoded = decode(file).expect("an image");
    assert!(!decoded.is_damaged);
    assert_eq!(decoded.size, file.len());
    decoded.picture
}

/// Whether each sample of a picture is the nearest one, or half a step and a little away.
fn check(image: &Image, picture: &Picture) {
    for (plane, found) in shown(picture).iter().enumerate() {
        let (samples, width) = image.samples(plane);
        assert_eq!(found.len(), samples.len(), "plane {plane}");
        for (at, (&found, sample)) in found.iter().zip(&samples).enumerate() {
            let found = f64::from(i32::try_from(found).unwrap());
            let away = (found - sample.clamp(0.0, 255.0)).abs();
            // The second number is how exact the transform is.
            assert!(
                away <= 0.5 + 0.13,
                "plane {plane}, {} {}: {found} for {sample}",
                at % width,
                at / width
            );
        }
    }
}

/// An image with two rows of units and four in each, with a marker after every one.
fn with_markers(seed: u64) -> Image {
    let shape = [(2, 2), (1, 1), (1, 1)];
    let mut image = Image::random((60, 30), &shape, &mut Random(seed));
    image.interval = 1;
    image
}

/// Which blocks of the picture are gray, and which are as in `whole`: the numbers of the units of 16 by 16 pixels.
fn units(found: &Picture, whole: &Picture) -> (Vec<usize>, Vec<usize>) {
    let (found, whole) = (shown(found), shown(whole));
    let of = |is_right: &dyn Fn(usize, usize) -> bool| -> Vec<usize> {
        let units = 0..8;
        let is_all = |unit: &usize| {
            [(0, 60, 16), (1, 30, 8), (2, 30, 8)]
                .iter()
                .all(|&(plane, width, size)| {
                    let mut samples = 0..found[plane].len();
                    samples.all(|at| {
                        let (x, y) = (at % width, at / width);
                        y / size * 4 + x / size != *unit || is_right(plane, at)
                    })
                })
        };
        units.filter(is_all).collect()
    };
    (
        of(&|plane, at| found[plane][at] == 128),
        of(&|plane, at| found[plane][at] == whole[plane][at]),
    )
}

proptest! {
    #[test]
    fn samples_are_those_of_the_equation(
        seed: u64,
        shape in 0..SHAPES.len(),
        size in (1..70_usize, 1..70_usize),
        // How the planes are put into scans, and which codes and markers there are.
        scans in 0..3,
        is_usual: bool,
        interval in prop_oneof![Just(0), 1..12_usize],
    ) {
        let (layout, blocks) = SHAPES[shape];
        let mut image = Image::random(size, blocks, &mut Random(seed));
        image.interval = interval;
        image.scans = match (scans, blocks.len()) {
            (0, 3) => vec![vec![2], vec![0], vec![1]],
            (1, 3) => vec![vec![0], vec![1, 2]],
            _ => image.scans,
        };
        if is_usual {
            image.codes = Table::usual();
            image.has_codes = false;
        }
        let picture = whole(&image.file());
        let format = picture.format();
        prop_assert_eq!(format.layout, layout);
        prop_assert_eq!((format.width as usize, format.height as usize), size);
        check(&image, &picture);
    }

    #[test]
    fn nothing_panics_or_takes_too_much(
        seed: u64,
        shape in 0..SHAPES.len(),
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..6),
        cut in any::<prop::sample::Index>(),
        interval in 0..4_usize,
    ) {
        let mut image = Image::random((40, 30), SHAPES[shape].1, &mut Random(seed));
        image.interval = interval;
        let mut file = image.file();
        // Most of the time the change is in one of the headers.
        let headers = file.windows(2).position(|bytes| bytes == [0xFF, 0xDA]).unwrap() + 14;
        for (index, (place, value)) in changes.iter().enumerate() {
            let end = if index % 2 == 0 { headers } else { file.len() };
            let place = place.index(end);
            file[place] = *value;
        }
        if seed % 4 == 0 {
            file.truncate(cut.index(file.len()));
        }
        let most = 1 << 20;
        match Decoder::new(most).decode(&file) {
            Ok(decoded) => {
                let stored: usize = shown(&decoded.picture).iter().map(Vec::len).sum();
                prop_assert!(stored <= 1 << 20);
                prop_assert!(decoded.size <= file.len());
            }
            Err(Error::OverLimit(limit)) => prop_assert_eq!(limit, most),
            Err(_) => {}
        }
    }
}

#[test]
fn a_picture_that_was_encoded_comes_back() {
    let sample = |plane: usize, x: usize, y: usize| -> u8 {
        u8::try_from([40 + x, 200 - y, 100 + usize::midpoint(x, y)][plane]).unwrap()
    };
    for (chroma, layout) in [
        (Chroma::Half, Layout::Yuv420),
        (Chroma::Full, Layout::Yuv444),
    ] {
        let format = Format::new(150, 101, Layout::Rgb, 8);
        let original = picture::<u8>(format, Edges::default(), sample);
        let encoder = Encoder::new(100).unwrap().chroma(chroma);
        let found = whole(&encoder.encode(&original).unwrap());

        let mut expected = Format::new(150, 101, layout, 8);
        expected.siting = Siting::Center;
        expected.color = Color {
            primaries: 1,
            transfer: 13,
            matrix: 5,
            range: Range::Full,
        };
        assert_eq!(*found.format(), expected);
        let rendering = Rendering::new(150, 101);
        let seen = found.rendered(Color::UNKNOWN, &rendering).unwrap();
        for (found, original) in shown(&seen).iter().zip(shown(&original)) {
            for (found, original) in found.iter().zip(original) {
                assert!((found - original).abs() <= 3, "{found} for {original}");
            }
        }
    }
}

#[test]
fn colors_are_what_the_file_says() {
    let jfif = segment(0xE0, b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0");
    let adobe = |kind| segment(0xEE, &[b"Adobe\0\x64\0\0\0\0", &[kind][..]].concat());
    let other = segment(0xEE, b"Another\0\0\0\0\0\0");
    for (added, names, layout) in [
        (vec![], [1, 2, 3], Layout::Yuv444),
        (vec![], *b"RGB", Layout::Rgb),
        (jfif.clone(), *b"RGB", Layout::Yuv444),
        (adobe(0), [1, 2, 3], Layout::Rgb),
        (adobe(1), *b"RGB", Layout::Yuv444),
        ([jfif, adobe(0)].concat(), [1, 2, 3], Layout::Yuv444),
        (other, [1, 2, 3], Layout::Yuv444),
    ] {
        let mut image = Image::random((20, 10), &[(1, 1); 3], &mut Random(1));
        image.added = added;
        for (plane, name) in image.planes.iter_mut().zip(names) {
            plane.name = name;
        }
        let picture = whole(&image.file());
        let format = picture.format();
        assert_eq!(format.layout, layout);
        let matrix = if layout == Layout::Rgb { 0 } else { 5 };
        assert_eq!(
            (format.color.matrix, format.color.range),
            (matrix, Range::Full)
        );
        check(&image, &picture);
    }
}

/// Some programs give all planes the same name.
#[test]
fn planes_with_the_same_name_are_taken_in_turn() {
    let mut image = Image::random((20, 10), &[(2, 1), (1, 1), (1, 1)], &mut Random(2));
    image.planes.iter_mut().for_each(|plane| plane.name = 1);
    check(&image, &whole(&image.file()));
}

#[test]
fn only_missing_parts_are_gray() {
    let image = with_markers(3);
    let picture = whole(&image.file());
    let parts = image.data(&[0, 1, 2]);
    let file = image.file();
    let marker = |number: usize| [0xFF, 0xD0 + u8::try_from(number % 8).unwrap()];
    for start in 0..8 {
        for end in start + 1..=8 {
            if (start, end) == (0, 8) {
                continue;
            }
            // Those from `start` on until `end` are missing, together with the marker before each.
            let mut from = file
                .windows(parts[0].len())
                .position(|part| part == parts[0]);
            let mut to = from;
            for (index, part) in parts.iter().enumerate() {
                let size = part.len() + 2;
                if index < start {
                    from = from.map(|from| from + size);
                }
                if index < end {
                    to = to.map(|to| to + size);
                }
            }
            let (from, to) = (from.unwrap(), to.unwrap());
            let mut lost = file.clone();
            if end == 8 {
                lost.drain(from - 2..to - 2);
            } else if start == 0 {
                // The first one has no marker. That after the last one that is missing is there, but not the first.
                lost.drain(from..to - 2);
            } else {
                lost.drain(from..to);
                lost[from - 2..from].copy_from_slice(&marker(end - 1));
            }
            let found = decode(&lost).unwrap();
            assert!(found.is_damaged, "{start} to {end}");
            let (gray, right) = units(&found.picture, &picture);
            assert_eq!(gray, (start..end).collect::<Vec<_>>(), "{start} to {end}");
            let expected: Vec<_> = (0..8).filter(|unit| !(start..end).contains(unit)).collect();
            assert_eq!(right, expected, "{start} to {end}");
        }
    }
}

#[test]
fn damage_ends_at_the_next_marker() {
    let image = with_markers(4);
    let picture = whole(&image.file());
    let file = image.file();
    let start = file
        .windows(2)
        .position(|bytes| bytes == [0xFF, 0xD2])
        .unwrap()
        + 2;
    let mut damaged = file.clone();
    // This can't come in the data, and nothing starts with it.
    damaged[start..start + 2].copy_from_slice(&[0xFF, 0x37]);
    let found = decode(&damaged).unwrap();
    assert!(found.is_damaged);
    let (_, right) = units(&found.picture, &picture);
    assert_eq!(right, [0, 1, 2, 4, 5, 6, 7]);
}

#[test]
fn a_marker_with_a_wrong_number_moves_nothing() {
    let image = with_markers(12);
    let file = image.file();
    let picture = whole(&file);
    for number in 0..7 {
        let marker = [0xFF, 0xD0 + number];
        let place = file.windows(2).position(|bytes| bytes == marker).unwrap() + 1;
        for other in (0..8).filter(|&other| other != number) {
            let mut wrong = file.clone();
            wrong[place] = 0xD0 + other;
            let found = decode(&wrong).unwrap();
            assert!(found.is_damaged, "{number} as {other}");
            let (_, right) = units(&found.picture, &picture);
            assert_eq!(right, (0..8).collect::<Vec<_>>(), "{number} as {other}");
        }
    }
}

#[test]
fn more_data_than_the_image_has_is_damage() {
    let mut image = with_markers(13);
    let file = image.file();
    let end = file.len() - 2;
    // A marker after the last part does nothing.
    whole(&[&file[..end], &[0xFF, 0xD7, 0xFF, 0xD9]].concat());

    // Only the upper one of two rows is left, and there is as much again. That can also be very little.
    let size = |file: &[u8]| {
        let place = file.windows(2).position(|bytes| bytes == [0xFF, 0xC1]);
        place.unwrap() + 5
    };
    let mut lower = file.clone();
    lower[size(&file)..][..2].copy_from_slice(&[0, 16]);
    let found = decode(&lower).unwrap();
    assert!(found.is_damaged);
    assert_eq!(
        (found.picture.format().height, found.size),
        (16, file.len())
    );

    image
        .planes
        .iter_mut()
        .for_each(|plane| plane.numbers.fill([0; 64]));
    image.codes = Table::usual();
    let mut lower = image.file();
    let place = size(&lower);
    lower[place..][..2].copy_from_slice(&[0, 16]);
    assert!(decode(&lower).unwrap().is_damaged);
}

/// In random blocks, the longest ones hardly ever come up.
#[test]
fn each_of_the_usual_codes_is_known() {
    let mut image = Image::random((16 * 8, 11 * 8), &[(1, 1); 3], &mut Random(14));
    image.codes = Table::usual();
    image.has_codes = false;
    image.steps = [[1; 64]; 4];
    for (index, plane) in image.planes.iter_mut().enumerate() {
        plane.table = index.min(1);
        for (at, block) in plane.numbers.iter_mut().enumerate() {
            // Each number of zeros before a number, with each number of bits. The last ones are after 16 zeros and more.
            let (zeros, size) = (at % 16, at / 16 + 1);
            *block = [0; 64];
            // The first number changes by 0 to 11 bits.
            let first = [0, 1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024];
            block[0] = if at % 2 == 0 { 0 } else { first[at / 2 % 12] };
            let (place, size) = if size > 10 {
                (zeros + 17, 1)
            } else {
                (zeros + 1, size)
            };
            block[ORDER[place]] = (1 << size) - 1;
        }
    }
    check(&image, &whole(&image.file()));
}

#[test]
fn numbers_that_are_too_large_stay_at_the_end_of_the_range() {
    let mut image = Image::random((20 * 8, 8), &[(1, 1)], &mut Random(15));
    image.steps = [[65_535; 64]; 4];
    for (count, block) in (1..).zip(&mut image.planes[0].numbers) {
        *block = [0; 64];
        block[0] = 2047 * count;
    }
    check(&image, &whole(&image.file()));
}

#[test]
fn what_comes_before_a_cut_is_there() {
    let image = Image::random((40, 40), &[(1, 1)], &mut Random(5));
    let file = image.file();
    let whole = shown(&whole(&file)).remove(0);
    let start = file.len() - 2 - image.data(&[0])[0].len();
    let mut last = 0;
    for size in 0..file.len() {
        let found = decode(&file[..size]);
        if size < start {
            assert!(found.is_err(), "{size}");
            continue;
        }
        let Ok(found) = found else {
            assert_eq!(last, 0, "{size}");
            assert_eq!(found.err(), Some(Error::Damaged));
            continue;
        };
        assert_eq!(found.size, size);
        let samples = &shown(&found.picture)[0];
        let mut blocks = 0..25;
        let is_right = |block: &usize| {
            let own = |at: &usize| at / 40 / 8 * 5 + at % 40 / 8 == *block;
            (0..1600).filter(own).all(|at| samples[at] == whole[at])
        };
        let count = blocks.find(|block| !is_right(block)).unwrap_or(25);
        assert!(count >= last, "{size}: {count} blocks after {last}");
        last = count;
        // Only the marker at the end may be missing without a loss.
        assert_eq!(found.is_damaged, size < file.len() - 2, "{size}");
    }
    assert_eq!(last, 25);
}

#[test]
fn what_follows_an_image_is_left_alone() {
    let image = Image::random((30, 30), &[(1, 1)], &mut Random(6));
    let file = image.file();
    let size = |after: &[u8]| {
        let decoded = decode(&[&file, after].concat()).unwrap();
        assert!(!decoded.is_damaged);
        decoded.size
    };
    assert_eq!(size(&[0; 20]), file.len());
    assert_eq!(size(&file), file.len());

    // The end is missing, and another one starts.
    let short = &file[..file.len() - 2];
    let decoded = decode(&[short, &file].concat()).unwrap();
    assert_eq!((decoded.size, decoded.is_damaged), (short.len(), false));

    // What is in a segment doesn't end it.
    let comment = segment(0xFE, b"\xFF\xD9\xFF\xD8");
    let decoded = decode(&[short, &comment, &[0xFF, 0xD9], &file].concat()).unwrap();
    assert_eq!(
        (decoded.size, decoded.is_damaged),
        (file.len() + comment.len(), false)
    );

    // A few bytes before a marker do nothing, nor does any number of those that a marker can start with.
    for (added, is_damaged) in [(&[0; 4][..], false), (&[0; 5], true), (&[0xFF; 9], false)] {
        let decoded = decode(&[short, added, &[0xFF, 0xD9]].concat()).unwrap();
        assert_eq!(decoded.is_damaged, is_damaged, "{added:?}");
        assert_eq!(decoded.size, file.len() + added.len());
    }
}

#[test]
fn segments_that_say_nothing_new_are_skipped() {
    let mut image = Image::random((20, 10), &[(1, 1)], &mut Random(11));
    let picture = whole(&image.file());
    let comment = segment(0xFE, b"\xFF\xD9");
    image.added = [comment, segment(0xE1, b"Exif\0\0"), segment(0xDC, &[0, 10])].concat();
    assert_eq!(shown(&whole(&image.file())), shown(&picture));

    // These belong nowhere outside of the data, and neither do bytes without a marker.
    for added in [&[0xFF, 0xD3][..], &[0xFF, 0x01], &[7]] {
        image.added = added.to_vec();
        let found = decode(&image.file()).unwrap();
        assert!(found.is_damaged, "{added:?}");
        assert_eq!(shown(&found.picture), shown(&picture));
    }
}

#[test]
fn some_planes_can_be_missing() {
    let mut image = Image::random((30, 30), &[(1, 1); 3], &mut Random(7));
    image.scans = vec![vec![0], vec![2]];
    let found = decode(&image.file()).unwrap();
    assert!(found.is_damaged);
    let planes = shown(&found.picture);
    assert!(planes[1].iter().all(|&sample| sample == 128));

    // One that comes twice is wrong, but what was there before stays.
    image.scans = vec![vec![0], vec![0], vec![1, 2]];
    let found = decode(&image.file()).unwrap();
    assert!(found.is_damaged);
    assert_eq!(shown(&found.picture)[0], planes[0]);
}

#[test]
fn what_is_not_supported_is_named() {
    let mut image = Image::random((30, 30), &[(1, 1); 3], &mut Random(8));
    let file = image.file();
    let header = file
        .windows(2)
        .position(|bytes| bytes == [0xFF, 0xC1])
        .unwrap();
    let with = |place: usize, value: u8| {
        let mut file = file.clone();
        file[header + place] = value;
        decode(&file).err()
    };
    for (kinds, feature) in [
        (&[0xC2][..], Feature::Progressive),
        (&[0xC3], Feature::Lossless),
        (
            &[0xC5, 0xC6, 0xC7, 0xCD, 0xCE, 0xCF, 0xDE, 0xDF],
            Feature::Hierarchical,
        ),
        (&[0xC9, 0xCA, 0xCB, 0xCC], Feature::Arithmetic),
    ] {
        for &kind in kinds {
            assert_eq!(with(1, kind), Some(Error::Unsupported(feature)), "{kind:X}");
        }
    }
    assert_eq!(with(1, 0xC0), None);
    assert_eq!(with(4, 12), Some(Error::Unsupported(Feature::Bits(12))));
    let mut lower = file.clone();
    lower[header + 5..header + 7].fill(0);
    assert_eq!(
        decode(&lower).err(),
        Some(Error::Unsupported(Feature::LaterHeight))
    );

    // The first plane has to be the finest, and the others alike.
    for blocks in [
        [(1, 1), (2, 1), (1, 1)],
        [(2, 2), (2, 1), (1, 2)],
        [(3, 1), (1, 1), (1, 1)],
        [(3, 1), (2, 1), (2, 1)],
        [(2, 1), (2, 2), (2, 2)],
        [(1, 4), (1, 1), (1, 1)],
    ] {
        image
            .planes
            .iter_mut()
            .zip(blocks)
            .for_each(|(plane, blocks)| plane.blocks = blocks);
        let mut file = file[..header].to_vec();
        file.extend(segment(0xC0, &image.header()));
        file.extend(segment(0xDA, &[3, 1, 0, 2, 0, 3, 0, 0, 63, 0]));
        assert_eq!(
            decode(&file).err(),
            Some(Error::Unsupported(Feature::Sampling)),
            "{blocks:?}"
        );
    }

    let print = [
        8, 0, 1, 0, 1, 4, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0, 4, 0x11, 0,
    ];
    let file = [&[0xFF, 0xD8], &segment(0xC0, &print)[..]].concat();
    assert_eq!(
        decode(&file).err(),
        Some(Error::Unsupported(Feature::Planes(4)))
    );
}

/// These bits as the data of a scan, up to the end of the image.
fn coded(bits: &str) -> Vec<u8> {
    let mut bits: Vec<u8> = bits.bytes().filter(|&bit| bit != b' ').collect();
    bits.resize(bits.len().next_multiple_of(8), b'1');
    let mut data = Vec::new();
    for byte in bits.chunks(8) {
        let byte = byte.iter().fold(0, |byte, bit| byte << 1 | (bit - b'0'));
        data.push(byte);
        if byte == 0xFF {
            data.push(0);
        }
    }
    data.extend([0xFF, 0xD9]);
    data
}

#[test]
fn numbers_that_a_block_has_no_place_for_are_damage() {
    let start = [
        &[0xFF, 0xD8][..],
        &segment(0xC0, &[8, 0, 8, 0, 8, 1, 1, 0x11, 0]),
        &segment(0xDB, &[&[0][..], &[1; 64]].concat()),
    ]
    .concat();
    let scan = segment(0xDA, &[1, 1, 0, 0, 63, 0]);
    let error = |parts: &[&[u8]]| decode(&[&start, &parts.concat()[..]].concat()).err();

    // Three times or four times 16 zeros. The latter are more than the block has.
    let few = coded(&["00", &"11111111001".repeat(3), "1010"].concat());
    assert_eq!(error(&[&scan, &few]), None);
    let many = coded(&["00", &"11111111001".repeat(4)].concat());
    let found = error(&[&scan, &many]);
    assert_eq!(found, Some(Error::Damaged));

    // The only code is 0. It is for a first number of 11 or 12 bits, of which the latter is too large.
    for (size, expected) in [(11, None), (12, Some(Error::Damaged))] {
        let mut table = [0; 18];
        (table[1], table[17]) = (1, size);
        let table = segment(0xC4, &table);
        let data = coded(&["0", &"1".repeat(size.into()), "1010"].concat());
        assert_eq!(error(&[&table, &scan, &data]), expected);
    }
}

#[test]
fn what_is_wrong_is_named() {
    let start = [0xFF, 0xD8];
    let header = segment(0xC0, &[8, 0, 8, 0, 8, 1, 1, 0x11, 0]);
    let steps = segment(0xDB, &[&[0][..], &[1; 64]].concat());
    let scan = segment(0xDA, &[1, 1, 0, 0, 63, 0]);
    let error = |parts: &[&[u8]]| decode(&[&start, &parts.concat()[..]].concat()).err();
    // With the usual codes, 0 for the first number and "the rest is zeros".
    let data = coded("00 1010");
    assert_eq!(error(&[&header, &steps, &scan, &data]), None);

    assert_eq!(decode(&[]).err(), Some(Error::Short));
    assert_eq!(decode(b"\x89PNG").err(), Some(Error::NoStart));
    assert_eq!(error(&[]), Some(Error::NoImage));
    assert_eq!(error(&[&steps, &[0xFF, 0xD9]]), Some(Error::NoImage));
    assert_eq!(error(&[&header[..9]]), Some(Error::Short));
    assert_eq!(error(&[&header, &steps]), Some(Error::Damaged));
    assert_eq!(error(&[&header, &steps, &scan]), Some(Error::Damaged));
    assert_eq!(
        error(&[&steps, &scan]),
        Some(Error::Missing("image header"))
    );
    assert_eq!(
        error(&[&header, &scan, &data]),
        Some(Error::Missing("quantization table"))
    );
    let other = segment(0xDA, &[1, 1, 0x20, 0, 63, 0]);
    assert_eq!(
        error(&[&header, &steps, &other]),
        Some(Error::Missing("Huffman table"))
    );

    let mut zero = steps.clone();
    zero[40] = 0;
    let part = |kind: u8, counts: [u8; 2]| {
        let mut data = vec![kind];
        data.extend(counts);
        data.extend([0; 14 + 3]);
        segment(0xC4, &data)
    };
    for (bad, name) in [
        (zero, "quantization table"),
        (segment(0xDB, &[0; 64]), "quantization table"),
        (segment(0xDB, &[4; 65]), "quantization table"),
        (segment(0xDB, &[0x20; 65]), "quantization table"),
        // Three codes of one bit, two and one of two bits, codes without values, and a table that can't be.
        (part(0, [3, 0]), "Huffman table"),
        (part(0, [2, 1]), "Huffman table"),
        (part(0, [0, 4]), "Huffman table"),
        (part(4, [1, 2]), "Huffman table"),
        (part(0x20, [1, 2]), "Huffman table"),
        // Two codes of one bit, and one of 16.
        (
            segment(
                0xC4,
                &[0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0],
            ),
            "Huffman table",
        ),
        (
            segment(0xC0, &[8, 0, 8, 0, 0, 1, 1, 0x11, 0]),
            "image header",
        ),
        (
            segment(0xC0, &[8, 0, 8, 0, 8, 1, 1, 0x51, 0]),
            "image header",
        ),
        (
            segment(0xC0, &[8, 0, 8, 0, 8, 1, 1, 0x10, 0]),
            "image header",
        ),
        (
            segment(0xC0, &[8, 0, 8, 0, 8, 1, 1, 0x11, 4]),
            "image header",
        ),
        (
            segment(0xC0, &[8, 0, 8, 0, 8, 3, 1, 0x11, 0]),
            "image header",
        ),
        (segment(0xC8, &[8, 0, 8, 0, 8, 1, 1, 0x11, 0]), "marker"),
        (segment(0xDD, &[1]), "restart interval"),
        (vec![0xFF, 0xE5, 0, 1], "length"),
        (vec![0xFF, 0x02, 0, 2], "marker"),
        ([&header[..], &header].concat(), "second image header"),
        (
            [&header[..], &segment(0xDA, &[1, 2, 0, 0, 63, 0])].concat(),
            "scan header",
        ),
        (
            [&header[..], &segment(0xDA, &[1, 1, 4, 0, 63, 0])].concat(),
            "scan header",
        ),
        (
            [&header[..], &segment(0xDA, &[0, 0, 63, 0])].concat(),
            "scan header",
        ),
        (
            [&header[..], &segment(0xDA, &[2, 1, 0, 1, 0, 0, 63, 0])].concat(),
            "scan header",
        ),
    ] {
        assert_eq!(error(&[&bad]), Some(Error::Value(name)), "{bad:X?}");
    }
}

#[test]
fn only_a_plane_that_is_alone_can_have_many_blocks() {
    // Several planes in a scan can't have more than ten in a unit.
    let mut large = Image::random((30, 30), &[(4, 4), (2, 2), (2, 2)], &mut Random(9));
    assert_eq!(
        decode(&large.file()).err(),
        Some(Error::Value("scan header"))
    );
    large.scans = vec![vec![0], vec![1], vec![2]];
    check(&large, &whole(&large.file()));
}

#[test]
fn a_picture_takes_no_more_than_is_allowed() {
    let file = Image::random((17, 9), &[(2, 2), (1, 1), (1, 1)], &mut Random(10)).file();
    // Two units of 16 by 16, with half as many samples for colors.
    assert!(Decoder::new(32 * 16 * 3 / 2).decode(&file).is_ok());
    let error = Decoder::new(32 * 16 * 3 / 2 - 1).decode(&file).err();
    assert_eq!(error, Some(Error::OverLimit(767)));
}
