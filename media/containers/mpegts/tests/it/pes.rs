//! PES headers and payload boundaries, independent of any codec parser.

use media_mpegts::{Continuity, Packet, Pes, PesEnd, PesError, PesEvent, PesHeader, Sequence};
use proptest::prelude::*;

use super::sections::packet;

const PID: u16 = 256;

// FFmpeg's first video and audio headers after copying talk.mp4 to MPEG-TS.
const VIDEO: &[u8] = &[
    0, 0, 1, 0xe0, 0, 0, 0x80, 0xc0, 10, 0x31, 0, 9, 7, 0x4d, 0x11, 0, 7, 0xd8, 0x61,
];
const AUDIO: &[u8] = &[0, 0, 1, 0xc0, 4, 10, 0x80, 0x80, 5, 0x21, 0, 7, 0xf8, 0x4d];

fn timestamp(prefix: u8, time: u64) -> [u8; 5] {
    let mut bits = u64::from(prefix);
    for shift in (0..33).rev() {
        bits = (bits << 1) | ((time >> shift) & 1);
        if shift % 15 == 0 {
            bits = (bits << 1) | 1;
        }
    }
    bits.to_be_bytes()[3..].try_into().unwrap()
}

fn audio(flags: u8, fields: &[u8], size: u16) -> Vec<u8> {
    let length = 3 + u16::try_from(fields.len()).unwrap() + size;
    let mut buffer = vec![0, 0, 1, 0xc0];
    buffer.extend_from_slice(&length.to_be_bytes());
    buffer.extend_from_slice(&[0x84, flags, u8::try_from(fields.len()).unwrap()]);
    buffer.extend_from_slice(fields);
    buffer
}

#[test]
fn stored_timestamps_and_lengths_match_the_wire() {
    let picture = PesHeader::read(VIDEO).unwrap();
    assert_eq!(picture.stream_id(), 0xe0);
    assert_eq!(picture.packet_length(), 0);
    assert_eq!(picture.payload_len(), None);
    assert_eq!(picture.pts(), Some(132_006));
    assert_eq!(picture.dts(), Some(126_000));
    assert_eq!(picture.bytes(), VIDEO);
    let sound = PesHeader::read(AUDIO).unwrap();
    assert_eq!(sound.pts(), Some(130_086));
    assert_eq!(sound.dts(), None);
    assert_eq!(sound.payload_len(), Some(1026));
    let empty = PesHeader::read(&audio(0, &[], 0)).unwrap();
    assert_eq!(empty.payload_len(), Some(0));
    assert!(empty.aligned());
    assert_eq!(empty.pts(), None);
    for n in 0..VIDEO.len() {
        let needed = match n {
            0..6 => 6,
            6..9 => 9,
            _ => VIDEO.len(),
        };
        assert_eq!(PesHeader::read(&VIDEO[..n]), Err(PesError::Need(needed)));
    }
}

#[test]
fn every_header_split_emits_only_the_suffix_as_packet_data() {
    let header = PesHeader::read(VIDEO).unwrap();
    for split in 1..=VIDEO.len() {
        let mut pes = Pes::new(PID).unwrap();
        let a = packet(PID, 15, true, &VIDEO[..split]);
        let tail = [&VIDEO[split..], &[7, 8, 9]].concat();
        let b = packet(PID, 0, false, &tail);
        let mut all: Vec<_> = pes
            .push(&Packet::read(&a).unwrap(), Sequence::First)
            .collect();
        all.extend(pes.push(&Packet::read(&b).unwrap(), Sequence::Next));
        assert_eq!(
            all,
            [
                Ok(PesEvent::Header(header.clone())),
                Ok(PesEvent::Data(&[7, 8, 9]))
            ]
        );
        let Ok(PesEvent::Data(fragment)) = &all[1] else {
            panic!()
        };
        assert_eq!(fragment.as_ptr(), b[185..].as_ptr());
        assert_eq!(pes.finish(), Ok(Some(PesEnd::Input)));
        assert_eq!(pes.finish(), Ok(None));
    }
}

