//! Section 7.4.2 and Annex B, including damaged boundaries.

use std::borrow::Cow;

use media_h265::{Error, Kind, Setup, SizeLen, Unit, Units};
use proptest::prelude::*;

const WIDTHS: [SizeLen; 4] = [SizeLen::One, SizeLen::Two, SizeLen::Three, SizeLen::Four];

#[test]
fn all_header_values_include_the_temporal_and_layer_constraints() {
    for header in 0..=u16::MAX {
        let bytes = header.to_be_bytes();
        let kind = bytes[0] >> 1;
        let layer = u8::try_from((header / 8) % 64).unwrap();
        let plus_one = bytes[1] % 8;
        let valid = header < 32768
            && layer < 63
            && plus_one != 0
            && match kind {
                2 | 3 => plus_one > 1,
                4 | 5 => layer != 0 || plus_one > 1,
                16..=23 | 32 | 33 | 36 => plus_one == 1,
                37 => layer == 0 && plus_one == 1,
                _ => true,
            };
        let unit = Unit::new(&bytes);
        assert_eq!(unit.is_ok(), valid, "{header:04x}");
        if let Ok(unit) = unit {
            assert_eq!((unit.layer, unit.temporal), (layer, plus_one - 1));
            // The non-VCL types with specified meanings, in table 7-1 order.
            let named = [
                Kind::VideoSet,
                Kind::SequenceSet,
                Kind::PictureSet,
                Kind::Delimiter,
                Kind::EndOfSequence,
                Kind::EndOfStream,
                Kind::Filler,
                Kind::PrefixSei,
                Kind::SuffixSei,
            ];
            let expected = match kind {
                0..=9 | 16..=21 => Kind::Slice(kind),
                32..=40 => named[usize::from(kind - 32)],
                _ => Kind::Other(kind),
            };
            assert_eq!(unit.kind, expected);
        }
    }
}

#[test]
fn the_same_units_with_sizes_and_start_codes() {
    let units = [&[0x40, 1, 0, 0, 3, 3, 4][..], &[0x26, 1, 0x80], &[0x48, 1]];
    let expected = units.map(Unit::new);
    let mut stream = vec![0, 0, 0, 0, 1];
    stream.extend(units[0]);
    stream.extend([0, 0, 1]);
    stream.extend(units[1]);
    stream.extend([0, 0, 0, 0, 0, 1]);
    stream.extend(units[2]);
    for _ in 0..8 {
        let actual = Units::after_start_codes(&stream).unwrap();
        assert!(actual.eq(expected));
        stream.push(0);
    }
    for width in WIDTHS {
        let mut packet = Vec::new();
        for unit in units {
            packet.extend_from_slice(
                &unit.len().to_be_bytes()[size_of::<usize>() - width as usize..],
            );
            packet.extend(unit);
        }
        assert!(Units::sized(&packet, width).eq(expected));
    }
}

#[test]
fn a_bad_header_preserves_the_next_boundary_and_a_bad_length_ends_the_packet() {
    let ok = Unit::new(&[0x48, 1]);
    let short = Err(Error::Short);
    let bad = Err(Error::Value("forbidden_zero_bit"));
    let packet = [0, 2, 0xff, 1, 1, 3, 2, 0x48, 1, 3, 0x48, 1];
    let mut units = Units::sized(&packet, SizeLen::One);
    assert!(units.by_ref().eq([short, bad, short, ok, short]));
    assert_eq!(units.next(), None);
    for width in WIDTHS {
        for end in 1..=width as usize {
            assert!(Units::sized(&[0xff; 4][..end], width).eq([short]));
        }
    }
    let stream = [0, 0, 1, 0, 0, 1, 0xff, 1, 0, 0, 1, 0x48, 1, 0, 0, 1];
    assert!(
        Units::after_start_codes(&stream)
            .unwrap()
            .eq([short, bad, ok, short])
    );
}

