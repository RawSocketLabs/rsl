//! Taking packets and streams apart.

use media_h264::{Error, Kind, Setup, SizeLen, Unit, Units};

/// The bytes of the units of a stream with start codes.
fn split(stream: &[u8]) -> Vec<Vec<u8>> {
    let units = Units::after_start_codes(stream).unwrap();
    units.map(|unit| unit.unwrap().bytes.to_vec()).collect()
}

#[test]
fn start_codes_have_two_zeros_or_more_and_belong_to_no_unit() {
    let stream = [
        0, 0, 0, 1, 0x67, 1, 0, 0, 3, 1, // the 3 keeps this from being one
        0, 0, 1, 0x68, 0, 2, 0, // a zero that belongs to nothing
        0, 0, 0, 0, 1, 0x65, 0, 1, 1, 0, 0, 3, 0, 0, 0,
    ];
    assert_eq!(
        split(&stream),
        [
            vec![0x67, 1, 0, 0, 3, 1],
            vec![0x68, 0, 2],
            vec![0x65, 0, 1, 1, 0, 0, 3]
        ]
    );
    assert_eq!(split(&stream[1..]), split(&stream));

    // Wherever one starts, also at the end of the stream.
    for len in 1..12 {
        let mut stream = vec![0, 0, 1];
        stream.extend(vec![0x41; len]);
        stream.extend([0, 0, 1, 0x65]);
        assert_eq!(split(&stream), [vec![0x41; len], vec![0x65]], "{len}");
    }
}

#[test]
fn a_stream_starts_with_a_start_code() {
    for stream in [&[0x67][..], &[1], &[0, 1], &[0, 0, 2], &[0, 0, 0, 0x67]] {
        let units = Units::after_start_codes(stream);
        assert_eq!(units.unwrap_err(), Error::NoStart, "{stream:?}");
    }
    for stream in [&[][..], &[0; 9], &[0, 0, 1]] {
        assert_eq!(split(stream), <[Vec<u8>; 0]>::default(), "{stream:?}");
    }
}

#[test]
fn sizes_have_one_to_four_bytes() {
    for (size_len, packet) in [
        (SizeLen::One, &[2, 0x65, 7, 1, 0x41][..]),
        (SizeLen::Two, &[0, 2, 0x65, 7, 0, 1, 0x41]),
        (SizeLen::Three, &[0, 0, 2, 0x65, 7, 0, 0, 1, 0x41]),
        (SizeLen::Four, &[0, 0, 0, 2, 0x65, 7, 0, 0, 0, 1, 0x41]),
    ] {
        let units: Vec<_> = Units::sized(packet, size_len).collect();
        let expected = [Unit::new(&[0x65, 7]), Unit::new(&[0x41])];
        assert_eq!(units, expected, "{size_len:?}");

        // One byte less, and nothing comes after the error.
        let mut units = Units::sized(&packet[..packet.len() - 1], size_len);
        assert_eq!(units.next(), Some(expected[0]));
        assert_eq!(units.next(), Some(Err(Error::Short)));
        assert_eq!(units.next(), None);
    }

    // The highest byte comes first.
    let mut packet = vec![1, 2];
    packet.extend(vec![0x41; 258]);
    let unit = Units::sized(&packet, SizeLen::Two).next();
    assert_eq!(unit.unwrap().unwrap().bytes.len(), 258);
    let huge = [255, 255, 255, 255, 0x41];
    let unit = Units::sized(&huge, SizeLen::Four).next();
    assert_eq!(unit, Some(Err(Error::Short)));
}

#[test]
fn the_first_byte_says_what_a_unit_has() {
    for (byte, kind, importance) in [
        (0x01, Kind::Slice, 0),
        (0x42, Kind::Partition, 2),
        (0x44, Kind::Partition, 2),
        (0x65, Kind::IdrSlice, 3),
        (0x06, Kind::Information, 0),
        (0x27, Kind::SequenceSet, 1),
        (0x68, Kind::PictureSet, 3),
        (0x09, Kind::Delimiter, 0),
        (0x0A, Kind::EndOfSequence, 0),
        (0x0B, Kind::EndOfStream, 0),
        (0x0C, Kind::Filler, 0),
        (0x6F, Kind::Other(15), 3),
        (0x00, Kind::Other(0), 0),
    ] {
        let bytes = [byte];
        let unit = Unit::new(&bytes).unwrap();
        assert_eq!(
            (unit.kind, unit.importance),
            (kind, importance),
            "{byte:#x}"
        );
    }
    assert_eq!(Unit::new(&[]), Err(Error::Short));
    assert_eq!(Unit::new(&[0x80]), Err(Error::Value("forbidden_zero_bit")));
}