#[test]
fn a_fresh_start_can_follow_an_interruption_in_the_same_packet() {
    let whole = audio(0, &[], 1);
    let current = packet(PID, 7, true, &[whole.as_slice(), &[7]].concat());
    for (split, seq) in [
        (1, Sequence::Next),
        (12, Sequence::Next),
        (
            19,
            Sequence::Gap {
                expected: 1,
                found: 7,
            },
        ),
    ] {
        let mut pes = Pes::new(PID).unwrap();
        let previous = packet(PID, 0, true, &VIDEO[..split]);
        let _ = pes.push(&Packet::read(&previous).unwrap(), Sequence::First);
        assert_eq!(
            pes.push(&Packet::read(&current).unwrap(), seq)
                .collect::<Vec<_>>(),
            [
                Err(PesError::Incomplete),
                Ok(PesEvent::Header(PesHeader::read(&whole).unwrap())),
                Ok(PesEvent::Data(&[7])),
                Ok(PesEvent::End(PesEnd::Length)),
            ]
        );
        assert_eq!(pes.finish(), Ok(None));
    }
    let mut pes = Pes::new(PID).unwrap();
    let first = packet(PID, 0, true, VIDEO);
    let _ = pes.push(&Packet::read(&first).unwrap(), Sequence::First);
    let events: Vec<_> = pes
        .push(&Packet::read(&current).unwrap(), Sequence::Next)
        .collect();
    assert_eq!(events.first(), Some(&Ok(PesEvent::End(PesEnd::Next))));
    assert_eq!(events.len(), 4);
}

#[test]
fn finite_payloads_require_an_exact_length_including_zero() {
    let mut pes = Pes::new(PID).unwrap();
    let start = packet(PID, 3, true, AUDIO);
    let one = packet(PID, 4, true, &audio(0, &[], 0));
    let two = packet(PID, 5, false, &[0xff]);
    let too_many = packet(
        PID,
        6,
        true,
        &[audio(0, &[], 0).as_slice(), &[0xff]].concat(),
    );
    let _ = pes.push(&Packet::read(&start).unwrap(), Sequence::First);
    assert_eq!(pes.finish(), Err(PesError::Incomplete));
    let _ = pes.push(&Packet::read(&start).unwrap(), Sequence::First);
    let events: Vec<_> = pes
        .push(&Packet::read(&one).unwrap(), Sequence::Next)
        .collect();
    assert_eq!(events[0], Err(PesError::Incomplete));
    assert_eq!(events[2], Ok(PesEvent::End(PesEnd::Length)));
    assert_eq!(
        pes.push(&Packet::read(&two).unwrap(), Sequence::Next)
            .collect::<Vec<_>>(),
        [Err(PesError::Excess)]
    );
    assert_eq!(
        pes.push(&Packet::read(&too_many).unwrap(), Sequence::Next)
            .collect::<Vec<_>>(),
        [Err(PesError::Excess)]
    );
    assert_eq!(pes.finish(), Ok(None));
}

#[test]
fn damaged_scrambled_and_unrelated_payloads_do_not_leak_into_data() {
    let mut pes = Pes::new(PID).unwrap();
    let mut encrypted = VIDEO.to_vec();
    encrypted[6] |= 0x20;
    assert_eq!(PesHeader::read(&encrypted).unwrap().scrambling(), 2);
    let mut bytes = packet(PID, 0, true, &encrypted);
    assert_eq!(
        pes.push(&Packet::read(&bytes).unwrap(), Sequence::First)
            .next(),
        Some(Err(PesError::Scrambling))
    );
    bytes[3] |= 0x80;
    assert_eq!(
        pes.push(&Packet::read(&bytes).unwrap(), Sequence::Next)
            .next(),
        Some(Err(PesError::TransportScrambling))
    );
    let partial = packet(PID, 1, true, &VIDEO[..2]);
    let unrelated = packet(300, 2, true, VIDEO);
    let tail = packet(PID, 2, false, &VIDEO[2..]);
    let _ = pes.push(&Packet::read(&partial).unwrap(), Sequence::Next);
    assert_eq!(
        pes.push(&Packet::read(&unrelated).unwrap(), Sequence::First)
            .next(),
        None
    );
    assert_eq!(
        pes.push(&Packet::read(&tail).unwrap(), Sequence::Damaged)
            .next(),
        Some(Err(PesError::Incomplete))
    );
    assert_eq!(
        pes.push(&Packet::read(&tail).unwrap(), Sequence::First)
            .next(),
        None
    );
    assert_eq!(pes.finish(), Ok(None));
    assert!(Pes::new(Packet::PAT).is_err());
    assert!(Pes::new(Packet::NULL).is_err());
}

