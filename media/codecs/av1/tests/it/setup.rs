//! What files say of a track before its packets.

use media_av1::{Error, Headers, Kind, Setup};

/// The `CodecPrivate` that ffmpeg writes into Matroska for the video of `sequences.rs`.
const PRIVATE: [u8; 17] = [
    0x81, 0x00, 0x0C, 0x00, 0x0A, 0x0B, 0x00, 0x00, 0x00, 0x04, 0x3C, 0xFE, 0xCC, 0xDA, 0xF9, 0x00,
    0x40,
];

#[test]
fn the_setup_has_the_sequence_header() {
    let setup = Setup::new(&PRIVATE).unwrap();
    assert_eq!(setup.delay, None);
    let units: Vec<_> = setup.units.map(Result::unwrap).collect();
    assert_eq!(units.len(), 1);
    assert_eq!(units[0].kind, Kind::Sequence);
    let mut headers = Headers::new();
    assert!(headers.read(&units[0]).unwrap().is_none());
    assert_eq!(headers.sequence().unwrap().width, 320);
}

#[test]
fn the_setup_may_say_how_many_frames_are_needed_first() {
    let delay = |byte| Setup::new(&[0x81, 0, 0, byte]).unwrap().delay;
    assert_eq!(delay(0b0001_0000), Some(1));
    assert_eq!(delay(0b0001_1111), Some(16));
    // Without the bit that says so, the number means nothing.
    assert_eq!(delay(0b0000_1111), None);
    assert_eq!(delay(0b1110_0000), None);
}

#[test]
fn other_setups_are_refused() {
    let error = |bytes| Setup::new(bytes).unwrap_err();
    assert_eq!(error(&[]), Error::Short);
    assert_eq!(error(&[0x81, 0, 0]), Error::Short);
    assert_eq!(error(&[0x82, 0, 0, 0]), Error::Version(2));
    // The marker is missing.
    assert_eq!(error(&[0x01, 0, 0, 0]), Error::Value("marker"));
}
