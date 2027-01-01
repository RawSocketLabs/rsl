//! Transport packets assembled independently of the reader.

mod mux;
mod pes;
mod programs;
mod reader;
mod sections;

use media_mpegts::{ClockReference, Continuity, Error, Packet, Sequence};
use proptest::prelude::*;

type Bytes = [u8; Packet::SIZE];

/// A payload-only packet. Header flags are set separately by each test.
fn data(pid: u16, counter: u8) -> Bytes {
    let mut bytes = [0xff; Packet::SIZE];
    bytes[0] = 0x47;
    bytes[1..3].copy_from_slice(&pid.to_be_bytes());
    bytes[3] = 0x10 | counter;
    bytes
}

/// An adaptation field that ends exactly before the payload.
fn adapted(fields: &[u8]) -> Bytes {
    let mut bytes = data(257, 15);
    bytes[3] |= 0x20;
    bytes[4] = u8::try_from(fields.len()).unwrap();
    bytes[5..5 + fields.len()].copy_from_slice(fields);
    bytes
}

#[test]
fn original_packet_and_all_header_flags_are_accessible() {
    let mut bytes = data(0x1a02, 9);
    bytes[1] |= 0xe0;
    bytes[3] |= 0xc0;
    bytes[4] = 1;
    let packet = Packet::read(&bytes).unwrap();
    assert_eq!(packet.bytes(), &bytes);
    assert!(packet.damaged() && packet.starts_unit() && packet.priority());
    assert_eq!(packet.pid(), 0x1a02);
    assert_eq!(packet.scrambling(), 3);
    assert_eq!(packet.counter(), 9);
    assert!(packet.adaptation().is_none());
    assert_eq!(packet.payload_offset(), 4);
    assert_eq!(packet.payload(), &bytes[4..]);
    assert!(core::ptr::eq(
        packet.payload().as_ptr(),
        bytes[4..].as_ptr()
    ));
}

#[test]
fn field_control_and_size_have_to_agree() {
    let mut bytes = data(0, 1);
    for n in 0..188 {
        assert_eq!(Packet::read(&bytes[..n]), Err(Error::Size(n)));
    }
    assert_eq!(Packet::read(&[0; 189]), Err(Error::Size(189)));
    assert_eq!(Packet::read(&[0; 188]), Err(Error::Sync(0)));
    bytes[3] = 0;
    assert_eq!(Packet::read(&bytes), Err(Error::Control));

    for length in 0..=u8::MAX {
        bytes[4] = length;
        bytes[5] = 0;
        bytes[3] = 0x20;
        if length == 183 {
            let packet = Packet::read(&bytes).unwrap();
            assert_eq!(packet.payload_offset(), 188);
            assert_eq!(packet.payload(), &[] as &[u8]);
        } else {
            assert_eq!(Packet::read(&bytes), Err(Error::AdaptationLength));
        }
        bytes[3] = 0x30;
        if length <= 182 {
            let packet = Packet::read(&bytes).unwrap();
            assert_eq!(packet.payload().len(), 183 - usize::from(length));
            let field = packet.adaptation().unwrap();
            assert_eq!(field.flags, (length > 0).then_some(0));
            assert_eq!(field.stuffing, usize::from(length.saturating_sub(1)));
        } else {
            assert_eq!(Packet::read(&bytes), Err(Error::AdaptationLength));
        }
    }
}

#[test]
fn both_clock_parts_and_variable_fields_stay_inside_the_adaptation_field() {
    let fields = [
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x2b, // Maximum PCR.
        0, 0, 0, 1, 0x7e, 1, // OPCR base 2 plus one tick.
        0xfe, 3, 0, 1, 2, 2, 0x1f, 0xff, 0xff, 0xff,
    ];
    let bytes = adapted(&fields);
    let packet = Packet::read(&bytes).unwrap();
    let field = packet.adaptation().unwrap();
    assert!(field.discontinuity() && field.random_access() && field.priority());
    let pcr = field.pcr.unwrap();
    assert_eq!(pcr.base(), (1 << 33) - 1);
    assert_eq!(pcr.extension(), 299);
    assert_eq!(pcr.ticks(), ClockReference::PERIOD - 1);
    assert_eq!(field.opcr.unwrap().ticks(), 601);
    assert_eq!(field.splice_countdown, Some(-2));
    assert_eq!(field.private_data, Some(&[0, 1, 2][..]));
    assert_eq!(field.extension, Some(&[0x1f, 0xff][..]));
    assert_eq!(field.stuffing, 2);
    assert_eq!(packet.payload_offset(), 5 + fields.len());

    // A full packet remains available after every truncated field. The
    // missing bytes must never be taken from the payload.
    for n in 1..fields.len() - 2 {
        let short = adapted(&fields[..n]);
        assert_eq!(Packet::read(&short), Err(Error::ShortAdaptation), "{n}");
    }
    assert_eq!(Packet::read(&adapted(&[2, 0])), Err(Error::AdaptationFlags));
    assert_eq!(
        Packet::read(&adapted(&[8, 0, 0, 0, 0, 0x7e, 0])),
        Err(Error::AdaptationFlags)
    );
    assert_eq!(
        Packet::read(&adapted(&[16, 0, 0, 0, 0, 0x7c, 0])),
        Err(Error::Reserved)
    );
    assert_eq!(Packet::read(&adapted(&[0, 3])), Err(Error::Stuffing));
}

