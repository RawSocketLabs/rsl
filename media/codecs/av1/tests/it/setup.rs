//! What files say of a track before its packets.

use media_av1::{Error, Headers, Kind, Setup, Units};

use crate::put::{Put, SEQUENCE};

/// The `CodecPrivate` that ffmpeg writes into Matroska for the video of `sequences.rs`.
const PRIVATE: [u8; 17] = [
    0x81, 0x00, 0x0C, 0x00, 0x0A, 0x0B, 0x00, 0x00, 0x00, 0x04, 0x3C, 0xFE, 0xCC, 0xDA, 0xF9, 0x00,
    0x40,
];

#[test]
fn the_setup_has_the_sequence_header() {
    let setup = Setup::new(&PRIVATE).unwrap();
    assert_eq!((setup.profile, setup.level, setup.bits), (0, 0, 8));
    assert!(!setup.is_high_tier);
    assert!(!setup.is_gray);
    assert_eq!(setup.subsampling, (true, true));
    assert_eq!(setup.chroma_sample_position, 0);
    assert_eq!(setup.delay, None);
    let units: Vec<_> = setup.units.map(Result::unwrap).collect();
    assert_eq!(units.len(), 1);
    assert_eq!(units[0].kind, Kind::Sequence);
    let mut headers = Headers::new();
    assert!(headers.read(&units[0]).unwrap().is_none());
    assert_eq!(headers.sequence().unwrap().width, 320);
}

#[test]
fn the_record_describes_samples_even_without_a_sequence() {
    for (profile, flags, bits) in [(0, 0x20, 8), (1, 0x60, 10), (2, 0x40, 10), (2, 0x60, 12)] {
        let bytes = [0x81, profile * 32 + 20, flags | 0x9B, 0];
        let setup = Setup::new(&bytes).unwrap();
        assert_eq!(
            (setup.profile, setup.level, setup.bits),
            (profile, 20, bits)
        );
        assert!(setup.is_high_tier);
        assert!(setup.is_gray);
        assert_eq!(setup.subsampling, (true, false));
        assert_eq!(setup.chroma_sample_position, 3);
        assert_eq!(setup.units.colors(), Ok(None));
    }
}

#[test]
fn absent_color_numbers_are_different_from_unspecified_numbers() {
    let still = Put::new().bits("000 1 1 00100 0011 0001 1111 11 000 000 1 0");
    for (fields, numbers, full) in [
        ("0 1", None, true),
        ("1 00000010 00000010 00000010 0", Some([2; 3]), false),
        ("1 00000001 00001101 00000000", Some([1, 13, 0]), true),
    ] {
        // This header stops after the range. A later broken OBU does not change what it said.
        let header = still.clone().bits(fields).unit_with(SEQUENCE, &[]);
        let packet = [&[0x12, 0][..], &header, &[0x80]].concat();
        let description = Units::new(&packet).colors().unwrap().unwrap();
        assert_eq!((description.numbers, description.is_full), (numbers, full));
        let unit = Units::new(&header).next().unwrap().unwrap();
        assert!(Headers::new().read(&unit).is_err());
    }
    assert_eq!(Units::new(&[10, 1, 0]).colors(), Err(Error::Short));
    assert_eq!(Units::new(&[0x2A, 3, 0]).colors(), Err(Error::Short));
    assert_eq!(Units::new(&[0x12, 0]).colors(), Ok(None));
}

#[test]
fn inspecting_colors_does_not_relax_a_decoder_check() {
    let record = Put::new()
        .bits("000 0 0 1")
        .u(32, 0)
        .u(32, 10)
        .bits("0 0 0 00000 000000000000 00100 0011 0001 1111 11 0 000 0000 0 0 0 000")
        .bits("1 0 1 00001001 00010000 00001001 1 10 0 0")
        .unit(SEQUENCE);
    let colors = Units::new(&record).colors().unwrap().unwrap();
    assert_eq!(colors.numbers, Some([9, 16, 9]));
    assert!(colors.is_full);
    let unit = Units::new(&record).next().unwrap().unwrap();
    assert_eq!(
        Headers::new().read(&unit).unwrap_err(),
        Error::Value("num_units_in_display_tick")
    );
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
