//! JPEG and PNG files as sources, and the smaller images that are made of them.

use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Write};
use std::time::Duration;

use media::{
    Action, Caveat, Codec, Container, Coverage, Error, ErrorKind, Format, Image, Note, Refusal,
    Shot, Shown, Source, Stored, Thumbnail,
};
use media_jpeg::Encoder as Jpeg;
use media_picture::{Color, Edges, Format as Shape, Frame, Layout, Picture, Rendering, Turn};
use png::{BitDepth, ColorType, Decoder, Encoder, Info};
use proptest::prelude::*;

use crate::clip::{Clip, atom};
use crate::plan::Folder;

/// Its corners from the top left on, by row.
const CORNERS: [[u8; 3]; 4] = [[230, 20, 20], [20, 200, 20], [20, 20, 220], [220, 220, 220]];

/// Width and height of [`corners`].
const SIZE: (u32, u32) = (64, 32);

/// An image whose quarters have these colors.
fn corners() -> Vec<[u8; 3]> {
    let (width, height) = SIZE;
    let of = |x, y| CORNERS[usize::from(x >= width / 2) + 2 * usize::from(y >= height / 2)];
    (0..height)
        .flat_map(|y| (0..width).map(move |x| of(x, y)))
        .collect()
}

/// A PNG file, with what `set` says of it and these chunks before the image.
fn png(
    (width, height): (u32, u32),
    (kind, bits): (ColorType, BitDepth),
    samples: &[u8],
    set: impl FnOnce(&mut Info<'_>),
    chunks: &[([u8; 4], &[u8])],
) -> Vec<u8> {
    let mut info = Info::with_size(width, height);
    (info.color_type, info.bit_depth) = (kind, bits);
    set(&mut info);
    let mut file = Vec::new();
    let encoder = Encoder::with_info(&mut file, info).expect("a kind of PNG");
    let mut writer = encoder.write_header().expect("written");
    for (name, data) in chunks {
        writer
            .write_chunk(png::chunk::ChunkType(*name), data)
            .expect("written");
    }
    writer.write_image_data(samples).expect("written");
    writer.finish().expect("written");
    file
}

/// A PNG file of [`corners`] with these chunks.
fn rgb(chunks: &[([u8; 4], &[u8])]) -> Vec<u8> {
    let samples = corners().concat();
    let kind = (ColorType::Rgb, BitDepth::Eight);
    png(SIZE, kind, &samples, |_| (), chunks)
}

/// A JPEG file of [`corners`] with these segments.
fn jpeg(segments: &[(u8, &[u8])]) -> Vec<u8> {
    let shape = Shape::new(SIZE.0, SIZE.1, Layout::Rgb, 8);
    let mut frame = Frame::<u8>::new(shape, Edges::default(), 1 << 20).expect("small");
    for place in 0..3 {
        let values = corners().into_iter().map(|color| color[place]);
        let samples = frame.stored_mut(place).into_samples();
        samples
            .iter_mut()
            .zip(values)
            .for_each(|(to, from)| *to = from);
    }
    let encoder = Jpeg::new(95).expect("a quality");
    let mut file = encoder.encode(&Picture::from(frame)).expect("an image");
    let mut added = Vec::new();
    for (kind, data) in segments {
        let len = u16::try_from(data.len() + 2).expect("small");
        added.extend([0xFF, *kind]);
        added.extend(len.to_be_bytes());
        added.extend(*data);
    }
    file.splice(2..2, added);
    file
}

/// A TIFF block with a directory of these fields: number, kind, count, and the four bytes for the value.
fn block(is_little: bool, fields: &[(u16, u16, u32, [u8; 4])]) -> Vec<u8> {
    let short = |number: u16| {
        if is_little {
            number.to_le_bytes()
        } else {
            number.to_be_bytes()
        }
    };
    let long = |number: u32| {
        if is_little {
            number.to_le_bytes()
        } else {
            number.to_be_bytes()
        }
    };
    let mut block = if is_little { b"II" } else { b"MM" }.to_vec();
    block.extend(short(42));
    // It need not follow at once.
    block.extend(long(10));
    block.extend([0; 2]);
    block.extend(short(u16::try_from(fields.len()).expect("few")));
    for (number, kind, count, value) in fields {
        block.extend(short(*number));
        block.extend(short(*kind));
        block.extend(long(*count));
        block.extend(value);
    }
    block.extend(long(0));
    block
}

/// What cameras write for this orientation: some other fields, too.
fn noted(is_little: bool, value: u16) -> Vec<u8> {
    let [first, second] = if is_little {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    // What is after the value may be anything.
    let value = [first, second, 7, 7];
    let fields = [
        (271, 2, 3, *b"ab\0\0"),
        (274, 3, 1, value),
        (296, 3, 1, [0, 2, 0, 0]),
    ];
    block(is_little, &fields)
}

/// The data of a segment in a JPEG file for this block.
fn exif(block: &[u8]) -> Vec<u8> {
    [b"Exif\0\0", block].concat()
}

/// A color profile that only has the numbers of H.273 for its primaries and curve.
fn profile(primaries: u8, transfer: u8) -> Vec<u8> {
    let mut profile = vec![0; 128];
    profile[8..10].copy_from_slice(&[4, 0x40]);
    profile[12..24].copy_from_slice(b"mntrRGB XYZ ");
    profile[36..40].copy_from_slice(b"acsp");
    profile.extend(1_u32.to_be_bytes());
    profile.extend(b"cicp");
    profile.extend(144_u32.to_be_bytes());
    profile.extend(12_u32.to_be_bytes());
    profile.extend(b"cicp\0\0\0\0");
    profile.extend([primaries, transfer, 0, 1]);
    let size = u32::try_from(profile.len()).expect("small");
    profile[..4].copy_from_slice(&size.to_be_bytes());
    profile
}

/// A source whose file is there as long as this is.
struct Photo {
    source: Source,
    folder: Folder,
}

impl Photo {
    fn of(file: &[u8]) -> Self {
        let folder = Folder::with("photo", &Clip(file.to_vec()));
        Self {
            source: folder.open("photo"),
            folder,
        }
    }

    /// What is said of it, without the folder that the file is in.
    fn plain(&self, of: &impl ToString) -> String {
        let folder = self.folder.path("");
        of.to_string().replace(folder.to_str().expect("text"), "")
    }

    fn shot(&self) -> Shot<'_> {
        self.source.thumbnail()
    }
}

fn take(shot: Shot<'_>) -> Result<Thumbnail<Image>, ErrorKind> {
    shot.plan_as(Image::Png)
        .map_err(|Error { action, kind, .. }| {
            assert_eq!(action, Action::Picture);
            kind
        })
}

/// What is in a PNG file: its size, and its samples as they are.
fn samples(file: &[u8]) -> ((u32, u32), ColorType, Vec<u8>) {
    let mut reader = Decoder::new(Cursor::new(file)).read_info().expect("PNG");
    let mut samples = vec![0; reader.output_buffer_size().expect("small")];
    let info = reader.next_frame(&mut samples).expect("an image");
    assert_eq!(info.bit_depth, BitDepth::Eight);
    ((info.width, info.height), info.color_type, samples)
}

/// Its size, and its pixels in red, green and blue. It must not be transparent.
fn pixels(file: &[u8]) -> ((u32, u32), Vec<[u8; 3]>) {
    let (size, kind, samples) = samples(file);
    let pixels = match kind {
        ColorType::Rgb => samples.as_chunks().0.to_vec(),
        ColorType::Grayscale => samples.iter().map(|&gray| [gray; 3]).collect(),
        kind => panic!("{kind:?}"),
    };
    (size, pixels)
}

/// The new image, with nothing said about it.
#[track_caller]
fn made(file: &[u8]) -> ((u32, u32), Vec<[u8; 3]>) {
    let taken = take(Photo::of(file).shot()).expect("an image");
    assert_eq!((taken.caveats(), taken.shown()), (&[][..], Shown::Image));
    let made = pixels(taken.bytes());
    assert_eq!((taken.width(), taken.height()), made.0);
    made
}

/// A side of the image as it is shown.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

/// Where the first row and the first column are to be seen, for the values from 1 on. This is how TIFF puts it.
const SIDES: [(Side, Side); 8] = [
    (Side::Top, Side::Left),
    (Side::Top, Side::Right),
    (Side::Bottom, Side::Right),
    (Side::Bottom, Side::Left),
    (Side::Left, Side::Top),
    (Side::Right, Side::Top),
    (Side::Right, Side::Bottom),
    (Side::Left, Side::Bottom),
];

/// How [`corners`] look then, if they are shown `scale` times smaller.
fn turned((row, column): (Side, Side), scale: u32) -> ((u32, u32), Vec<[u8; 3]>) {
    let is_on_side = matches!(row, Side::Left | Side::Right);
    let (width, height) = if is_on_side {
        (SIZE.1 / scale, SIZE.0 / scale)
    } else {
        (SIZE.0 / scale, SIZE.1 / scale)
    };
    let shown = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
    let colors = shown.map(|(x, y)| {
        // Whether a pixel is in the half next to a side.
        let is_near = |side| match side {
            Side::Top => y < height / 2,
            Side::Bottom => y >= height / 2,
            Side::Left => x < width / 2,
            Side::Right => x >= width / 2,
        };
        CORNERS[usize::from(!is_near(column)) + 2 * usize::from(!is_near(row))]
    });
    ((width, height), colors.collect())
}

/// The JPEG file has the colors of the other one, or nearly so.
#[track_caller]
fn assert_near(
    found: &((u32, u32), Vec<[u8; 3]>),
    expected: &((u32, u32), Vec<[u8; 3]>),
    most: u8,
) {
    assert_eq!(found.0, expected.0);
    for (at, (found, expected)) in found.1.iter().zip(&expected.1).enumerate() {
        let is_near = found
            .iter()
            .zip(expected)
            .all(|(found, expected)| found.abs_diff(*expected) <= most);
        assert!(is_near, "{at}: {found:?} for {expected:?}");
    }
}

#[test]
fn images_are_turned_as_the_camera_noted() {
    for (value, sides) in (1..).zip(SIDES) {
        for is_little in [true, false] {
            let block = noted(is_little, value);
            let expected = turned(sides, 1);
            assert_eq!(made(&rgb(&[(*b"eXIf", &block)])), expected, "{value}");

            let file = jpeg(&[(0xE1, &exif(&block))]);
            let found = made(&file);
            assert_eq!(found.0, expected.0, "{value}");
            // The colors of a JPEG image are not exact, least of all where two meet.
            let (width, height) = found.0;
            for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let at = |part: u32, all: u32| (2 * part + 1) * all / 4;
                let place = (at(y, height) * width + at(x, width)) as usize;
                for (found, expected) in found.1[place].into_iter().zip(expected.1[place]) {
                    assert!(found.abs_diff(expected) <= 3, "{value}: {x} {y}");
                }
            }
        }
    }
}