#[test]
fn a_setup_has_the_parameter_sets_of_a_track() {
    let setup = [
        1, 77, 0x40, 30,   // the version, and three bytes that the first set has as well
        0xFF, // sizes have 4 bytes
        0xE2, // two sequence parameter sets
        0, 3, 0x67, 1, 2, //
        0, 1, 0x6F, // one for a second eye
        1,    // one picture parameter set
        0, 2, 0x68, 9, //
        0xFD, 0xF8, 0xF8, 0, // what the High profiles add
    ];
    let read = Setup::new(&setup).unwrap();
    assert_eq!(read.size_len, SizeLen::Four);
    let sets: Vec<_> = read.sets.iter().map(|unit| unit.bytes).collect();
    assert_eq!(sets, [&[0x67, 1, 2][..], &[0x6F], &[0x68, 9]]);

    for len in 0..setup.len() - 4 {
        assert_eq!(Setup::new(&setup[..len]), Err(Error::Short), "{len}");
    }
    for (lowest, size_len) in [(0xFC, SizeLen::One), (0xFD, SizeLen::Two)] {
        let mut other = setup;
        other[4] = lowest;
        assert_eq!(Setup::new(&other).unwrap().size_len, size_len);
    }
    // As many as there can be, of one byte each.
    let mut full = vec![1, 77, 0x40, 30, 0xFF, 0xFF];
    full.extend([0, 1, 0x67].repeat(31));
    full.push(255);
    full.extend([0, 1, 0x68].repeat(255));
    assert_eq!(Setup::new(&full).unwrap().sets.len(), 31 + 255);
    let mut other = setup;
    other[0] = 2;
    assert_eq!(Setup::new(&other), Err(Error::Version(2)));
    // A slice instead of a set, and the two kinds swapped.
    for (at, byte) in [(8, 0x65), (8, 0x68), (17, 0x67)] {
        let mut other = setup;
        other[at] = byte;
        let error = Error::Value("nal_unit_type of a parameter set");
        assert_eq!(Setup::new(&other), Err(error), "{at} {byte:#x}");
    }
}

#[test]
fn buffering_period_names_a_sequence_before_other_messages() {
    let read = |bytes: &[u8]| {
        Unit::new(bytes)
            .unwrap()
            .sei()
            .map(|s| s.and_then(|sei| sei.buffering_period))
    };
    assert_eq!(read(&[9, 0xf0]), Ok(None));
    assert_eq!(read(&[6, 1, 2, 0, 1, 0x80]), Ok(None));
    assert_eq!(read(&[6, 0, 1, 0xc0, 0x80]), Ok(Some(0)));
    assert_eq!(read(&[6, 0, 2, 4, 0x10, 0x80]), Ok(Some(31)));
    assert_eq!(
        read(&[6, 0, 8, 8, 1, 60, 104, 0, 35, 40, 64, 0x80]),
        Ok(Some(15))
    );

    // Type 510, 256 unescaped bytes. A three after two zeros is not
    // included in the length. Another message follows it.
    let mut unit = vec![6, 0, 1, 0x50, 255, 255, 0, 255, 1, 0, 0, 3, 1];
    unit.extend_from_slice(&[0x88; 253]);
    unit.extend_from_slice(&[3, 1, 255, 0x80]);
    assert_eq!(read(&unit), Ok(Some(1)));
    assert_eq!(
        Unit::new(&unit).unwrap().sei().unwrap().unwrap().messages,
        3
    );
}

#[test]
fn a_uuid_only_identifies_a_single_unregistered_message() {
    let mut bytes = vec![6, 5, 17];
    bytes.extend_from_slice(&[42; 16]);
    bytes.extend_from_slice(&[23, 0x80]);
    let read = |bytes: &[u8]| Unit::new(bytes).unwrap().sei().unwrap().unwrap();
    assert_eq!(read(&bytes).unregistered, Some([42; 16]));
    bytes.pop();
    bytes.extend_from_slice(&[6, 1, 0xc4, 0x80]);
    let summary = read(&bytes);
    assert_eq!(summary.messages, 2);
    assert_eq!(summary.unregistered, None);
    assert!(summary.recovery_point);
}

#[test]
fn check_every_message_even_after_the_identifier() {
    for bytes in [
        &[6, 0x80][..],
        &[6, 0, 0, 0x80],
        &[6, 0, 1, 0x80],
        &[6, 0, 1, 0xc0],
        &[6, 0, 2, 4, 0x30, 0x80], // 32
        &[6, 0, 1, 0xc0, 255, 0x80],
        &[6, 0, 1, 0xc0, 5, 255, 0x80],
        &[6, 0, 1, 0xc0, 5, 255, 1, 0x80],
        &[6, 0, 1, 0xc0, 0, 1, 0xc0, 0x80],
        &[6, 5, 1, 1, 0x80],
        &[6, 1, 1, 1, 0, 1, 0xc0, 0x80],
    ] {
        assert!(Unit::new(bytes).unwrap().sei().is_err(), "{bytes:?}");
    }
}