#[test]
fn null_packets_only_have_a_clear_payload() {
    for bit in [0x40, 0x80, 0xc0, 0x20] {
        let mut null = data(Packet::NULL, 15);
        null[3] |= bit;
        null[4] = 0;
        assert_eq!(Packet::read(&null), Err(Error::NullHeader));
    }
    let mut null = data(Packet::NULL, 1);
    null[1] |= 0x40;
    assert_eq!(Packet::read(&null), Err(Error::NullHeader));
}

#[test]
fn extension_lengths_bound_the_timing_fields_and_descriptors() {
    // Splice countdown, LTW, rate, splice timestamp, two descriptors.
    let extension = [
        0xef, 0, 0, 0xc0, 0, 1, 1, 2, 3, 4, 5, 0x82, 1, 3, 0x90, 2, 5, 6,
    ];
    let mut fields = vec![5, 0, 0];
    for n in 0..=extension.len() {
        fields[2] = u8::try_from(n).unwrap();
        fields.truncate(3);
        fields.extend_from_slice(&extension[..n]);
        let bytes = adapted(&fields);
        let packet = Packet::read(&bytes);
        if matches!(n, 14 | 18) {
            assert_eq!(
                packet.unwrap().adaptation().unwrap().extension,
                Some(&extension[..n])
            );
        } else {
            assert_eq!(packet, Err(Error::ShortAdaptation), "{n}");
        }
    }
    fields[11] &= !1;
    assert_eq!(Packet::read(&adapted(&fields)), Err(Error::SpliceMarker));
    assert_eq!(
        Packet::read(&adapted(&[1, 6, 0x3f, 1, 0, 1, 0, 1])),
        Err(Error::AdaptationFlags)
    );
    assert_eq!(
        Packet::read(&adapted(&[1, 2, 0x1f, 0])),
        Err(Error::Reserved)
    );
    assert_eq!(
        Packet::read(&adapted(&[1, 4, 0x5f, 0x80, 0, 0])),
        Err(Error::Reserved)
    );
}

#[test]
fn a_valid_time_window_requires_a_positive_rate() {
    let packet = |fields: &[u8]| Packet::read(&adapted(fields)).map(|_| ());
    assert_eq!(
        packet(&[1, 6, 0xdf, 0x80, 1, 0xc0, 0, 0]),
        Err(Error::ZeroRate)
    );
    assert_eq!(packet(&[1, 6, 0xdf, 0x80, 1, 0xc0, 0, 1]), Ok(()));
    assert_eq!(packet(&[1, 6, 0xdf, 0, 1, 0xc0, 0, 0]), Ok(()));
    assert_eq!(packet(&[1, 4, 0x5f, 0xc0, 0, 0]), Ok(()));
}

#[test]
fn a_splice_point_requires_a_payload() {
    let mut bytes = adapted(&[4, 0]);
    assert!(Packet::read(&bytes).is_ok());
    bytes[3..5].copy_from_slice(&[0x2f, 183]);
    assert_eq!(Packet::read(&bytes), Err(Error::EmptySplice));
    bytes[6] = 1;
    assert!(Packet::read(&bytes).is_ok());
}

#[test]
fn only_one_counter_jump_per_discontinuity_state() {
    let mut history = Continuity::default();
    let mut step = |cc: u8, flag| {
        let mut bytes = adapted(&[flag]);
        bytes[3] = 0x30 | cc;
        history.check(&Packet::read(&bytes).unwrap())
    };
    assert_eq!(step(0, 0), Sequence::First);
    assert_eq!(
        step(5, 0x80),
        Sequence::Discontinuity { counter_jump: true }
    );
    assert_eq!(
        step(10, 0x80),
        Sequence::Gap {
            expected: 6,
            found: 10
        }
    );
    assert_eq!(step(11, 0), Sequence::Next);
    assert_eq!(
        step(12, 0x80),
        Sequence::Discontinuity {
            counter_jump: false
        }
    );
    assert_eq!(
        step(1, 0x80),
        Sequence::Discontinuity { counter_jump: true }
    );
    assert_eq!(step(1, 0x80), Sequence::Duplicate);
    assert_eq!(
        step(8, 0x80),
        Sequence::Gap {
            expected: 2,
            found: 8
        }
    );
}