/// Sizes are those of the new image, not of what is stored.
#[test]
fn sizes_are_of_what_is_shown() {
    let file = |value| rgb(&[(*b"eXIf", &noted(true, value))]);
    for (value, sides) in (1..).zip(SIDES) {
        let photo = Photo::of(&file(value));
        let still = &photo.source.images()[0];
        assert_eq!((still.width, still.height), SIZE);
        let (size, _) = turned(sides, 1);
        for scale in [2, 4] {
            let expected = turned(sides, scale);
            let shots = [
                photo.shot().width(size.0 / scale),
                photo.shot().height(size.1 / scale),
                photo.shot().width(size.0 / scale).height(500),
                photo.shot().width(500).height(size.1 / scale),
            ];
            for shot in shots {
                let taken = take(shot).expect("an image");
                assert_eq!(pixels(taken.bytes()), expected, "{value}");
            }
        }
        // It never gets larger.
        let taken = take(photo.shot().width(1000)).expect("an image");
        assert_eq!((taken.width(), taken.height()), size);
    }
}

#[test]
fn what_an_image_is() {
    let photo = Photo::of(&jpeg(&[(0xE1, &exif(&noted(false, 6)))]));
    let source = &photo.source;
    assert_eq!(source.format(), Format::Jpeg);
    assert_eq!((source.tracks(), source.notes()), (&[][..], &[][..]));
    assert_eq!(
        (source.length(), source.coverage()),
        (None, &Coverage::Whole)
    );
    let [still] = source.images() else {
        panic!("one image");
    };
    assert_eq!((still.codec, still.bits), (Codec::Jpeg, 8));
    assert_eq!((still.width, still.height), SIZE);
    assert_eq!((still.is_mirrored, still.turn), (false, Turn::Quarter));
    assert!(!still.has_alpha);
    let Stored::Jpeg(info) = source.stored() else {
        panic!("{:?}", source.stored());
    };
    assert_eq!(info.exif.as_ref(), Some(&noted(false, 6)));

    let kind = (ColorType::GrayscaleAlpha, BitDepth::Sixteen);
    let photo = Photo::of(&png((1, 2), kind, &[255; 8], |_| (), &[]));
    let source = &photo.source;
    assert_eq!(source.format(), Format::Png);
    assert!(matches!(source.stored(), Stored::Png(_)));
    let still = &source.images()[0];
    assert_eq!((still.codec, still.bits), (Codec::Png, 16));
    assert_eq!((still.width, still.height, still.has_alpha), (1, 2, true));
    assert_eq!((still.is_mirrored, still.turn), (false, Turn::None));

    let video = Clip::load("talk.mp4").open().expect("it opens");
    assert_eq!(video.images(), []);
}

