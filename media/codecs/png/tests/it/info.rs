//! Tests of what is read without decoding an image.

use compression::zlib;
use media_picture::{Color, Layout};
use media_png::{Error, Info};
use proptest::prelude::*;

use crate::decoder::decode;
use crate::put::{Image, images, put, stored};

/// A chunk.
type Note = ([u8; 4], Vec<u8>);

/// A small gray image with these chunks before its rows.
fn with(notes: &[Note]) -> Image {
    let mut image = Image::new((3, 2), 0, 8, vec![10, 20, 30, 40, 50, 60]);
    image.notes = notes.to_vec();
    image
}

/// What it says.
fn read(image: &Image) -> Info {
    Info::read(&image.file()).expect("a good file")
}

/// A chunk with a color profile.
fn profile(stream: &[u8]) -> Note {
    (*b"iCCP", [b"a name\0\0", stream].concat())
}

proptest! {
    /// Whatever can be decoded can also be described, and in the same way.
    #[test]
    fn it_is_what_decoding_finds(
        image in images(12),
        note in prop::sample::select(vec![
            None,
            Some((*b"sRGB", vec![0])),
            Some((*b"cICP", vec![9, 16, 0, 1])),
            Some(profile(&[])),
        ]),
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..4),
        end in prop::option::of(any::<prop::sample::Index>()),
    ) {
        let mut image = image;
        image.notes.extend(note);
        let mut file = image.file();
        for (place, byte) in changes {
            let place = place.index(file.len());
            file[place] = byte;
        }
        file.truncate(end.map_or(file.len(), |end| end.index(file.len())));
        let info = Info::read(&file);
        if let Ok(decoded) = decode(&file) {
            let info = info.expect("a header");
            prop_assert_eq!(&info.format, decoded.picture.format());
            prop_assert_eq!(info.has_alpha, decoded.alpha.is_some());
        }
    }

    /// Whatever is where a profile should be. What comes before a wrong byte is there.
    #[test]
    fn damaged_profiles(
        bytes in prop::collection::vec(0..4_u8, 0..2_000),
        place in any::<prop::sample::Index>(),
        change in 1..=255_u8,
    ) {
        let mut stream = zlib::Encoder::encode(&bytes);
        let whole = read(&with(&[profile(&stream)])).profile.expect("a profile");
        prop_assert_eq!(&whole, &bytes);
        let place = place.index(stream.len());
        let cut = read(&with(&[profile(&stream[..place])])).profile.expect("a profile");
        prop_assert!(bytes.starts_with(&cut));
        // All but the checksum is enough.
        prop_assert!(place < stream.len() - 4 || cut == bytes);
        stream[place] ^= change;
        prop_assert!(read(&with(&[profile(&stream)])).profile.is_some());
    }
}

#[test]
fn profiles_are_decompressed() {
    let found = |note: Note| read(&with(&[note])).profile;
    assert_eq!(read(&with(&[])).profile, None);
    assert_eq!(
        found(profile(&stored(b"a profile"))),
        Some(b"a profile".to_vec())
    );
    // Without a name, with another method, or with nothing at all.
    let stream = stored(b"a profile");
    let no_name = [b"\0\0", &stream[..]].concat();
    assert_eq!(found((*b"iCCP", no_name)), Some(b"a profile".to_vec()));
    let other_method = [b"a\0\x01", &stream[..]].concat();
    for data in [&b""[..], b"a", b"a\0", &other_method] {
        assert_eq!(found((*b"iCCP", data.to_vec())), Some(vec![]), "{data:?}");
    }
    // One with a wrong checksum is left out, as when decoding.
    let mut file = with(&[profile(&stream)]).file();
    let place = file.windows(4).position(|kind| kind == b"iCCP");
    file[place.expect("the chunk") + 20] ^= 1;
    assert_eq!(Info::read(&file).expect("a file").profile, None);
    assert!(decode(&file).expect("a file").is_damaged);

    // The first one counts.
    let both = with(&[profile(&stored(b"one")), profile(&stored(b"two"))]);
    assert_eq!(read(&both).profile, Some(b"one".to_vec()));
}