#[test]
fn one_copy_can_repeat_with_a_different_clock() {
    let mut history = Continuity::default();
    let mut bytes = adapted(&[0x10, 0, 0, 0, 1, 0x7e, 0]);
    let next =
        |history: &mut Continuity, bytes: &Bytes| history.check(&Packet::read(bytes).unwrap());
    assert_eq!(next(&mut history, &bytes), Sequence::First);
    bytes[11] = 100;
    assert_eq!(next(&mut history, &bytes), Sequence::Duplicate);
    bytes[11] = 200;
    assert_eq!(
        next(&mut history, &bytes),
        Sequence::Gap {
            expected: 0,
            found: 15
        }
    );
    bytes[3] = 0x30;
    assert_eq!(next(&mut history, &bytes), Sequence::Next);
    bytes[12] = 1;
    assert_eq!(
        next(&mut history, &bytes),
        Sequence::Gap {
            expected: 1,
            found: 0
        }
    );
    bytes[3] = 0x31;
    assert_eq!(next(&mut history, &bytes), Sequence::Next);
    bytes[5] |= 0x80;
    bytes[3] = 0x3b;
    assert_eq!(
        next(&mut history, &bytes),
        Sequence::Discontinuity { counter_jump: true }
    );
    assert_eq!(next(&mut history, &bytes), Sequence::Duplicate);
}

#[test]
fn counters_are_per_pid_and_adaptation_alone_never_increments_them() {
    let mut history = Continuity::default();
    let mut next = |bytes: Bytes| history.check(&Packet::read(&bytes).unwrap());
    assert_eq!(next(data(0, 7)), Sequence::First);
    assert_eq!(next(data(257, 15)), Sequence::First);
    assert_eq!(next(data(Packet::NULL, 9)), Sequence::Null);
    let mut alone = data(257, 0);
    alone[3..6].copy_from_slice(&[0x2f, 183, 0]);
    assert_eq!(next(alone), Sequence::Next);
    assert_eq!(next(alone), Sequence::Next);
    alone[3] = 0x20;
    assert_eq!(
        next(alone),
        Sequence::Gap {
            expected: 15,
            found: 0
        }
    );
    assert_eq!(next(data(257, 1)), Sequence::Next);
    let mut bad = data(257, 2);
    bad[1] |= 0x80;
    assert_eq!(next(bad), Sequence::Damaged);
    assert_eq!(next(data(257, 9)), Sequence::First);
    assert_eq!(next(data(0, 8)), Sequence::Next);
    history.reset();
    assert_eq!(
        history.check(&Packet::read(&data(0, 8)).unwrap()),
        Sequence::First
    );
}

proptest! {
    #[test]
    fn any_clock_base_and_extension(base in 0_u64..(1<<33), extension in 0_u16..512) {
        let raw = (base << 15) | (0x3f << 9) | u64::from(extension);
        let mut bytes = adapted(&[0x10,0,0,0,0,0,0]);
        bytes[6..12].copy_from_slice(&raw.to_be_bytes()[2..]);
        let parsed = Packet::read(&bytes);
        if extension < 300 {
            let ticks = parsed.unwrap().adaptation().unwrap().pcr.unwrap().ticks();
            prop_assert_eq!(ticks, base * 300 + u64::from(extension));
        } else {
            prop_assert_eq!(parsed, Err(Error::ClockExtension(extension)));
        }
    }

    #[test]
    fn any_aligned_header_preserves_the_wire_bytes(mut bytes in any::<Bytes>()) {
        bytes[0] = 0x47;
        if let Ok(packet) = Packet::read(&bytes) {
            prop_assert_eq!(packet.bytes(), &bytes);
            prop_assert_eq!(packet.pid(), u16::from_be_bytes([bytes[1], bytes[2]]) & 0x1fff);
            prop_assert_eq!(packet.counter(), bytes[3] & 15);
            prop_assert_eq!(packet.payload().is_empty(), bytes[3] & 0x10 == 0);
            prop_assert_eq!(packet.payload_offset() + packet.payload().len(), 188);
        }
    }
}