#[test]
fn how_images_are_described() {
    let said = |file: &[u8]| {
        let photo = Photo::of(file);
        let text = photo.plain(&photo.source);
        let (first, rest) = text.split_once('\n').expect("lines");
        (first.to_owned(), rest.to_owned())
    };
    let file = jpeg(&[]);
    let (first, rest) = said(&file);
    assert_eq!(first, format!("photo  JPEG  {} bytes", file.len()));
    assert_eq!(rest, "  image  JPEG  64x32, 8 bits\n");
    let kind = (ColorType::Indexed, BitDepth::One);
    let palette = |info: &mut Info<'_>| info.palette = Some(vec![9; 6].into());
    let file = png((8, 1), kind, &[0], palette, &[(*b"tRNS", &[0])]);
    let (first, rest) = said(&file);
    assert_eq!(first, format!("photo  PNG  {} bytes", file.len()));
    assert_eq!(rest, "  image  PNG  8x1, 8 bits, with transparency\n");
    let gray = png(
        (8, 1),
        (ColorType::Grayscale, BitDepth::One),
        &[0],
        |_| (),
        &[],
    );
    let (_, rest) = said(&gray);
    assert!(rest.starts_with("  image  PNG  8x1, 8 bits"), "{rest}");
    let shown = [
        "",
        ", shown mirrored",
        ", shown turned by 180°",
        ", shown mirrored, then turned by 180°",
        ", shown mirrored, then turned by 90° counterclockwise",
        ", shown turned by 90° clockwise",
        ", shown mirrored, then turned by 90° clockwise",
        ", shown turned by 90° counterclockwise",
    ];
    for (value, shown) in (1..).zip(shown) {
        let (_, rest) = said(&rgb(&[(*b"eXIf", &noted(true, value))]));
        assert_eq!(rest, format!("  image  PNG  64x32, 8 bits{shown}\n"));
    }
}

#[test]
fn a_new_image_as_a_file() {
    let photo = Photo::of(&rgb(&[]));
    let path = photo.folder.path("small.jpg");
    let plan = photo.shot().width(16).plan(&path).expect("planned");
    let bytes = plan.bytes().len();
    let said = format!("small.jpg  JPEG  16x8  {bytes} bytes\nshows photo\n");
    assert_eq!(photo.plain(&plan), said);
    plan.run().expect("written");
    let small = photo.folder.open("small.jpg");
    let still = &small.images()[0];
    assert_eq!(
        (still.codec, still.width, still.height),
        (Codec::Jpeg, 16, 8)
    );
    // An image is not replaced, not even by itself.
    let error = small.thumbnail().plan(&path).expect_err("it is there");
    assert_eq!(error.action, Action::Write);
}

/// Where the note is anything but right, the image is shown as it is stored.
#[test]
fn notes_that_say_nothing() {
    /// After 10 bytes, the count of fields and one of them, 8 bytes into the next.
    const VALUE: usize = 10 + 2 + 12 + 8;

    let turn = |block: &[u8]| {
        let photo = Photo::of(&rgb(&[(*b"eXIf", block)]));
        let still = &photo.source.images()[0];
        (still.is_mirrored, still.turn)
    };
    let (upright, quarter) = ((false, Turn::None), (false, Turn::Quarter));
    for is_little in [true, false] {
        let block = noted(is_little, 6);
        assert_eq!(turn(&block), quarter);
        for end in 1..block.len() {
            // Both bytes of the value have to be there.
            let expected = if end < VALUE + 2 { upright } else { quarter };
            assert_eq!(turn(&block[..end]), expected, "{end}");
        }
        for value in [0, 9, 255, 256 + 6] {
            assert_eq!(turn(&noted(is_little, value)), upright, "{value}");
        }
    }
    let field = |field| turn(&block(false, &[field]));
    // Any whole number will do, but nothing else and no list of them.
    assert_eq!(field((274, 1, 1, [6, 0, 0, 0])), quarter);
    assert_eq!(field((274, 3, 1, [0, 6, 0, 0])), quarter);
    assert_eq!(field((274, 4, 1, [0, 0, 0, 6])), quarter);
    for kind in [0, 2, 5, 6, 7, 8, 9, 13] {
        assert_eq!(field((274, kind, 1, [0, 6, 0, 6])), upright, "{kind}");
    }
    for count in [0, 2] {
        assert_eq!(field((274, 3, count, [0, 6, 0, 6])), upright, "{count}");
    }
    assert_eq!(field((275, 3, 1, [0, 6, 0, 0])), upright);
    let changed = |at: usize, bytes: &[u8]| {
        let mut block = noted(false, 6);
        block[at..][..bytes.len()].copy_from_slice(bytes);
        turn(&block)
    };
    // Another byte order than it has, another kind of file, and a directory that is not in it.
    assert_eq!(changed(0, b"II"), upright);
    assert_eq!(changed(0, b"MN"), upright);
    assert_eq!(changed(2, &[0, 43]), upright);
    assert_eq!(changed(4, &[0xFF; 4]), upright);
    // The directory says that it has more fields than there are.
    assert_eq!(changed(10, &[0xFF; 2]), quarter);
}

proptest! {
    /// No note keeps an image from being opened.
    #[test]
    fn any_note(mut block in prop::collection::vec(any::<u8>(), 1..80), is_little: bool, at in 8_u8..70) {
        if block.len() > 8 {
            let start = if is_little { [b'I', b'I', 42, 0, at, 0, 0, 0] } else { [b'M', b'M', 0, 42, 0, 0, 0, at] };
            block[..8].copy_from_slice(&start);
        }
        let file = rgb(&[(*b"eXIf", &block)]);
        prop_assert!(Clip(file).open().is_ok());
    }
}

/// What is gray in an image without a word on its colors stays as it is.
#[test]
fn colors_that_nothing_is_said_of() {
    let grays: Vec<_> = (0..=255).collect();
    let expected: Vec<_> = grays.iter().map(|&gray| [gray; 3]).collect();
    let kind = (ColorType::Grayscale, BitDepth::Eight);
    assert_eq!(made(&png((16, 16), kind, &grays, |_| (), &[])).1, expected);
    // The upper half of 16 bits is not the nearest number of 8, but these are the same shade in both.
    let samples: Vec<_> = grays.iter().flat_map(|&gray| [gray; 2]).collect();
    let kind = (ColorType::Grayscale, BitDepth::Sixteen);
    assert_eq!(
        made(&png((16, 16), kind, &samples, |_| (), &[])).1,
        expected
    );
    let samples: Vec<_> = samples.iter().flat_map(|&sample| [sample; 3]).collect();
    let samples: Vec<_> = samples
        .as_chunks::<6>()
        .0
        .iter()
        .flat_map(|six| [six[0]; 6])
        .collect();
    let kind = (ColorType::Rgb, BitDepth::Sixteen);
    let colored = png((16, 16), kind, &samples, |_| (), &[]);
    assert_eq!(made(&colored).1, expected);
    assert_eq!(made(&rgb(&[])), turned(SIDES[0], 1));
}

