//! The pictures of whole streams, which have to be those of a second decoder.

use media_av1::{Decoder, Error, Shown, Units};
use media_picture::{Frame, Picture, Sample};

use crate::clips::checksum;

/// Keyframes of an encoder. The README next to the clips says how they were picked.
const PLAIN: &[u8] = include_bytes!("../clips/plain.obu");

/// Keyframes from three encoders using the filters.
const STILL: &[u8] = include_bytes!("../clips/still.obu");

/// Screen patterns with copies of blocks from the same tile.
const COPIES: &[u8] = include_bytes!("../clips/copies.obu");

/// Eleven streams that refer to earlier pictures.
pub(crate) const INTER: &[u8] = include_bytes!("../clips/inter.obu");

/// Displayed pictures with film grain, including hidden references and odd sizes.
pub(crate) const GRAIN: &[u8] = include_bytes!("../clips/grain.obu");

/// Random headers and tiles with upscaling, every filter and all three depths.
pub(crate) const FILTERED: &[u8] = include_bytes!("../clips/filtered.obu");

/// Random headers and tiles, in which only the marks at the ends of tiles are wrong.
pub(crate) const MADE: &[u8] = include_bytes!("../clips/made.obu");

/// Decodes everything, and gives the pictures and what went wrong.
pub(crate) fn decode(stream: &[u8], most: u64) -> (Vec<Shown>, Vec<Error>) {
    let mut decoder = Decoder::new(most);
    let (mut pictures, mut errors) = (Vec::new(), Vec::new());
    for unit in Units::new(stream).map_while(Result::ok) {
        errors.extend(decoder.push(&unit, None).err());
        while let Some(shown) = decoder.next_picture() {
            pictures.push(shown);
        }
    }
    decoder.finish();
    while let Some(shown) = decoder.next_picture() {
        pictures.push(shown);
    }
    (pictures, errors)
}

/// Its samples, one plane after the other. Those with more than 8 bits have the lower byte first.
fn bytes(picture: &Picture) -> Vec<u8> {
    fn of<S: Sample, const N: usize>(frame: &Frame<S>, of_sample: fn(S) -> [u8; N]) -> Vec<u8> {
        let planes = (0..frame.format().layout.planes()).map(|plane| frame.plane(plane));
        let rows = planes.flat_map(|plane| plane.rows().collect::<Vec<_>>());
        rows.flatten()
            .flat_map(|sample| of_sample(*sample))
            .collect()
    }
    match picture {
        Picture::Eight(frame) => of(frame, |sample| [sample]),
        Picture::Sixteen(frame) => of(frame, u16::to_le_bytes),
    }
}

/// `media/scripts/av1pictures.py` shows where a stream starts to differ.
#[track_caller]
fn check(pictures: &[Shown], count: usize, sum: u32) {
    assert_eq!(pictures.len(), count);
    let bytes = pictures.iter().flat_map(|shown| bytes(&shown.picture));
    assert_eq!(checksum(bytes), sum);
}

#[test]
fn pictures_of_an_encoder_are_exact() {
    for (stream, count, sum) in [
        (PLAIN, 46, 0xF5CC_5A4B),
        (STILL, 32, 0x36EF_DD94),
        (COPIES, 10, 0x5D0B_2090),
        (INTER, 109, 0xAA4E_A0C9),
        (GRAIN, 20, 0x24AE_DAA4),
    ] {
        let (pictures, errors) = decode(stream, 1 << 24);
        assert_eq!(errors, []);
        check(&pictures, count, sum);
        assert!(pictures.iter().all(|shown| !shown.is_damaged));
    }
}

