//! The pictures of whole streams, which have to be those of a second decoder.

use media_av1::{Decoder, Error, Shown, Units};
use media_picture::{Frame, Picture, Sample};

use crate::clips::checksum;

/// Keyframes of an encoder. The README next to the clips says how they were picked.
const PLAIN: &[u8] = include_bytes!("../clips/plain.obu");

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
    let (pictures, errors) = decode(PLAIN, 1 << 24);
    assert_eq!(errors, []);
    check(&pictures, 46, 0xF5CC_5A4B);
    assert!(pictures.iter().all(|shown| !shown.is_damaged));
}

#[test]
fn pictures_that_use_everything_are_exact() {
    let (pictures, errors) = decode(MADE, 1 << 24);
    assert_eq!(errors, vec![Error::Value("trailing_bit"); 94]);
    check(&pictures, 94, 0xE993_159D);
    assert!(pictures.iter().all(|shown| shown.is_damaged));
}