/// Colors as sRGB, if these are the numbers for what they are.
fn converted(primaries: u8, transfer: u8) -> Vec<[u8; 3]> {
    let decoder = media_png::Decoder::new(1 << 20);
    let picture = decoder.decode(&rgb(&[])).expect("an image").picture;
    let mut color = Color::SRGB;
    (color.primaries, color.transfer) = (primaries, transfer);
    let rendering = Rendering::new(SIZE.0, SIZE.1);
    let picture = picture.rendered(color, &rendering).expect("rendered");
    let Picture::Eight(frame) = picture else {
        panic!("8 bits");
    };
    let at = |x, y| [0, 1, 2].map(|plane| frame.plane(plane).row(y)[x]);
    let (width, height) = (SIZE.0 as usize, SIZE.1 as usize);
    (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| at(x, y))
        .collect()
}

#[test]
fn colors_that_a_profile_says() {
    // Display P3, whose green is another. It is not that of sRGB in any other curve either.
    let p3 = converted(12, 13);
    assert_ne!(p3, corners());
    let with = |profile: &[u8], chunks: &[([u8; 4], &[u8])]| {
        let profile = profile.to_vec();
        let samples = corners().concat();
        let set = |info: &mut Info<'_>| info.icc_profile = Some(profile.into());
        png(
            SIZE,
            (ColorType::Rgb, BitDepth::Eight),
            &samples,
            set,
            chunks,
        )
    };
    assert_eq!(made(&with(&profile(12, 13), &[])).1, p3);
    assert_eq!(made(&with(&profile(1, 13), &[])).1, corners());
    // The four numbers of PNG count more than a profile, whether that is known or not.
    for unread in [profile(1, 13), b"no profile".to_vec()] {
        let file = with(&unread, &[(*b"cICP", &[12, 13, 0, 1])]);
        assert_eq!(made(&file).1, p3);
    }
    assert_eq!(made(&rgb(&[(*b"cICP", &[12, 13, 0, 1])])).1, p3);

    // What is known of it is used, and the rest is as in sRGB.
    let caveats = [Caveat::UnknownColors];
    let unknown = [
        (profile(12, 2), p3.clone()),
        (profile(2, 8), converted(1, 8)),
        (profile(2, 2), corners()),
        (b"no profile".to_vec(), corners()),
    ];
    for (profile, expected) in unknown {
        let taken = take(Photo::of(&with(&profile, &[])).shot()).expect("an image");
        assert_eq!(pixels(taken.bytes()).1, expected);
        assert_eq!(taken.caveats(), caveats);
        let text = taken.to_string();
        let last = text.lines().last().expect("lines");
        assert_eq!(
            last,
            "colors assumed: what the image says of them is not known here in full, and the rest is taken for sRGB"
        );
    }

    // In a gray image it doesn't matter which red, green and blue there are.
    let grays: Vec<_> = (0..=255).collect();
    let gray = |profile: Vec<u8>| {
        let set = |info: &mut Info<'_>| info.icc_profile = Some(profile.into());
        let file = png(
            (16, 16),
            (ColorType::Grayscale, BitDepth::Eight),
            &grays,
            set,
            &[],
        );
        take(Photo::of(&file).shot()).expect("an image")
    };
    let taken = gray(profile(2, 13));
    assert_eq!(taken.caveats(), []);
    assert_eq!(
        pixels(taken.bytes()).1.concat(),
        grays.iter().flat_map(|gray| [*gray; 3]).collect::<Vec<_>>()
    );
    assert_eq!(gray(profile(1, 2)).caveats(), caveats);
}

#[test]
fn colors_that_numbers_say() {
    let of = |numbers: [u8; 2], profile: Option<Vec<u8>>| {
        let [primaries, transfer] = numbers;
        let set = |info: &mut Info<'_>| info.icc_profile = profile.map(Into::into);
        let samples = corners().concat();
        let kind = (ColorType::Rgb, BitDepth::Eight);
        let chunk: ([u8; 4], &[u8]) = (*b"cICP", &[primaries, transfer, 0, 1]);
        let taken = take(Photo::of(&png(SIZE, kind, &samples, set, &[chunk])).shot())?;
        Ok::<_, ErrorKind>((taken.caveats().to_vec(), pixels(taken.bytes()).1))
    };
    let unknown = vec![Caveat::UnknownColors];
    // Reserved numbers, and curves that can't be rendered. The one that is known is used.
    for number in [0, 3, 200] {
        let expected = (unknown.clone(), corners());
        assert_eq!(of([number, 13], None).expect("an image"), expected);
    }
    for number in [0, 3, 9, 10, 17] {
        let expected = (unknown.clone(), converted(12, 13));
        assert_eq!(of([12, number], None).expect("an image"), expected);
        // The same in a profile.
        let taken = of([2, 2], Some(profile(12, number))).expect("an image");
        assert_eq!(taken, expected);
    }
    // Nothing is said by these.
    assert_eq!(of([2, 2], None).expect("an image"), (vec![], corners()));

    // A profile takes the place of numbers that are not known, and otherwise only adds to them.
    let p3 = || Some(profile(12, 13));
    for (numbers, expected) in [
        ([200, 13], (12, 13)),
        ([1, 3], (12, 13)),
        ([2, 8], (12, 8)),
        ([1, 2], (1, 13)),
    ] {
        let taken = of(numbers, p3()).expect("an image");
        assert_eq!(taken, (vec![], converted(expected.0, expected.1)));
    }
}

#[test]
fn hdr_png_retains_transfer_primaries_and_alpha() {
    for transfer in [16, 18] {
        let visible = [64, 128, 192, 128];
        let transparent = [255, 0, 0, 0];
        let file = png(
            (2, 2),
            (ColorType::Rgba, BitDepth::Eight),
            &[visible, transparent, visible, transparent].concat(),
            |_| {},
            &[(*b"cICP", &[9, transfer, 0, 1])],
        );
        let photo = Photo::of(&file);
        let shot = photo.shot().width(1);
        let taken = take(shot).expect("an HDR PNG");
        let decoded = media_png::Decoder::new(1024)
            .decode(taken.bytes())
            .expect("valid PNG");
        let Picture::Sixteen(frame) = decoded.picture else {
            panic!("HDR must have 16 bits");
        };
        assert_eq!((frame.format().width, frame.format().height), (1, 1));
        assert_eq!(
            frame.format().color,
            Color {
                primaries: 9,
                transfer,
                matrix: 0,
                range: media_picture::Range::Full
            },
        );
        for (plane, sample) in visible[..3].iter().enumerate() {
            assert!(
                frame.plane(plane).row(0)[0].abs_diff(u16::from(*sample) * 257) <= 2,
                "transfer {transfer}, plane {plane}: transparent RGB must not affect the output",
            );
        }
        let Some(Picture::Sixteen(alpha)) = decoded.alpha else {
            panic!("HDR PNG must retain 16-bit alpha");
        };
        // Half the source area has alpha 128 on an 8-bit scale.
        assert_eq!(alpha.plane(0).row(0), [128 * 257 / 2]);
        let refused = shot.plan_as(Image::Jpeg).expect_err("HDR requires PNG");
        assert!(matches!(
            refused.kind,
            ErrorKind::NoPicture {
                track: None,
                reason: Refusal::Render(media_picture::Error::Hdr)
            },
        ));
    }
}