/// A few bytes can stand for very many.
#[test]
fn a_profile_takes_no_more_than_16_mib() {
    let stream = zlib::Encoder::encode(&vec![0; 40_000_000]);
    assert!(stream.len() < 100_000);
    let found = read(&with(&[profile(&stream)])).profile;
    assert_eq!(found.map(|profile| profile.len()), Some(1 << 24));
}

/// It can be before the image or after it.
#[test]
fn what_a_camera_noted() {
    let exif = |bytes: &[u8]| (*b"eXIf", bytes.to_vec());
    let of = |file: &[u8]| Info::read(file).expect("a good file").exif;
    let without = with(&[]).file();
    assert_eq!(of(&without), None);
    let early = with(&[exif(b"II"), exif(b"MM")]).file();
    assert_eq!(of(&early), Some(b"II".to_vec()));

    let (image, end) = without.split_at(without.len() - 12);
    let late = |chunks: &[Note]| {
        let mut file = image.to_vec();
        for (kind, data) in chunks {
            put(&mut file, *kind, data);
        }
        file
    };
    let text = (*b"tEXt", b"a\0b".to_vec());
    let there = late(&[text.clone(), exif(b"MM"), exif(b"II")]);
    assert_eq!(of(&[&there, end].concat()), Some(b"MM".to_vec()));
    // Also without an end, but not after it.
    assert_eq!(of(&there), Some(b"MM".to_vec()));
    assert_eq!(of(&late(&[(*b"IEND", vec![]), exif(b"MM")])), None);
    // One that is cut is left out.
    for cut in 1..=12 {
        let file = late(&[exif(b"MMMMMMMM")]);
        assert_eq!(of(&file[..file.len() - cut]), None);
    }

    // What comes before the image counts more.
    let both = [&early[..early.len() - 12], &there[image.len()..]].concat();
    assert_eq!(of(&both), Some(b"II".to_vec()));

    // With a wrong checksum it is as if it weren't there, on either side of the image.
    for (note, other) in [(early, b"MM"), (there, b"II")] {
        let mut file = note;
        let place = file.windows(4).position(|kind| kind == b"eXIf");
        file[place.expect("the chunk") + 4] ^= 1;
        assert_eq!(of(&file), Some(other.to_vec()));
        assert!(!decode(&file).expect("a file").is_damaged);
    }
}

#[test]
fn animations_are_named() {
    let note = (*b"acTL", vec![0, 0, 0, 2, 0, 0, 0, 0]);
    assert!(!read(&with(&[])).is_animated);
    // Two numbers are needed, and at least one frame.
    for data in [
        &[][..],
        &[1; 4],
        &[1; 7],
        &[1; 9],
        &[0, 0, 0, 0, 1, 1, 1, 1],
    ] {
        let image = with(&[(*b"acTL", data.to_vec())]);
        assert!(!read(&image).is_animated, "{data:?}");
    }
    let mut file = with(&[note]).file();
    assert!(Info::read(&file).expect("a file").is_animated);
    let place = file.windows(4).position(|kind| kind == b"acTL");
    file[place.expect("the chunk") + 4] ^= 1;
    assert!(!Info::read(&file).expect("a file").is_animated);
}

#[test]
fn nothing_after_the_header_of_the_rows_is_needed() {
    let mut image = with(&[(*b"tRNS", vec![0, 10]), (*b"sRGB", vec![0])]);
    let file = image.file();
    let info = read(&image);
    assert_eq!((info.format.width, info.format.height), (3, 2));
    assert_eq!(
        (info.format.layout, info.format.color),
        (Layout::Gray, Color::SRGB)
    );
    assert!(info.has_alpha && !info.is_animated);
    let place = file
        .windows(4)
        .position(|kind| kind == b"IDAT")
        .expect("rows")
        + 4;
    assert_eq!(Info::read(&file[..place]), Ok(info));
    assert_eq!(Info::read(&file[..place - 1]), Err(Error::Short));

    assert_eq!(Info::read(b"\xFF\xD8"), Err(Error::NoStart));
    image.notes = vec![(*b"IEND", vec![])];
    assert_eq!(Info::read(&image.file()), Err(Error::NoImage));
    image.kind = 3;
    image.notes = vec![];
    assert_eq!(Info::read(&image.file()), Err(Error::Missing("palette")));
}
