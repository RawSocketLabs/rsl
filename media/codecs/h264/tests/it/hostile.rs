//! Bytes that no encoder wrote.

use media_h264::{Error, Kind, Sets, Setup, SizeLen, Slice, Units};
use proptest::collection::vec;
use proptest::prelude::*;

use crate::put::Put;

/// A stream with parameter sets and slices that have most of what there is.
fn stream() -> Vec<u8> {
    let sequence = Put::new(0x67).u(8, 100).u(8, 0).u(8, 41).ue([0, 1, 0, 0]);
    let sequence = sequence
        .bits("0 1")
        .bits("1")
        .se([1, 1, -10])
        .bits("0 0 0 0 0 0 0");
    let sequence = sequence
        .ue([0, 0, 0, 4])
        .bits("0")
        .ue([10, 8])
        .bits("0 1 1 1");
    let sequence = sequence
        .ue([1, 1, 1, 1])
        .bits("1")
        .bits("0 0 0 0 0 1")
        .ue([1]);
    let sequence = sequence
        .u(8, 0)
        .ue([1, 2])
        .bits("0")
        .ue([3, 4])
        .bits("0")
        .u(20, 0);
    let sequence = sequence.bits("0 0 0 1 1").ue([2, 1, 16, 16, 2, 4]);
    let picture = Put::new(0x68).ue([0, 0]).bits("1 1").ue([0, 2, 1]);
    let picture = picture.bits("1 01").se([0, 0, 0]).bits("1 0 1 1 0").se([0]);
    let slice = Put::new(0x41)
        .ue([0, 1, 0])
        .u(4, 1)
        .bits("0")
        .u(4, 2)
        .se([1]);
    let slice = slice
        .ue([0])
        .bits("1 0")
        .bits("1")
        .ue([0, 1, 2, 1, 3])
        .bits("0");
    let slice = slice
        .ue([3, 3])
        .bits("1")
        .se([2, 3])
        .bits("0 0 0 0 0 0 0 0 0");
    let slice = slice
        .bits("1")
        .ue([1, 0, 3, 1, 1, 0, 1])
        .se([2])
        .ue([0])
        .se([1, 1]);
    let mut stream = Vec::new();
    for put in [sequence, picture, slice] {
        stream.extend([0, 0, 1]);
        stream.extend(put.unit());
    }
    stream
}

/// Reads all that there is.
fn read(units: Units<'_>) -> Vec<Result<Slice, Error>> {
    let mut sets = Sets::new();
    let mut slices = Vec::new();
    for unit in units.flatten() {
        if matches!(unit.kind, Kind::Slice | Kind::IdrSlice) {
            slices.push(sets.slice(&unit));
        } else {
            // One that can't be read leaves the slices that need it without a set.
            let _ = sets.add(&unit);
        }
    }
    for set in sets.sequences() {
        let format = set.format();
        assert!(format.width > 0 && format.height > 0, "{format:?}");
    }
    slices
}

#[test]
fn the_stream_is_fine_until_it_is_changed() {
    let stream = stream();
    let slices = read(Units::after_start_codes(&stream).unwrap());
    let [Ok(slice)] = &slices[..] else {
        panic!("{slices:?}")
    };
    assert_eq!(slice.quantizer, 28);
}

proptest! {
    #[test]
    fn no_change_makes_it_panic(changes in vec((any::<prop::sample::Index>(), any::<u8>()), 1..4)) {
        let mut stream = stream();
        for (at, byte) in changes {
            *at.get_mut(&mut stream) = byte;
        }
        if let Ok(units) = Units::after_start_codes(&stream) {
            read(units);
        }
    }

    #[test]
    fn no_bytes_make_it_panic(
        kinds in vec(prop::sample::select(&[0x67, 0x68, 0x65, 0x41, 0x01][..]), 1..6),
        bytes in vec(prop_oneof![Just(0_u8), Just(255), any::<u8>()], 0..80),
    ) {
        let mut stream = Vec::new();
        for (number, kind) in kinds.iter().enumerate() {
            stream.extend([0, 0, 1, *kind]);
            stream.extend(&bytes[bytes.len().min(number * 16)..]);
        }
        read(Units::after_start_codes(&stream).unwrap());
        for size_len in [SizeLen::One, SizeLen::Two, SizeLen::Three, SizeLen::Four] {
            read(Units::sized(&bytes, size_len));
        }
        let _ = Setup::new(&bytes);
    }
}