#[test]
fn colors_that_a_profile_says_in_jpeg() {
    let with = |profile: &[u8]| {
        let data = [b"ICC_PROFILE\0\x01\x01", profile].concat();
        jpeg(&[(0xE2, &data)])
    };
    let taken = take(Photo::of(&jpeg(&[])).shot()).expect("an image");
    assert_eq!(taken.caveats(), []);
    let plain = pixels(taken.bytes());
    assert_eq!(made(&with(&profile(1, 13))), plain);
    let expected = (SIZE, converted(12, 13));
    let p3 = made(&with(&profile(12, 13)));
    let place = |x: u32, y: u32| (y * SIZE.0 + x) as usize;
    for place in [place(16, 8), place(48, 8), place(16, 24), place(48, 24)] {
        assert_near(
            &((1, 1), vec![p3.1[place]]),
            &((1, 1), vec![expected.1[place]]),
            4,
        );
    }
    assert_ne!(p3, plain);
    let taken = take(Photo::of(&with(b"no profile")).shot()).expect("an image");
    assert_eq!(
        (taken.caveats(), pixels(taken.bytes())),
        (&[Caveat::UnknownColors][..], plain)
    );
}

/// An image with 8 bits that is transparent in places, and how it is turned.
fn see_through(width: u32, pixels: &[[u8; 4]], value: u16) -> Vec<u8> {
    let height = u32::try_from(pixels.len()).expect("small") / width;
    let kind = (ColorType::Rgba, BitDepth::Eight);
    let exif = noted(true, value);
    let chunks = [(*b"eXIf", &exif[..])];
    png(
        (width, height),
        kind,
        pixels.as_flattened(),
        |_| (),
        &chunks,
    )
}

/// A PNG file with this profile and pixels, of which the last number says how opaque they are.
fn see_through_with(profile: &[u8], size: (u32, u32), pixels: &[[u8; 4]]) -> Vec<u8> {
    let profile = profile.to_vec();
    let set = |info: &mut Info<'_>| info.icc_profile = Some(profile.into());
    let kind = (ColorType::Rgba, BitDepth::Eight);
    png(size, kind, pixels.as_flattened(), set, &[])
}

#[test]
fn transparent_images_stay_so() {
    let (half, none, whole) = ([200, 100, 50, 128], [10, 20, 30, 0], [3, 2, 1, 255]);
    let kept = |file: &[u8], width| {
        let taken = take(Photo::of(file).shot().width(width)).expect("an image");
        assert_eq!(taken.caveats(), []);
        let (_, kind, samples) = samples(taken.bytes());
        (kind, samples)
    };
    // What can't be seen is gone.
    let expected = [half, [0; 4], whole].concat();
    let file = see_through(3, &[half, none, whole], 1);
    assert_eq!(kept(&file, 3), (ColorType::Rgba, expected));
    // One such pixel is enough, wherever it is.
    let expected = [whole, whole, whole, half].concat();
    let file = see_through(2, &[whole, whole, whole, half], 1);
    assert_eq!(kept(&file, 2), (ColorType::Rgba, expected));
    // It is turned with the picture.
    let expected = [whole, [0; 4], half].concat();
    let file = see_through(3, &[half, none, whole], 2);
    assert_eq!(kept(&file, 3), (ColorType::Rgba, expected));
    // The green has no part in the smaller one, as it can't be seen.
    let (red, green) = ([200, 10, 30, 255], [0, 255, 0, 0]);
    let file = see_through(3, &[red, red, green], 1);
    assert_eq!(kept(&file, 1), (ColorType::Rgba, vec![200, 10, 30, 170]));

    let kind = (ColorType::Grayscale, BitDepth::Eight);
    let key = png((2, 1), kind, &[7, 8], |_| (), &[(*b"tRNS", &[0, 8])]);
    let expected = (ColorType::GrayscaleAlpha, vec![7, 255, 0, 0]);
    assert_eq!(kept(&key, 2), expected);
    let kind = (ColorType::GrayscaleAlpha, BitDepth::Sixteen);
    let deep = [9, 9, 128, 128, 8, 8, 255, 255];
    let deep = png((2, 1), kind, &deep, |_| (), &[]);
    let expected = (ColorType::GrayscaleAlpha, vec![9, 128, 8, 255]);
    assert_eq!(kept(&deep, 2), expected);

    // Its colors are converted like those of any other image.
    let half = |colors: Vec<[u8; 3]>| -> Vec<_> {
        let pixels = colors
            .iter()
            .map(|&[red, green, blue]| [red, green, blue, 128]);
        pixels.collect()
    };
    let p3 = see_through_with(&profile(12, 13), SIZE, &half(corners()));
    let expected = half(converted(12, 13)).concat();
    assert_eq!(kept(&p3, SIZE.0), (ColorType::Rgba, expected));
}

#[test]
fn transparent_images_get_white_behind_them_as_jpeg() {
    let made = |file: &[u8]| {
        let photo = Photo::of(file);
        let shot = photo.shot().quality(100).plan_as(Image::Jpeg);
        let taken = shot.expect("an image");
        let decoded = media_jpeg::Decoder::new(1 << 20).decode(taken.bytes());
        let Picture::Eight(frame) = decoded.expect("ours").picture else {
            panic!("it has 8 bits");
        };
        let first = [0, 1, 2].map(|place| frame.plane(place).row(0)[0]);
        (first, taken.caveats().to_vec())
    };
    let flat = |pixel| see_through(8, &[pixel; 64], 1);
    let white = vec![Caveat::OnWhite];
    assert_eq!(made(&flat([0, 0, 0, 0])), ([255, 128, 128], white.clone()));
    // Half of the light of white is this. Half of its number would be 127.
    let (half, caveats) = made(&flat([0, 0, 0, 128]));
    assert!(half[0].abs_diff(187) <= 2, "{half:?}");
    assert_eq!((&half[1..], &caveats), (&[128, 128][..], &white));
    assert_eq!(made(&flat([255; 4])), ([255, 128, 128], vec![]));

    // A color of Display P3 is converted first. In sRGB this would be [148, 101, 170].
    let p3 = see_through_with(&profile(12, 13), (8, 8), &[[200, 100, 50, 230]; 64]);
    let (color, caveats) = made(&p3);
    let is_near = |(&found, expected): (&u8, u8)| found.abs_diff(expected) <= 2;
    assert!(color.iter().zip([148, 97, 179]).all(is_near), "{color:?}");
    assert_eq!(caveats, white);
    let said = "on white: the image is transparent in places, which a JPEG file can't be";
    assert_eq!(Caveat::OnWhite.to_string(), said);
}

