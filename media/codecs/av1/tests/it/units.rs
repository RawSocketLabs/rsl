//! Streams taken apart into units.

use media_av1::{Error, Kind, Layer, TileList, Unit, Units};

fn all(bytes: &[u8]) -> Vec<Result<Unit<'_>, Error>> {
    Units::new(bytes).collect()
}

#[test]
fn metadata_has_a_possibly_padded_type_and_borrowed_data() {
    let mut unit = Unit::DELIMITER;
    assert_eq!(unit.metadata(), Ok(None));
    unit.kind = Kind::Metadata;
    unit.body = &[0x9e, 0x80, 0x80, 0, 12, 0, 1, 0x80];
    assert_eq!(unit.metadata(), Ok(Some((30, &unit.body[4..]))));
    unit.body = &[0x80];
    assert_eq!(unit.metadata(), Err(Error::Short));
    unit.body = &[0x80, 0x80, 0x80, 0x80, 16];
    assert_eq!(unit.metadata(), Err(Error::Value("metadata_type")));
}

#[test]
fn units_have_a_kind_a_layer_and_a_size() {
    // A delimiter, a frame in the temporal layer 5 and the spatial layer 2 with 3 bytes, and a sequence without a size.
    let bytes = [
        0x12,
        0x00,
        0x36,
        0b1011_0000,
        0x03,
        1,
        2,
        3,
        0x08,
        0xAA,
        0xBB,
    ];
    let units: Vec<_> = Units::new(&bytes).map(Result::unwrap).collect();
    let [delimiter, frame, sequence] = &units[..] else {
        panic!("{units:?}");
    };
    assert_eq!((delimiter.kind, delimiter.layer), (Kind::Delimiter, None));
    assert_eq!(delimiter.body, []);
    let layer = Layer {
        temporal: 5,
        spatial: 2,
    };
    assert_eq!((frame.kind, frame.layer), (Kind::Frame, Some(layer)));
    assert_eq!(frame.body, [1, 2, 3]);
    assert_eq!(
        (sequence.kind, sequence.body),
        (Kind::Sequence, &[0xAA, 0xBB][..])
    );
}

#[test]
fn each_number_stands_for_its_kind() {
    let kinds = [
        Kind::Other(0),
        Kind::Sequence,
        Kind::Delimiter,
        Kind::FrameHeader,
        Kind::Tiles,
        Kind::Metadata,
        Kind::Frame,
        Kind::RepeatedHeader,
        Kind::TileList,
        Kind::Other(9),
        Kind::Other(10),
        Kind::Other(11),
        Kind::Other(12),
        Kind::Other(13),
        Kind::Other(14),
        Kind::Padding,
    ];
    for (number, kind) in (0..).zip(kinds) {
        // The lowest bit is reserved and means nothing.
        for reserved in [0, 1] {
            let bytes = [number * 8 + 2 + reserved, 0];
            assert_eq!(all(&bytes)[0].map(|unit| unit.kind), Ok(kind));
        }
    }
}

#[test]
fn sizes_have_seven_bits_in_each_byte() {
    let mut bytes = vec![0x7A, 0x82, 0x01];
    bytes.extend([7; 130]);
    bytes.extend([0x12, 0x00]);
    let units = all(&bytes);
    assert_eq!(units[0].map(|unit| unit.body.len()), Ok(130));
    assert_eq!(units[1].map(|unit| unit.kind), Ok(Kind::Delimiter));

    // Zeros may come behind, up to 8 bytes in all.
    let bytes = [0x7A, 0x81, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00, 9];
    assert_eq!(all(&bytes)[0].map(|unit| unit.body), Ok(&[9][..]));
}

#[test]
fn bad_units_end_the_stream() {
    let forbidden = Error::Value("obu_forbidden_bit");
    let size = Error::Value("obu_size");
    let cases: [(&[u8], Error); 8] = [
        (&[0x92, 0x00, 0x12, 0x00], forbidden),
        // Neither the layer nor the size is there.
        (&[0x36], Error::Short),
        (&[0x32], Error::Short),
        (&[0x32, 0x80], Error::Short),
        // One byte is missing.
        (&[0x32, 0x02, 0x00], Error::Short),
        (&[0x32, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F], Error::Short),
        // More than 32 bits, and more than 8 bytes.
        (&[0x32, 0x80, 0x80, 0x80, 0x80, 0x10], size),
        (
            &[0x32, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00],
            size,
        ),
    ];
    for (bytes, error) in cases {
        assert_eq!(all(bytes), [Err(error)], "{bytes:x?}");
    }
    assert_eq!(all(&[]), []);
}