/// Two small streams with hand-coded symbols that encoders rarely choose.
#[test]
fn prediction_contexts_follow_the_references_and_segments_of_this_frame() {
    // A skip pair [ALTREF2, ALTREF] above and [BWDREF, ALTREF] to the left select context 3
    // for comp_ref_type. All four quadrants of the last picture use that tile's probabilities.
    let pairs = [
        0x12, 0x00, 0x0A, 0x0C, 0x00, 0x00, 0x00, 0x06, 0x58, 0x0F, 0xC0, 0xFC, 0x02, 0x8C, 0x00,
        0x40, 0x32, 0x08, 0x18, 0x16, 0x40, 0x00, 0x00, 0x00, 0x03, 0x58, 0x12, 0x00, 0x32, 0x09,
        0x54, 0x40, 0x4B, 0x20, 0x00, 0x00, 0x00, 0x00, 0xA0, 0x12, 0x00, 0x32, 0x09, 0x54, 0x60,
        0x8B, 0x20, 0x00, 0x00, 0x00, 0x03, 0x48, 0x12, 0x00, 0x32, 0x10, 0x34, 0x9C, 0x00, 0x00,
        0x00, 0xA2, 0x59, 0x00, 0x00, 0x00, 0x60, 0x00, 0xD0, 0xB7, 0x6A, 0xE8,
    ];

    // Segment 7 from the primary map predicts a neighbor. There are now only two active IDs,
    // so a coded distance of zero selects segment 1.
    let segments = [
        0x12, 0x00, 0x0A, 0x0C, 0x00, 0x00, 0x00, 0x06, 0x58, 0x0F, 0xC0, 0xFC, 0x02, 0x8C, 0x00,
        0x40, 0x32, 0x08, 0x18, 0x16, 0x40, 0x00, 0x00, 0x00, 0x03, 0x58, 0x12, 0x00, 0x32, 0x16,
        0x34, 0x3C, 0x04, 0x00, 0x00, 0x02, 0x59, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x04, 0x00, 0x00, 0x00, 0x00, 0x9C, 0xC0, 0x12, 0x00, 0x32, 0x17, 0x34, 0x40, 0x00, 0x00,
        0x00, 0x02, 0x59, 0x03, 0xC0, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xB4, 0x1E, 0xFE,
    ];
    for (stream, count, sum) in [
        (&pairs[..], 4, 0xA05A_AAD4),
        (&segments[..], 3, 0x9000_73B2),
    ] {
        let (pictures, errors) = decode(stream, 1 << 20);
        assert_eq!(errors, []);
        assert!(pictures.iter().all(|shown| !shown.is_damaged));
        check(&pictures, count, sum);
    }
}

/// The first block tries to copy samples that do not exist. It and the rest of the tile are lost.
#[test]
fn an_impossible_copy_loses_the_tile() {
    let stream = [
        0x0A, 6, 0x58, 0x21, 0xBF, 0xFF, 0xDB, 2, 0x32, 12, 0x4C, 0x28, 2, 8, 0, 0, 0, 0, 0, 0, 0,
        0,
    ];
    let (pictures, errors) = decode(&stream, 1 << 24);
    assert_eq!(errors, [Error::Value("mv")]);
    assert_eq!(pictures.len(), 1);
    assert!(pictures[0].is_damaged);
    assert!(
        bytes(&pictures[0].picture)
            .iter()
            .all(|&sample| sample == 128)
    );
}

/// A keyframe of 10 bits with one value, whose product with its step overflows 32 bits. Its size counts, not its sign
/// (section 7.12.3).
#[test]
fn large_products_keep_the_lowest_bits_of_their_size() {
    let stream = [
        0x12, 0x00, 0x0A, 0x0C, 0x00, 0x00, 0x00, 0x06, 0x58, 0x0F, 0xC0, 0xFC, 0x02, 0x8C, 0x40,
        0x40, 0x32, 0x0D, 0x18, 0x1F, 0xF0, 0x00, 0x00, 0x00, 0x0A, 0x04, 0x0F, 0x20, 0x83, 0xC7,
        0x6C,
    ];
    let (pictures, errors) = decode(&stream, 1 << 24);
    assert_eq!(errors, []);
    assert!(!pictures[0].is_damaged);
    let Picture::Sixteen(frame) = &pictures[0].picture else {
        panic!("10 bits");
    };
    assert_eq!(frame.plane(0).rows().next().unwrap()[0], 543);
}

#[test]
fn pictures_that_use_everything_are_exact() {
    for (stream, count, sum) in [(MADE, 94, 0xE993_159D), (FILTERED, 28, 0x8D2C_A004)] {
        let (pictures, errors) = decode(stream, 1 << 24);
        assert_eq!(errors, vec![Error::Value("trailing_bit"); count]);
        check(&pictures, count, sum);
        assert!(pictures.iter().all(|shown| shown.is_damaged));
    }
}