/// A place for it in the file is no reason to have it in the new one.
#[test]
fn opaque_images_stay_so() {
    let opaque = see_through(2, &[[1, 2, 3, 255], [4, 5, 6, 255]], 1);
    assert_eq!(made(&opaque), ((2, 1), vec![[1, 2, 3], [4, 5, 6]]));
    let kind = (ColorType::GrayscaleAlpha, BitDepth::Sixteen);
    let opaque = [9, 9, 255, 255, 8, 8, 255, 255];
    let opaque = png((2, 1), kind, &opaque, |_| (), &[]);
    assert_eq!(made(&opaque), ((2, 1), vec![[9; 3], [8; 3]]));
    let kind = (ColorType::Grayscale, BitDepth::Eight);
    let key = png((2, 1), kind, &[7, 8], |_| (), &[(*b"tRNS", &[0, 9])]);
    assert_eq!(made(&key), ((2, 1), vec![[7; 3], [8; 3]]));
}

#[test]
fn damaged_images() {
    // Without the last 16 bytes of a PNG file only checksums are missing.
    for (file, missing) in [(jpeg(&[]), 20), (rgb(&[]), 24)] {
        // Whether the image is whole is only found when it is needed.
        let photo = Photo::of(&file[..file.len() - missing]);
        assert_eq!(photo.source.notes(), []);
        let taken = take(photo.shot()).expect("a part of it");
        assert_eq!(
            taken.caveats(),
            [Caveat::DamagedPicture { track: None }],
            "{:?}",
            photo.source.format()
        );
        let text = taken.to_string();
        let said = "damaged picture: parts of it may be gray or wrong, as the source is damaged";
        assert_eq!(text.lines().last(), Some(said));
    }

    // All that there is to say of an image is said.
    let pixels: Vec<_> = (0_u8..64)
        .map(|at| [at * 3, at.wrapping_mul(37), at.wrapping_mul(101), 128])
        .collect();
    let file = see_through_with(b"no profile", (8, 8), &pixels);
    let photo = Photo::of(&file[..file.len() - 40]);
    let taken = photo.shot().plan_as(Image::Jpeg).expect("a part of it");
    let caveats = [
        Caveat::DamagedPicture { track: None },
        Caveat::UnknownColors,
        Caveat::OnWhite,
    ];
    assert_eq!(taken.caveats(), caveats);

    // Nothing of the image is left.
    let kind = |file: &[u8]| take(Photo::of(file).shot()).expect_err("nothing");
    let file = jpeg(&[]);
    let scan = file.windows(2).position(|pair| pair == [0xFF, 0xDA]);
    let end = scan.expect("a scan") + 2 + usize::from(file[scan.expect("a scan") + 3]);
    let reason = kind(&file[..end]);
    assert!(
        matches!(
            reason,
            ErrorKind::NoPicture {
                track: None,
                reason: Refusal::JpegImage(_)
            }
        ),
        "{reason:?}"
    );
    let file = rgb(&[]);
    let data = file.windows(4).position(|name| name == b"IDAT");
    let reason = kind(&file[..data.expect("data") + 4]);
    assert!(
        matches!(
            reason,
            ErrorKind::NoPicture {
                track: None,
                reason: Refusal::PngImage(_)
            }
        ),
        "{reason:?}"
    );

    // Not even its size is there.
    for file in [&jpeg(&[])[..20], &rgb(&[])[..20]] {
        let error = Clip(file.to_vec()).open().expect_err("too short");
        assert_eq!(error.action, Action::Open);
        assert!(matches!(error.kind, ErrorKind::Unreadable(_)), "{error:?}");
    }
}

#[test]
fn animations() {
    let file = rgb(&[(*b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0])]);
    let photo = Photo::of(&file);
    assert_eq!(photo.source.notes(), [Note::Animation]);
    let text = photo.source.to_string();
    let said = "not read: the animation, only the image that programs without animations show";
    assert_eq!(text.lines().last(), Some(said));
    assert_eq!(made(&file), turned(SIDES[0], 1));
}

#[test]
fn what_an_image_has_not() {
    let photo = Photo::of(&jpeg(&[]));
    let said = |shot| take(shot).expect_err("refused").to_string();
    let no_times = "it is an image, so there is no time to choose";
    assert_eq!(said(photo.shot().at(Duration::ZERO)), no_times);
    assert_eq!(said(photo.shot().keyframe()), no_times);
    assert!(matches!(
        take(photo.shot().track(0)),
        Err(ErrorKind::NoTrack(0))
    ));

    let kind = |name: &str| {
        let path = photo.folder.path(name);
        photo.source.plan(path).expect_err("no tracks").kind
    };
    for name in [
        "new.mp4", "new.mkv", "new.webm", "new.mov", "new.wav", "new.flac",
    ] {
        let kind = kind(name);
        assert!(
            matches!(kind, ErrorKind::OtherFormat(Format::Jpeg)),
            "{name}: {kind:?}"
        );
        assert_eq!(
            kind.to_string(),
            "from an image, only .png and .jpg can be made, as a thumbnail"
        );
    }
    let sound = photo.source.convert(photo.folder.path("new.wav"));
    assert!(matches!(
        sound.expect_err("no sound").kind,
        ErrorKind::NoSound
    ));
    assert!(Container::of_source(&photo.source).is_err());
    assert_eq!(photo.folder.names(), ["photo"]);
}

#[test]
fn an_image_from_a_pipe() {
    for file in [jpeg(&[]), rgb(&[])] {
        let source = media::spool(&file[..]).expect("it opens");
        let taken = take(source.thumbnail()).expect("an image");
        let photo = Photo::of(&file);
        let same = take(photo.shot()).expect("an image");
        assert_eq!(taken.bytes(), same.bytes());
    }
}

#[test]
fn an_image_that_was_changed() {
    let photo = Photo::of(&rgb(&[]));
    let path = photo.folder.path("photo");
    let mut file = OpenOptions::new()
        .append(true)
        .open(path)
        .expect("it is there");
    file.write_all(b"more").expect("written");
    let kind = take(photo.shot()).expect_err("it is another");
    assert!(matches!(kind, ErrorKind::Changed), "{kind:?}");
}