#[test]
fn annex_b_and_low_overhead_give_the_same_units() {
    // Two moments. Three lengths in the first are padded. In the second, both OBUs give their own sizes too.
    let stream = [
        0x8C, 0, 0x86, 0, 0x81, 0, 0x10, 2, 8, 0xCC, 3, 2, 0x30, 0x55, 8, 7, 2, 0x12, 0, 3, 0x32,
        1, 0x44,
    ];
    let bytes = [0x12, 0, 10, 1, 0xCC, 0x32, 1, 0x55, 0x12, 0, 0x32, 1, 0x44];
    let units: Vec<_> = Units::annex_b(&stream).collect();
    assert_eq!(units, all(&bytes));
    assert_eq!(units[1].unwrap().body.as_ptr(), stream[9..].as_ptr());
    for end in 1..stream.len() {
        if end != 14 {
            assert_eq!(
                Units::annex_b(&stream[..end]).last(),
                Some(Err(Error::Short))
            );
        }
    }
    assert_eq!(Units::annex_b(&[]).next(), None);
}

#[test]
fn each_annex_b_length_stops_at_its_parent() {
    let wrong = Error::Value("temporal_delimiter");
    let cases: &[(&[u8], Error)] = &[
        (&[0], Error::Short),
        (&[1, 0], Error::Short),
        (&[2, 1, 0], Error::Short),
        (&[0x80; 8], Error::Value("temporal_unit_size")),
        (
            &[5, 0x80, 0x80, 0x80, 0x80, 16],
            Error::Value("frame_unit_size"),
        ),
        (
            &[9, 8, 128, 128, 128, 128, 128, 128, 128, 128],
            Error::Value("obu_length"),
        ),
        (&[3, 3, 1, 0x10], Error::Short),
        (&[4, 2, 2, 0x10, 0], Error::Short),
        (&[5, 4, 2, 0x12, 1, 0], Error::Short),
        (&[5, 4, 3, 0x12, 0, 0], Error::Value("obu_length")),
        (&[3, 2, 1, 0x08], wrong),
        (&[5, 4, 1, 0x10, 1, 0x10], wrong),
        (&[8, 2, 1, 0x10, 4, 1, 0x10, 1, 0x30], wrong),
        (
            &[7, 6, 1, 0x10, 1, 0x18, 1, 0x30],
            Error::Value("frame_unit"),
        ),
        (&[8, 4, 1, 0x10, 1, 0x18, 2, 1, 0x20], Error::NoFrame),
    ];
    for &(bad, error) in cases {
        // The good unit following the broken one must not supply any missing bytes.
        let stream = [bad, &[3, 2, 1, 0x10]].concat();
        let mut units = Units::annex_b(&stream);
        assert_eq!(units.find_map(Result::err), Some(error), "{bad:x?}");
        assert_eq!(units.next(), None);
        assert_eq!(units.next(), None);
    }
}

#[test]
fn a_frame_unit_holds_a_header_and_its_tiles() {
    let stream = [14, 8, 1, 0x10, 1, 0x18, 1, 0x38, 1, 0x20, 0, 3, 2, 0x34, 8];
    let kinds: Vec<_> = Units::annex_b(&stream)
        .map(|unit| unit.unwrap().kind)
        .collect();
    assert_eq!(
        kinds,
        [
            Kind::Delimiter,
            Kind::FrameHeader,
            Kind::RepeatedHeader,
            Kind::Tiles,
            Kind::Frame
        ]
    );
}

