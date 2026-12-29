//! Streams taken apart into units.

use media_av1::{Error, Kind, Layer, Unit, Units};

fn all(bytes: &[u8]) -> Vec<Result<Unit<'_>, Error>> {
    Units::new(bytes).collect()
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