#[test]
fn an_image_that_is_too_large() {
    let folder = Folder::with("photo", &Clip(jpeg(&[])));
    let path = folder.path("photo");
    let grow = |bytes| {
        let file = File::options()
            .write(true)
            .open(&path)
            .expect("it is there");
        file.set_len(bytes).expect("longer");
        media::open(&path)
    };
    let kind = grow((256 << 20) + 1).expect_err("too large").kind;
    assert!(matches!(kind, ErrorKind::LargeImage { bytes: 0x1000_0001 }));
    assert_eq!(kind.to_string(), "an image of 268.4 MB is too large");
    assert!(grow(256 << 20).is_ok());
    fs::remove_file(path).expect("removed");
}

/// A few bytes can claim any size.
#[test]
fn pictures_that_take_too_much_memory() {
    let refused = |file: Vec<u8>, most: u64| {
        let kind = take(Photo::of(&file).shot()).expect_err("too large");
        let ErrorKind::NoPicture { reason, .. } = kind else {
            panic!("{kind:?}");
        };
        let said = reason.to_string();
        assert!(said.contains(&format!("more than {most} bytes")), "{said}");
    };
    // 1 GiB and one row.
    let mut info = Info::with_size(1 << 15, (1 << 15) + 1);
    info.bit_depth = BitDepth::Eight;
    let mut file = Vec::new();
    let encoder = Encoder::with_info(&mut file, info).expect("a kind of PNG");
    let mut writer = encoder.write_header().expect("written");
    writer.write_chunk(png::chunk::IDAT, &[]).expect("written");
    drop(writer);
    refused(file, 1 << 30);

    // Half as many samples again are for color.
    let mut file = jpeg(&[]);
    let start = file.windows(2).position(|two| two == [0xFF, 0xC0]);
    let size = start.expect("a frame") + 5;
    file[size..][..4].copy_from_slice(&[15_500_u16.to_be_bytes(); 2].concat());
    refused(file, (1 << 30) / 3);
}

/// Such files have an image outside of `moov`. Those with an animation have tracks, too.
#[test]
fn images_in_the_container_of_mp4() {
    let open = |brand: &[u8; 4], rest: &[u8]| {
        let brands = [brand, &[0; 4], &b"mif1"[..]].concat();
        let start = atom(*b"ftyp", &brands);
        Clip([&start[..], rest].concat()).open()
    };
    let image = [atom(*b"meta", &[0; 4]), atom(*b"mdat", &[7; 50])].concat();
    for brand in [
        b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1", b"avis",
    ] {
        let kind = open(brand, &image).expect_err("no video").kind;
        assert!(matches!(kind, ErrorKind::Heif), "{brand:?}: {kind:?}");
        let said = "this HEIF image format is unsupported";
        assert_eq!(kind.to_string(), said);
    }
    for brand in [b"heic", b"heix"] {
        let kind = open(brand, &image).expect_err("no primary item").kind;
        assert!(matches!(kind, ErrorKind::Heic(_)), "{brand:?}: {kind:?}");
    }
    let kind = open(b"isom", &image).expect_err("no video").kind;
    assert!(matches!(kind, ErrorKind::NoTrackList(_)), "{kind:?}");

    // One that has a list of tracks is an animation, and what is wrong with it counts.
    let kind = open(b"avis", &atom(*b"moov", &[]))
        .expect_err("no tracks")
        .kind;
    assert!(matches!(kind, ErrorKind::Unreadable(_)), "{kind:?}");
    let animated = Clip::load("talk.mp4").patch(b"ftypisom", b"ftypavis");
    assert_eq!(animated.open().expect("it opens").tracks().len(), 2);
}

#[test]
fn avif_primary_is_a_trackless_resizable_image() {
    let clip = Clip::load("avif-primary-red.avif");
    let photo = Photo::of(&clip.0);
    let source = &photo.source;
    assert_eq!(source.format(), Format::Avif);
    assert_eq!(source.tracks(), []);
    assert_eq!(source.length(), None);
    let [still] = source.images() else {
        panic!("expected one primary image");
    };
    assert_eq!(
        (still.codec, still.width, still.height, still.bits),
        (Codec::Av1, 32, 24, 8)
    );
    let plan = take(source.thumbnail().width(16)).expect("resized primary image");
    let (size, samples) = pixels(plan.bytes());
    assert_eq!(size, (16, 12));
    assert_eq!(plan.shown(), Shown::Image);
    assert!(
        samples
            .into_iter()
            .all(|[r, g, b]| r > 200 && g < 50 && b < 50)
    );
}

#[test]
fn avif_primary_uses_its_container_color_description() {
    let clip = Clip::load("avif-primary-pq.avif");
    let photo = Photo::of(&clip.0);
    assert_eq!(photo.source.images()[0].bits, 10);
    let plan = take(photo.shot().width(20)).expect("PQ thumbnail");
    assert_eq!(&plan.bytes()[16..25], b"\0\0\0\x14\0\0\0\x0f\x10");
    assert_eq!(&plan.bytes()[33..45], b"\0\0\0\x04cICP\x09\x10\0\x01");

    let decoded = media_png::Decoder::new(4096)
        .decode(plan.bytes())
        .expect("valid PNG");
    let Picture::Sixteen(frame) = decoded.picture else {
        panic!("PQ must have 16 bits");
    };
    // libdav1d decodes the constant limited-range BT.2020 YCbCr as (595, 589, 447).
    // zscale converts those samples to full-range RGB16, matching the BT.2020 matrix.
    assert_eq!(
        [0, 1, 2].map(|plane| frame.plane(plane).row(0)[0]),
        [32714, 41515, 50321]
    );

    // With the same coded pixels, an associated nclx transfer takes precedence over the sequence.
    let clip = clip.patch(b"nclx\0\x09\0\x10\0\x09\0", b"nclx\0\x09\0\x12\0\x09\0");
    let photo = Photo::of(&clip.0);
    let plan = take(photo.shot().width(20)).expect("HLG thumbnail");
    assert_eq!(&plan.bytes()[33..45], b"\0\0\0\x04cICP\x09\x12\0\x01");
}