#[test]
fn start_codes_tolerate_padding_but_no_other_garbage() {
    for stream in [&[][..], &[0], &[0, 0, 0, 0]] {
        assert_eq!(Units::after_start_codes(stream).unwrap().next(), None);
    }
    for stream in [&[1][..], &[0, 1], &[0, 0, 2, 0, 0, 1]] {
        assert_eq!(
            Units::after_start_codes(stream).unwrap_err(),
            Error::NoStart
        );
    }
    let bytes = [0, 0, 1, 0x48, 1, 0, 0, 0, 2, 0, 0, 1, 0x46, 1];
    let mut units = Units::after_start_codes(&bytes).unwrap();
    assert_eq!(units.next(), Some(Unit::new(&bytes[3..5])));
    assert_eq!(units.next(), Some(Err(Error::NoStart)));
    assert_eq!(units.next(), None);
}

#[test]
fn removing_escapes_does_not_turn_the_result_into_another_escape() {
    let empty = Unit::new(&[0x48, 1]).unwrap();
    assert!(matches!(empty.payload(), Ok(Cow::Borrowed([]))));
    let bytes = [0x26, 1, 3, 0, 3, 0, 0, 4];
    let raw = Unit::new(&bytes).unwrap().payload().unwrap();
    assert!(matches!(raw, Cow::Borrowed(b) if b == &bytes[2..]));

    let bytes = [2, 1, 0, 0, 3, 0, 0, 3, 3, 0, 0, 3];
    let raw = Unit::new(&bytes).unwrap().payload().unwrap();
    assert_eq!(raw.as_ref(), [0, 0, 0, 0, 3, 0, 0]);
    for end in [
        &[0][..],
        &[0, 0, 0, 5],
        &[0, 0, 1],
        &[0, 0, 2],
        &[0, 0, 3, 4],
    ] {
        let bytes = [&[2, 1, 5, 0, 0, 3, 1], end].concat();
        assert!(matches!(
            Unit::new(&bytes).unwrap().payload(),
            Err(Error::Value(_))
        ));
    }
}

/// Write each escape before the byte that would form a forbidden triple.
fn escaped(raw: &[u8]) -> Vec<u8> {
    let mut stored = vec![2, 1];
    for &b in raw {
        if b <= 3 && stored.ends_with(&[0, 0]) {
            stored.push(3);
        }
        stored.push(b);
    }
    stored
}

proptest! {
    #[test]
    fn decoding_reverses_the_encoder_even_for_long_zero_runs(
        mut raw in prop::collection::vec(prop_oneof![3 => Just(0), 3 => 0_u8..5, 1 => any::<u8>()], 0..128),
    ) {
        raw.push(0x80);
        let bytes = escaped(&raw);
        let stream = [&[0, 0, 0, 1][..], &bytes].concat();
        let mut units = Units::after_start_codes(&stream).unwrap();
        let unit = units.next().unwrap().unwrap();
        prop_assert_eq!(unit.bytes, &bytes);
        let payload = unit.payload().unwrap();
        prop_assert_eq!(payload.as_ref(), &raw);
        prop_assert!(units.next().is_none());
    }

    #[test]
    fn arbitrary_units_are_bounded(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        for width in WIDTHS {
            let mut packet = Units::sized(&bytes, width);
            prop_assert!(packet.by_ref().take(bytes.len() + 1).count() <= bytes.len());
            prop_assert!(packet.next().is_none());
        }
        let delimited = [&[0, 0, 1][..], &bytes, &[0, 0, 1, 0x48, 1]].concat();
        let mut stream = Units::after_start_codes(&delimited).unwrap();
        let limit = delimited.len() / 3;
        prop_assert!(stream.by_ref().take(limit + 1).count() <= limit);
        prop_assert!(stream.next().is_none());
        if let Ok(unit) = Unit::new(&bytes)
            && let Ok(raw) = unit.payload() {
            prop_assert!(raw.len() <= bytes.len() - 2);
        }
        let mut record = bytes;
        record.insert(0, 1);
        if let Ok(setup) = Setup::new(&record) {
            for array in setup.arrays {
                prop_assert_eq!(array.units().count(), usize::from(array.count));
                prop_assert!(array.units().all(|unit| unit.is_ok_and(|u| u.kind == array.kind)));
            }
        }
    }
}