#[test]
fn header_fields_must_fit_and_have_their_own_markers() {
    for (index, mask, error) in [
        (2, 1, PesError::Prefix),
        (3, 0x40, PesError::StreamId(0xa0)),
        (6, 0x40, PesError::Flags),
        (7, 0x80, PesError::Flags),
        (9, 0x10, PesError::Timestamp),
        (9, 1, PesError::Timestamp),
        (11, 1, PesError::Timestamp),
        (13, 1, PesError::Timestamp),
        (14, 0x20, PesError::Timestamp),
        (14, 1, PesError::Timestamp),
        (16, 1, PesError::Timestamp),
        (18, 1, PesError::Timestamp),
    ] {
        let mut bad = VIDEO.to_vec();
        bad[index] ^= mask;
        assert_eq!(PesHeader::read(&bad), Err(error), "{index}");
    }
    for n in 0..8_u8 {
        let mut bad = AUDIO.to_vec();
        bad[4..6].copy_from_slice(&[0, n]);
        assert_eq!(PesHeader::read(&bad), Err(PesError::Length));
    }
    for (flags, fields, error) in [
        (0x80, &[0x21, 0, 1, 0][..], PesError::Length),
        (0x20, &[0xc4, 0, 4, 0, 6, 0x59], PesError::Clock),
        (0x10, &[0x80, 0, 1], PesError::Rate),
        (0x04, &[0], PesError::Flags),
        (0x01, &[0x8e, 1, 2, 3], PesError::Length),
        (0x01, &[0x0f, 0x82, 1], PesError::Length),
        (0, &[0xff; 33], PesError::Stuffing),
        (0, &[0xfe], PesError::Stuffing),
    ] {
        assert_eq!(PesHeader::read(&audio(flags, fields, 0)), Err(error));
    }
    assert!(PesHeader::read(&audio(0, &[0xff; 32], 0)).is_ok());
}

#[test]
fn optional_fields_and_stuffing_are_kept_in_the_header() {
    let mut fields = vec![0xc4, 0, 4, 0, 4, 1, 0x80, 0, 3, 0, 0x80, 0x42, 0x55, 0xbf];
    fields.extend_from_slice(&[0x42; 16]);
    fields.extend_from_slice(&[0x80, 0x80, 0x40, 0, 0x86, 0xfe]);
    fields.extend_from_slice(&timestamp(15, 1));
    fields.extend_from_slice(&[0xff; 32]);
    let header = audio(0x3f, &fields, 2);
    let with_data = [header.as_slice(), &[1, 2]].concat();
    let parsed = PesHeader::read(&with_data).unwrap();
    assert_eq!(parsed.bytes(), header);
    assert_eq!(parsed.payload_len(), Some(2));
    assert_eq!(parsed.pts(), None);
    for n in 0..fields.len() - 32 {
        assert!(
            PesHeader::read(&audio(0x3f, &fields[..n], 2)).is_err(),
            "{n}"
        );
    }
}

proptest! {
    #[test]
    fn any_timestamps_survive_in_decode_order(pts in 0..PesHeader::PERIOD, dts in 0..PesHeader::PERIOD) {
        let mut header = VIDEO.to_vec();
        header[9..14].copy_from_slice(&timestamp(3,pts));
        header[14..19].copy_from_slice(&timestamp(1,dts));
        let parsed = PesHeader::read(&header).unwrap();
        prop_assert_eq!((parsed.pts(),parsed.dts()),(Some(pts),Some(dts)));
    }

    #[test]
    fn any_packet_size_preserves_the_finite_payload(data in proptest::collection::vec(any::<u8>(),0..4000), size in 1..=184_usize) {
        let header = audio(0x80,&timestamp(2,PesHeader::PERIOD-1),u16::try_from(data.len()).unwrap());
        let bytes = [header.as_slice(),&data].concat();
        let mut history = Continuity::default();
        let mut pes = Pes::new(PID).unwrap();
        let mut found = Vec::new();
        let mut headers = 0;
        let mut ends = 0;
        for (index,part) in bytes.chunks(size).enumerate() {
            let wire = packet(PID,u8::try_from(index%16).unwrap(),index==0,part);
            let received = Packet::read(&wire).unwrap();
            for event in pes.push(&received,history.check(&received)) {
                match event.unwrap() {
                    PesEvent::Header(h) => {
                        prop_assert_eq!(h.bytes(),header.as_slice());
                        headers += 1;
                    }
                    PesEvent::Data(fragment) => found.extend_from_slice(fragment),
                    PesEvent::End(PesEnd::Length) => ends += 1,
                    PesEvent::End(_) => panic!(),
                }
            }
            prop_assert_eq!(pes.push(&received,history.check(&received)).next(),None);
        }
        prop_assert_eq!(found,data);
        prop_assert_eq!((headers,ends),(1,1));
        prop_assert_eq!(pes.finish(),Ok(None));
    }
}