#[test]
fn avif_refuses_bad_or_unsupported_primary_layouts() {
    let clip = || Clip::load("avif-primary-red.avif");
    clip()
        .patch(b"colrnclx", b"otherclx")
        .open()
        .expect("unknown optional property");
    clip()
        .patch(b"\x04\x01\x02\x83\x04", b"\x04\x01\x02\x83\x84")
        .open()
        .expect("recognized essential color property");
    for (before, after, message) in [
        (
            &b"av01Color"[..],
            &b"gridColor"[..],
            "primary item must be a visible, unprotected AV1 image",
        ),
        (
            &b"\0\0\0\x20\0\0\0\x18"[..],
            &b"\0\0\0\x21\0\0\0\x18"[..],
            "spatial extents do not match the coded frame",
        ),
        (
            b"\0\0\x01\x21\0\0\0\x20",
            b"\0\0\x01\x20\0\0\0\x20",
            "item extent is outside its data box",
        ),
        (
            b"colrnclx",
            b"colrprof",
            "unsupported image color description",
        ),
    ] {
        let error = clip()
            .patch(before, after)
            .open()
            .expect_err("unsupported AVIF");
        assert!(
            matches!(error.kind, ErrorKind::Avif(reason) if reason == message),
            "{error}"
        );
    }
    let essential = clip()
        .patch(b"colrnclx", b"otherclx")
        .patch(b"\x04\x01\x02\x83\x04", b"\x04\x01\x02\x83\x84");
    assert!(matches!(
        essential
            .open()
            .expect_err("unknown essential property")
            .kind,
        ErrorKind::Avif("unknown essential image property")
    ));
}

#[test]
fn avif_primary_can_use_idat_and_rotation() {
    let mut clip = Clip::load("avif-primary-red.avif");
    let mdat = clip
        .0
        .windows(4)
        .position(|code| code == b"mdat")
        .expect("media data");
    let image = clip.0.split_off(mdat + 4);
    clip.0.truncate(mdat - 4);

    // Make AVIF a compatible brand, put an unrelated item first, and store the coded primary in idat.
    let clip = clip
        .patch(b"ftypavif", b"ftypmif1")
        .rewrite(&[b"meta"], |body| {
            let children = Clip(body.split_off(4))
                .rewrite(&[b"iinf"], |info| {
                    info[5] = 2;
                    let unrelated = atom(*b"infe", b"\x02\0\0\0\0\x02\0\0ExifExif\0");
                    info.splice(6..6, unrelated);
                })
                .rewrite(&[b"iloc"], |location| {
                    let length = u32::try_from(image.len())
                        .expect("small extent")
                        .to_be_bytes();
                    *location = [
                        b"\x01\0\0\0\x44\0\0\x01\0\x01\0\x01\0\0\0\x01\0\0\0\0",
                        &length[..],
                    ]
                    .concat();
                })
                .rewrite(&[b"iprp", b"ipco"], |properties| {
                    properties.extend(atom(*b"irot", &[1]));
                })
                .rewrite(&[b"iprp", b"ipma"], |associations| {
                    associations[10] = 5;
                    associations.push(0x85);
                });
            body.extend(children.0);
            body.extend(atom(*b"idat", &image));
        });
    let photo = Photo::of(&clip.0);
    let source = &photo.source;
    assert_eq!(source.images()[0].turn, Turn::ThreeQuarters);
    let plan = take(source.thumbnail().height(16)).expect("rotated thumbnail");
    assert_eq!((plan.width(), plan.height()), (12, 16));
}

#[test]
fn heic_primary_is_a_trackless_rotated_image() {
    let clip = Clip::load("heic-primary-ramp.heic");
    let photo = Photo::of(&clip.0);
    let source = &photo.source;
    assert_eq!(source.format(), Format::Heic);
    assert_eq!(source.tracks(), []);
    assert_eq!(source.length(), None);
    let [still] = source.images() else {
        panic!("expected one primary image");
    };
    assert_eq!(
        (
            still.codec,
            still.width,
            still.height,
            still.bits,
            still.turn
        ),
        (Codec::H265, 50, 34, 8, Turn::ThreeQuarters)
    );
    let plan = take(photo.shot()).expect("rotated primary image");
    let (size, rotated) = pixels(plan.bytes());
    assert_eq!(size, (34, 50));
    assert_eq!(plan.shown(), Shown::Image);

    let clip = clip.patch(b"irot\x01", b"irot\0");
    let photo = Photo::of(&clip.0);
    let plan = take(photo.shot()).expect("unrotated primary image");
    let (size, original) = pixels(plan.bytes());
    assert_eq!(size, (50, 34));
    assert_ne!(original[0], original[49]);
    for y in 0..50 {
        for x in 0..34 {
            assert_eq!(rotated[y * 34 + x], original[x * 50 + 49 - y]);
        }
    }
}

#[test]
fn heic_primary_uses_container_color() {
    let clip = Clip::load("heic-primary-ramp.heic")
        .patch(b"nclx\0\x01\0\x0d\0\x01\0", b"nclx\0\x09\0\x12\0\x09\0");
    let photo = Photo::of(&clip.0);
    let plan = take(photo.shot().width(17)).expect("HLG thumbnail");
    assert_eq!(&plan.bytes()[16..25], b"\0\0\0\x11\0\0\0\x19\x10");
    assert_eq!(&plan.bytes()[33..45], b"\0\0\0\x04cICP\x09\x12\0\x01");
}

#[test]
fn heic_refuses_malformed_or_unsupported_primary_items() {
    let clip = || Clip::load("heic-primary-ramp.heic");
    clip()
        .patch(b"colrnclx", b"testnclx")
        .open()
        .expect("an unknown optional property is ignored");
    clip()
        .patch(b"\xf8\xf8\0\0\x0f\x03", b"\xf8\xf8\0\0\x07\x03")
        .open()
        .expect("an unspecified temporal layer count is allowed");
    for (before, after, reason) in [
        (
            &b"hvc1Ramp"[..],
            &b"gridRamp"[..],
            "primary item must be a visible, unprotected hvc1 image",
        ),
        (
            b"\0\0\0\x32\0\0\0\x22",
            b"\0\0\0\x38\0\0\0\x22",
            "spatial extents do not match the HEVC picture",
        ),
        (
            b"hvcC\x01",
            b"hvcC\x02",
            "invalid or unsupported HEVC image configuration",
        ),
        (
            b"\xfd\xf8\xf8",
            b"\xfd\xf9\xf8",
            "invalid or unsupported HEVC image configuration",
        ),
        (
            b"\xf8\xf8\0\0\x0f\x03",
            b"\xf8\xf8\0\0\x3f\x03",
            "invalid or unsupported HEVC image configuration",
        ),
        (
            b"mdat\0",
            b"mdat\x01",
            "expected one independently coded output picture",
        ),
        (b"irot\x01", b"test\x01", "unknown essential image property"),
        (
            b"irot\x01",
            b"imir\x01",
            "unsupported image transformation, layering or auxiliary property",
        ),
        (
            b"colrnclx",
            b"colrprof",
            "unsupported image color description",
        ),
    ] {
        let error = clip()
            .patch(before, after)
            .open()
            .expect_err("unsupported HEIC");
        assert!(
            matches!(error.kind, ErrorKind::Heic(message) if message == reason),
            "{error}"
        );
    }
}
