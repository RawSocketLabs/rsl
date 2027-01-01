//! Bytes that no encoder wrote.

use media_av1::{Error, Headers, Setup, TileList, Units};
use media_picture::Picture;
use proptest::collection::vec;
use proptest::prelude::*;

use crate::clips::{BROKEN, RANDOM};
use crate::pictures::{FILTERED, GRAIN, INTER, MADE, decode};

/// Reads all units, and counts those that say something of a frame.
fn count(stream: &[u8]) -> usize {
    let mut headers = Headers::new();
    let units = Units::new(stream).map_while(Result::ok);
    units
        .filter(|unit| matches!(headers.read(unit), Ok(Some(_))))
        .count()
}

/// Every unit of the clips, cut off everywhere, after the units before it.
#[test]
fn a_header_that_ends_early_is_refused() {
    let mut headers = Headers::new();
    let mut cuts = 0;
    for unit in Units::new(RANDOM).take(200) {
        let unit = unit.unwrap();
        for len in 0..unit.body.len() {
            let mut short = unit;
            short.body = &unit.body[..len];
            match headers.clone().read(&short) {
                Err(Error::Short | Error::Extra | Error::Value(_)) => cuts += 1,
                Err(error) => panic!("{error}"),
                // What is left out can be the tiles.
                Ok(_) => {}
            }
        }
        headers.read(&unit).unwrap();
    }
    assert!(cuts > 1000, "{cuts}");
}

/// The limit of a decoder that gets damaged streams, which can ask for any size.
const MOST: u64 = 1 << 20;

proptest! {
    /// Flipped bits of real streams get further than random bytes.
    #[test]
    fn damaged_streams_do_not_panic(
        is_broken: bool,
        flips in vec((any::<prop::sample::Index>(), 0..8_u32), 1..40),
    ) {
        let mut stream = if is_broken { BROKEN } else { RANDOM }.to_vec();
        for (at, bit) in flips {
            let at = at.index(stream.len());
            stream[at] ^= 1_u8 << bit;
        }
        prop_assert!(count(&stream) < stream.len());
    }

    #[test]
    fn random_bytes_do_not_panic(bytes in vec(any::<u8>(), 0..200)) {
        count(&bytes);
        Units::annex_b(&bytes).for_each(drop);
        if let Ok(list) = TileList::new(&bytes) {
            list.for_each(drop);
        }
        if let Ok(setup) = Setup::new(&bytes) {
            let _ = setup.units.clone().colors();
            setup.units.for_each(drop);
        }
    }
}

proptest! {
    // A case decodes a clip with many frames.
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Whatever is broken, a picture is never larger than allowed.
    #[test]
    fn damaged_pictures_do_not_panic(
        source in prop::sample::select([FILTERED, GRAIN, INTER, MADE].as_slice()),
        flips in vec((any::<prop::sample::Index>(), 0..8_u32), 1..40),
    ) {
        let mut stream = source.to_vec();
        for (at, bit) in flips {
            let at = at.index(stream.len());
            stream[at] ^= 1_u8 << bit;
        }
        for shown in decode(&stream, MOST).0 {
            let format = match &shown.picture {
                Picture::Eight(frame) => *frame.format(),
                Picture::Sixteen(frame) => *frame.format(),
            };
            prop_assert!(u64::from(format.width) * u64::from(format.height) <= MOST);
        }
    }
}
