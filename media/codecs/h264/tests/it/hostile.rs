//! Bytes that no encoder wrote.

use std::ops::BitXorAssign;

use media_h264::{Decoder, Error, Kind, Sets, Setup, SizeLen, Slice, Units};
use proptest::collection::vec;
use proptest::prelude::*;

use crate::clips::{ALL, checksum, decode, decode_with};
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

/// A change to a stream.
#[derive(Clone, Copy, Debug)]
enum Change {
    /// Another value for a byte.
    Set(u8),

    /// Another value for a bit.
    Flip(u32),

    /// So many bytes are gone.
    Remove(usize),
}

impl Change {
    fn make(self, stream: &mut Vec<u8>, at: usize) {
        match self {
            Self::Set(byte) => stream[at] = byte,
            Self::Flip(bit) => stream[at].bitxor_assign(1 << bit),
            Self::Remove(count) => drop(stream.drain(at..stream.len().min(at + count))),
        }
    }
}

fn change() -> impl Strategy<Value = Change> {
    prop_oneof![
        any::<u8>().prop_map(Change::Set),
        (0..8_u32).prop_map(Change::Flip),
        (1..40_usize).prop_map(Change::Remove),
    ]
}

proptest! {
    #[test]
    fn no_damage_makes_the_decoder_panic(
        clip in prop::sample::select(&ALL[..]),
        // Some of them close to the start, where the parameter sets are.
        changes in vec((any::<bool>(), any::<prop::sample::Index>(), change()), 1..5),
    ) {
        let mut stream = clip.1.to_vec();
        for (is_early, at, change) in changes {
            let len = if is_early { 60 } else { stream.len() };
            change.make(&mut stream, at.index(len));
        }
        let most = 1 << 24;
        for shown in decode(&stream, most) {
            let format = shown.picture.format();
            prop_assert!(u64::from(format.width) * u64::from(format.height) <= most);
        }
    }

    #[test]
    fn damage_does_not_reach_the_next_stream(
        broken in prop::sample::select(&ALL[..]),
        at in any::<prop::sample::Index>(),
        change in change(),
        good in prop::sample::select(&ALL[..]),
    ) {
        let mut stream = broken.1.to_vec();
        let len = stream.len();
        change.make(&mut stream, at.index(len));
        let mut decoder = Decoder::new(Sets::new(), 1 << 24);
        decode_with(&mut decoder, &stream);
        let pictures = decode_with(&mut decoder, good.1);
        let sums: Vec<u32> = pictures.iter().map(|shown| checksum(&shown.picture)).collect();
        prop_assert_eq!(sums, good.2);
    }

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
