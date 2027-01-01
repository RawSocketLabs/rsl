//! Tests of what is read without decoding an image.

use media_jpeg::{Encoder, Error, Feature, Info};
use media_picture::{Color, Edges, Format, Layout};
use proptest::prelude::*;

use crate::decoder::decode;
use crate::picture;
use crate::put::{Image, Pass, Random, segment};

/// An image with these segments before everything else.
fn with(added: &[Vec<u8>]) -> Vec<u8> {
    let mut image = Image::random((20, 10), &[(1, 1); 3], &mut Random(1));
    image.added = added.concat();
    image.file()
}

/// A part of a profile, as its number, how many there are, and its bytes.
fn part(content: &[u8]) -> Vec<u8> {
    segment(0xE2, &[b"ICC_PROFILE\0", content].concat())
}

/// Where the first scan of a good file starts.
fn scan(file: &[u8]) -> usize {
    let mut place = 2;
    while file[place + 1] != 0xDA {
        place += 2 + usize::from(u16::from_be_bytes([file[place + 2], file[place + 3]]));
    }
    place
}

proptest! {
    /// Whatever can be decoded can also be described, and in the same way.
    #[test]
    fn it_is_what_decoding_finds(
        seed: u64,
        size in (1..40_usize, 1..40_usize),
        shape in prop::sample::select(vec![vec![(1, 1)], vec![(1, 1); 3], vec![(2, 2), (1, 1), (1, 1)]]),
        is_progressive: bool,
        is_rgb: bool,
        colors in prop::option::of((prop::sample::select(vec![
            segment(0xE0, b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0"),
            segment(0xEE, b"Adobe\0\x64\0\0\0\0\0"),
            segment(0xEE, b"Adobe\0\x64\0\0\0\0\x01"),
        ]), any::<bool>())),
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..4),
        end in prop::option::of(any::<prop::sample::Index>()),
    ) {
        let mut random = Random(seed);
        let mut image = Image::random(size, &shape, &mut random);
        if is_progressive {
            image.passes = Pass::random(shape.len(), true, &mut random);
        }
        // Red, green and blue all have to be whole.
        let is_whole = shape.iter().all(|&blocks| blocks == (1, 1));
        let colors = colors.filter(|(says, _)| is_whole || !says.ends_with(&[0x64, 0, 0, 0, 0, 0]));
        if is_rgb && is_whole {
            for (plane, name) in image.planes.iter_mut().zip(*b"RGB") {
                plane.name = name;
            }
        }
        image.added = [segment(0xE1, b"Exif\0\0II"), part(&[1, 1, 7])].concat();
        if let Some((colors, true)) = &colors {
            image.added.extend_from_slice(colors);
        }
        let mut file = image.file();
        // What says how the colors are stored can also be after the image header.
        if let Some((colors, false)) = colors {
            let scan = scan(&file);
            file.splice(scan..scan, colors);
        }
        if changes.is_empty() && end.is_none() {
            let info = Info::read(&file).expect("a good file");
            prop_assert_eq!(info.is_progressive, is_progressive);
            prop_assert_eq!(info.exif.as_deref(), Some(&b"II"[..]));
            prop_assert_eq!(info.profile.as_deref(), Some(&[7][..]));
        }
        for (place, byte) in changes {
            let place = place.index(file.len());
            file[place] = byte;
        }
        file.truncate(end.map_or(file.len(), |end| end.index(file.len())));
        let info = Info::read(&file);
        if let Ok(decoded) = decode(&file) {
            prop_assert_eq!(&info.expect("a header").format, decoded.picture.format());
        }
    }
}

/// The longest one that there can be has more than one segment can hold.
#[test]
fn profiles_come_in_parts() {
    let profile = |added: &[Vec<u8>]| Info::read(&with(added)).expect("a good file").profile;
    assert_eq!(profile(&[]), None);
    assert_eq!(profile(&[part(&[1, 1, 5, 6])]), Some(vec![5, 6]));
    let long: Vec<Vec<u8>> = (1..=255)
        .map(|number| part(&[&[number, 255][..], &[number; 300]].concat()))
        .collect();
    let expected: Vec<u8> = (1..=255).flat_map(|number| [number; 300]).collect();
    assert_eq!(profile(&long), Some(expected));

    // The number counts, and not the place. Of two with the same one, the first counts.
    let mixed = [[2, 3, 7], [3, 3, 8], [2, 3, 9], [1, 3, 6]].map(|content| part(&content));
    assert_eq!(profile(&mixed), Some(vec![6, 7, 8]));
    // There is something, but not all of it, or nothing that can be read.
    assert_eq!(
        profile(&[part(&[1, 3, 6]), part(&[3, 3, 8])]),
        Some(vec![6])
    );
    for content in [&[][..], &[1], &[0, 1, 5], &[2, 2, 5]] {
        assert_eq!(profile(&[part(content)]), Some(vec![]), "{content:?}");
    }
    // Something else that uses the same marker, as images with several others in them.
    assert_eq!(profile(&[segment(0xE2, b"MPF\0\x01\x01\x05")]), None);
}