#[test]
fn an_argon_frame_unit_can_start_with_another_delimiter_and_sequence() {
    let stream = [12, 4, 1, 0x10, 1, 0x30, 6, 1, 0x10, 1, 0x08, 1, 0x30];
    let units: Vec<_> = Units::annex_b(&stream).collect();
    assert_eq!(units, all(&[0x12, 0, 0x32, 0, 0x12, 0, 0x0A, 0, 0x32, 0]));

    // A sequence with an inconsistent size cannot justify a second delimiter.
    let broken = [10, 2, 1, 0x10, 6, 1, 0x10, 3, 0x0A, 0, 0];
    let mut units = Units::annex_b(&broken);
    assert_eq!(units.next(), Some(Ok(Unit::DELIMITER)));
    assert_eq!(units.next(), Some(Err(Error::Value("obu_length"))));
    assert_eq!(units.next(), None);
}

#[test]
fn an_excluded_layer_cannot_supply_an_earlier_frame_with_tiles() {
    // A decoder that skips spatial layer 2 must not accept the tiles of layer 0 in that frame unit.
    let bytes = [13, 5, 1, 0x10, 2, 0x1C, 0, 6, 2, 0x1C, 16, 2, 0x24, 0];
    let mut units = Units::annex_b(&bytes);
    assert!(units.by_ref().take(3).all(|unit| unit.is_ok()));
    assert_eq!(units.next(), Some(Err(Error::NoFrame)));
    assert_eq!(units.next(), None);
}

#[test]
fn tile_list_sources_and_destinations_are_independent() {
    // Three entries of a two by two grid. The first two take the same tile from different pictures.
    let body = [
        1, 1, 0, 2, 0, 2, 1, 0, 1, 0xAA, 0xAB, 127, 2, 1, 0, 0, 0xBB, 3, 1, 8, 0, 0, 0xCC,
    ];
    let list = TileList::new(&body).unwrap();
    assert_eq!(list.dimensions(), (2, 2));
    let mut entries = list;
    assert_eq!(entries.len(), 3);
    let second = entries.clone().nth(1).unwrap();
    assert_eq!(entries.clone().last().unwrap().data, [0xCC]);
    assert_eq!(second.data, [0xBB]);
    assert_eq!(second.data.as_ptr(), body[16..].as_ptr());
    let first = entries.next().unwrap();
    assert_eq!((first.anchor, first.column, first.row), (0, 1, 2));
    assert_eq!((second.anchor, second.column, second.row), (127, 1, 2));
    assert_eq!(first.destination, (0, 0));
    assert_eq!(second.destination, (1, 0));
    assert_eq!(entries.next(), Some(second));
    assert_eq!(entries.next().unwrap().destination, (0, 1));
    assert_eq!(entries.next(), None);
    assert_eq!(entries.next(), None);
    for cut in 0..body.len() {
        assert_eq!(TileList::new(&body[..cut]).unwrap_err(), Error::Short);
    }
}

#[test]
fn tile_list_lengths_and_capacity_are_checked_before_the_first_entry() {
    for (row, column) in [(64, 0), (0, 64), (255, 255)] {
        let bytes = [0, 0, 0, 0, 0, row, column, 0, 0, 128];
        assert_eq!(
            TileList::new(&bytes).unwrap_err(),
            Error::Value("anchor tile coordinates")
        );
    }
    let mut large = vec![255, 255, 0, 0, 127, 63, 63, 255, 255];
    large.extend(vec![7; 65536]);
    let mut list = TileList::new(&large).unwrap();
    assert_eq!(list.dimensions(), (256, 256));
    assert_eq!(list.next().unwrap().data.len(), 65536);
    large.push(0);
    assert_eq!(TileList::new(&large).unwrap_err(), Error::Extra);
    let mut full = vec![255, 1, 1, 255];
    full.extend([0; 6].repeat(512));
    assert_eq!(TileList::new(&full).unwrap().len(), 512);
    full[4 + 511 * 6] = 128;
    assert_eq!(
        TileList::new(&full).unwrap_err(),
        Error::Value("anchor_frame_idx")
    );
    for header in [[255, 255, 2, 0], [0, 0, 0, 1], [1, 0, 255, 255]] {
        assert_eq!(
            TileList::new(&header).unwrap_err(),
            Error::Value("tile_count_minus_1")
        );
    }
}