#[test]
fn maximum_header_one_byte_at_a_time_with_an_adaptation_only_packet() {
    // Opaque pack bytes and the maximum allowed header stuffing.
    let mut fields = vec![0x4e, 221];
    fields.extend_from_slice(&[0xaa; 221]);
    fields.extend_from_slice(&[0xff; 32]);
    let header = audio(1, &fields, 0);
    assert_eq!(header.len(), PesHeader::MAX_SIZE);
    let mut pes = Pes::new(PID).unwrap();
    let mut history = Continuity::default();
    let mut emitted = 0;
    for (n, byte) in header.iter().enumerate() {
        let cc = u8::try_from(n % 16).unwrap();
        let bytes = packet(PID, cc, n == 0, &[*byte]);
        let incoming = Packet::read(&bytes).unwrap();
        for result in pes.push(&incoming, history.check(&incoming)) {
            assert_eq!(n, header.len() - 1);
            match emitted {
                0 => assert_eq!(
                    result,
                    Ok(PesEvent::Header(PesHeader::read(&header).unwrap()))
                ),
                1 => assert_eq!(result, Ok(PesEvent::End(PesEnd::Length))),
                _ => panic!(),
            }
            emitted += 1;
        }
        let mut clock_only = super::data(PID, cc);
        clock_only[3..6].copy_from_slice(&[0x20 | cc, 183, 0]);
        let incoming = Packet::read(&clock_only).unwrap();
        assert_eq!(pes.push(&incoming, history.check(&incoming)).next(), None);
    }
    assert_eq!(emitted, 2);
}

#[test]
fn reset_and_loss_discard_a_partial_header_and_a_partial_picture() {
    let mut pes = Pes::new(PID).unwrap();
    let following = packet(PID, 3, false, &[42, 24]);
    for head in [&VIDEO[..6], VIDEO] {
        let first = packet(PID, 1, true, head);
        let _ = pes.push(&Packet::read(&first).unwrap(), Sequence::First);
        pes.reset();
        assert_eq!(
            pes.push(&Packet::read(&following).unwrap(), Sequence::Next)
                .next(),
            None
        );
        let _ = pes.push(&Packet::read(&first).unwrap(), Sequence::First);
        assert_eq!(
            pes.push(
                &Packet::read(&following).unwrap(),
                Sequence::Gap {
                    expected: 2,
                    found: 3
                }
            )
            .next(),
            Some(Err(PesError::Incomplete))
        );
        assert_eq!(pes.finish(), Ok(None));
    }
}

#[test]
fn a_payload_free_start_cannot_finish_unbounded_video() {
    let mut pes = Pes::new(PID).unwrap();
    let mut history = Continuity::default();
    let head = packet(PID, 7, true, &[VIDEO, &[9, 8, 7]].concat());
    let first = Packet::read(&head).unwrap();
    assert_eq!(pes.push(&first, history.check(&first)).count(), 2);
    let mut empty = super::data(PID, 7);
    empty[1] |= 0x40;
    empty[3..6].copy_from_slice(&[0x27, 183, 0]);
    let invalid = Packet::read(&empty).unwrap();
    assert_eq!(
        pes.push(&invalid, history.check(&invalid))
            .collect::<Vec<_>>(),
        [Err(PesError::Incomplete), Err(PesError::EmptyStart)]
    );
    assert_eq!(pes.finish(), Ok(None));
}

#[test]
fn a_stream_id_extension_requires_the_extended_stream_id() {
    for id in 0..=0x7f {
        let header = audio(1, &[0x0f, 0x81, id], 1);
        assert_eq!(PesHeader::read(&header), Err(PesError::Flags));
    }
}