#[test]
fn what_a_camera_noted_is_the_first_of_its_kind() {
    let exif = |added: &[Vec<u8>]| Info::read(&with(added)).expect("a good file").exif;
    assert_eq!(exif(&[]), None);
    let of = |text: &[u8]| segment(0xE1, text);
    let other = of(b"http://ns.adobe.com/xap/1.0/\0<x/>");
    assert_eq!(exif(std::slice::from_ref(&other)), None);
    let found = exif(&[other, of(b"Exif\0\0MM"), of(b"Exif\0\0II")]);
    assert_eq!(found.as_deref(), Some(&b"MM"[..]));
    assert_eq!(exif(&[of(b"Exif\0\0")]), Some(vec![]));
    assert_eq!(exif(&[of(b"Exif\0\xFFII")]), Some(b"II".to_vec()));
    assert_eq!(exif(&[of(b"Exif\0")]), None);
}

/// What comes after the header, but before the data, is still read, and the last word on the colors is the same as for
/// decoding.
#[test]
fn all_up_to_the_data_counts() {
    let mut format = Format::new(20, 10, Layout::Rgb, 8);
    format.color = Color::SRGB;
    let source = picture::<u8>(format, Edges::default(), |_, x, _| x.to_le_bytes()[0]);
    let file = Encoder::new(90).unwrap().encode(&source).unwrap();
    let info = Info::read(&file).unwrap();
    assert_eq!((info.format.width, info.format.height), (20, 10));
    assert_eq!(info.format.layout, Layout::Yuv420);
    assert_eq!(
        (info.format.color.primaries, info.format.color.transfer),
        (1, 13)
    );
    assert!(!info.is_progressive && info.exif.is_none() && info.profile.is_none());

    let scan = scan(&file);
    let late = [segment(0xE1, b"Exif\0\0II"), part(&[1, 1, 5])].concat();
    let late = [&file[..scan], &late, &file[scan..]].concat();
    let found = Info::read(&late).unwrap();
    assert_eq!(
        (found.exif, found.profile),
        (Some(b"II".to_vec()), Some(vec![5]))
    );

    // Nothing after the start of the data is needed.
    assert_eq!(Info::read(&file[..scan + 14]), Ok(info));
}

#[test]
fn what_can_not_be_read_is_named() {
    let start = [0xFF, 0xD8];
    let header = segment(0xC0, &[8, 0, 8, 0, 8, 1, 1, 0x11, 0]);
    let scan = segment(0xDA, &[1, 1, 0, 0, 63, 0]);
    let error = |parts: &[&[u8]]| Info::read(&[&start, &parts.concat()[..]].concat()).err();
    assert_eq!(error(&[&header, &scan]), None);
    assert_eq!(Info::read(&[]).err(), Some(Error::Short));
    assert_eq!(Info::read(b"\x89PNG").err(), Some(Error::NoStart));
    assert_eq!(error(&[]), Some(Error::NoImage));
    assert_eq!(error(&[&[0xFF, 0xD9]]), Some(Error::NoImage));
    assert_eq!(error(&[&header[..9]]), Some(Error::Short));
    assert_eq!(error(&[&header]), Some(Error::Damaged));
    assert_eq!(error(&[&scan]), Some(Error::Missing("image header")));
    assert_eq!(
        error(&[&header, &header, &scan]),
        Some(Error::Value("second image header"))
    );
    for (marker, feature) in [
        (0xC3, Feature::Lossless),
        (0xC5, Feature::Hierarchical),
        (0xC9, Feature::Arithmetic),
        (0xDE, Feature::Hierarchical),
    ] {
        let mut other = header.clone();
        other[1] = marker;
        assert_eq!(error(&[&other, &scan]), Some(Error::Unsupported(feature)));
    }
    let shape = [8, 0, 8, 0, 8, 3, 1, 0x31, 0, 2, 0x21, 0, 3, 0x11, 0];
    assert_eq!(
        error(&[&segment(0xC0, &shape), &scan]),
        Some(Error::Unsupported(Feature::Sampling))
    );
    assert_eq!(
        Info::read(&with(&[])).unwrap().format.color,
        Color {
            matrix: 5,
            ..Color::SRGB
        }
    );
}
