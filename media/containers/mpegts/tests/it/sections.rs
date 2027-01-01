//! Check complete sections against real CRCs, and break them at arbitrary bytes.

use media_mpegts::{
    Continuity, Descriptor, Packet, Program, Section, SectionError, Sections, Sequence,
};
use proptest::prelude::*;

use super::{Bytes, data};

// The first PAT and PMT after FFmpeg copied talk.mp4 to an MPEG transport stream.
pub(super) const PAT: &[u8] = &[
    0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0, 0x2a, 0xb1, 4, 0xb2,
];
pub(super) const PMT: &[u8] = &[
    2, 0xb0, 29, 0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0, 0x1b, 0xe1, 0, 0xf0, 0, 0x0f, 0xe1, 1, 0xf0,
    6, 10, 4, b'e', b'n', b'g', 0, 0x8d, 0x82, 0x9a, 7,
];

/// Append the CRC one bit at a time, independently of the lookup table.
pub(super) fn finish(mut bytes: Vec<u8>) -> Vec<u8> {
    let length = u16::try_from(bytes.len() + 1).unwrap();
    bytes[1..3].copy_from_slice(&(0xb000 | length).to_be_bytes());
    let mut crc = u32::MAX;
    for &byte in &bytes {
        for shift in (0..8).rev() {
            let next = (crc >> 31) ^ u32::from((byte >> shift) & 1);
            crc <<= 1;
            if next != 0 {
                crc ^= 0x04c1_1db7;
            }
        }
    }
    bytes.extend_from_slice(&crc.to_be_bytes());
    bytes
}

fn pat(count: u16) -> Vec<u8> {
    let mut table = vec![0, 0, 0, 0x2a, 3, 0xfe, 2, 3];
    for n in 0..count {
        table.extend_from_slice(&n.to_be_bytes());
        table.extend_from_slice(&(0xe010 + n).to_be_bytes());
    }
    finish(table)
}

/// The adaptation field makes the given bytes the exact payload.
pub(super) fn packet(pid: u16, cc: u8, starts: bool, body: &[u8]) -> Bytes {
    assert!((1..=184).contains(&body.len()));
    let mut bytes = data(pid, cc);
    if starts {
        bytes[1] |= 0x40;
    }
    if body.len() < 184 {
        bytes[3] |= 0x20;
        bytes[4] = u8::try_from(183 - body.len()).unwrap();
        bytes[5] = 0;
    }
    bytes[188 - body.len()..].copy_from_slice(body);
    bytes
}

#[test]
fn program_clock_streams_and_unknown_descriptors_are_lossless() {
    let Section::Association(table) = Section::read(PAT).unwrap() else {
        panic!()
    };
    assert_eq!(table.bytes(), PAT);
    assert_eq!(table.transport_stream_id(), 1);
    assert!(table.current());
    assert_eq!((table.version(), table.number(), table.last()), (0, 0, 0));
    assert_eq!(
        table.entries().collect::<Vec<_>>(),
        [Program {
            number: 1,
            pid: 0x1000
        }]
    );

    let Section::Map(map) = Section::read(PMT).unwrap() else {
        panic!()
    };
    assert_eq!(map.bytes(), PMT);
    assert_eq!((map.program_number(), map.pcr_pid()), (1, Some(0x100)));
    assert_eq!(map.version(), 0);
    assert!(map.current());
    assert!(map.descriptors().next().is_none());
    let mut streams = map.streams();
    let video = streams.next().unwrap();
    assert_eq!((video.stream_type, video.pid), (0x1b, 0x100));
    let mut audio = streams.next().unwrap();
    assert_eq!((audio.stream_type, audio.pid), (0x0f, 0x101));
    assert_eq!(audio.descriptors.bytes(), b"\x0a\x04eng\0");
    assert_eq!(
        audio.descriptors.next(),
        Some(Descriptor {
            tag: 10,
            data: b"eng\0"
        })
    );
    assert_eq!(audio.descriptors.next(), None);
    assert!(streams.next().is_none());

    let private = finish(vec![
        2, 0, 0, 0, 9, 0xfe, 0, 0, 0xff, 0xff, 0xf0, 4, 0x90, 2, 0, 0xff, 0x81, 0xe0, 19, 0xf0, 0,
    ]);
    let Section::Map(map) = Section::read(&private).unwrap() else {
        panic!()
    };
    assert_eq!(map.pcr_pid(), None);
    assert!(!map.current());
    assert_eq!(
        map.descriptors().next(),
        Some(Descriptor {
            tag: 0x90,
            data: &[0, 255]
        })
    );
    assert_eq!(map.streams().next().unwrap().stream_type, 0x81);
}

#[test]
fn a_network_entry_and_the_largest_association_section() {
    let raw = pat(253);
    assert_eq!(raw.len(), 1024);
    let Section::Association(table) = Section::read(&raw).unwrap() else {
        panic!()
    };
    assert_eq!(table.transport_stream_id(), 0x2a03);
    assert!(!table.current());
    assert_eq!((table.version(), table.number(), table.last()), (31, 2, 3));
    assert_eq!(table.entries().len(), 253);
    assert!(table.entries().next().unwrap().is_network());
    assert_eq!(
        table.entries().last(),
        Some(Program {
            number: 252,
            pid: 268
        })
    );
    assert_eq!(Section::read(&pat(254)), Err(SectionError::Length));
}

#[test]
fn a_good_crc_cannot_hide_a_bad_length_pid_or_number() {
    for input in [PAT, PMT] {
        for n in 0..input.len() {
            assert!(Section::read(&input[..n]).is_err());
        }
        let mut bad = input.to_vec();
        bad[4] ^= 1;
        assert_eq!(Section::read(&bad), Err(SectionError::Checksum));
        assert_eq!(
            Section::read(&[input, &[0xff]].concat()),
            Err(SectionError::Length)
        );
    }
    for (wire, index, byte, reason) in [
        (PAT, 6, 2, SectionError::Number),
        (PAT, 10, 0xe0, SectionError::Pid(0)),
        (PMT, 4, 0, SectionError::Number),
        (PMT, 7, 1, SectionError::Number),
        (PMT, 9, 2, SectionError::Pid(2)),
        (PMT, 11, 1, SectionError::Descriptor),
        (PMT, 14, 0, SectionError::Pid(0)),
        (PMT, 20, 0xf4, SectionError::Syntax),
        (PMT, 21, 7, SectionError::Length),
        (PMT, 23, 5, SectionError::Descriptor),
    ] {
        let mut part = wire[..wire.len() - 4].to_vec();
        part[index] = byte;
        if reason == SectionError::Pid(2) {
            part[8] = 0xe0;
        }
        if index == 14 {
            part[13] = 0xe0;
        }
        assert_eq!(Section::read(&finish(part)), Err(reason), "{index}");
    }
    let mut odd = PAT[..12].to_vec();
    odd.push(42);
    assert_eq!(Section::read(&finish(odd)), Err(SectionError::Length));
}

#[test]
fn a_pointer_can_finish_a_section_and_start_several_more() {
    let next = pat(3);
    for split in 1..PAT.len() {
        let mut sections = Sections::new(0).unwrap();
        let first = packet(0, 7, true, &[&[0][..], &PAT[..split]].concat());
        assert_eq!(
            sections.push(&Packet::read(&first).unwrap(), Sequence::First),
            []
        );
        let pointer = u8::try_from(PAT.len() - split).unwrap();
        let tail = [&[pointer][..], &PAT[split..], &next, PAT, &[0xff; 4]].concat();
        let last = packet(0, 8, true, &tail);
        assert_eq!(
            sections.push(&Packet::read(&last).unwrap(), Sequence::Next),
            [Section::read(PAT), Section::read(&next), Section::read(PAT)]
        );
        assert_eq!(sections.finish(), Ok(()));
    }
}

#[test]
fn restart_on_a_known_boundary_even_after_data_loss() {
    let mut reader = Sections::new(0).unwrap();
    let mut step = |body: &[u8], seq| {
        let bytes = packet(0, 0, true, body);
        reader.push(&Packet::read(&bytes).unwrap(), seq)
    };
    let first = [&[0][..], &PAT[..8]].concat();
    let end = [&[8][..], &PAT[8..], PAT].concat();
    assert_eq!(step(&first, Sequence::First), []);
    assert_eq!(step(&first, Sequence::Duplicate), []);
    assert_eq!(
        step(
            &end,
            Sequence::Gap {
                expected: 1,
                found: 2
            }
        ),
        [Err(SectionError::Incomplete), Section::read(PAT)]
    );
    assert_eq!(
        step(&[1, 0xff], Sequence::Next),
        [Err(SectionError::Pointer)]
    );
    assert_eq!(
        step(&[0, 0xff], Sequence::Next),
        [Err(SectionError::Pointer)]
    );
    assert_eq!(step(&first, Sequence::Next), []);
    assert_eq!(
        step(
            &end,
            Sequence::Discontinuity {
                counter_jump: false
            }
        ),
        [Section::read(PAT), Section::read(PAT)]
    );
    assert_eq!(step(&first, Sequence::Next), []);
    assert_eq!(reader.finish(), Err(SectionError::Incomplete));
    assert_eq!(reader.finish(), Ok(()));
}

#[test]
fn section_failures_do_not_consume_the_next_section() {
    let mut reader = Sections::new(0x1000).unwrap();
    let mut bad = PMT.to_vec();
    bad[4] ^= 1;
    let payload = [&[0][..], &bad, PAT, PMT, &[0xff, 1]].concat();
    let bytes = packet(0x1000, 15, true, &payload);
    assert_eq!(
        reader.push(&Packet::read(&bytes).unwrap(), Sequence::First),
        [
            Err(SectionError::Checksum),
            Err(SectionError::Table(0)),
            Section::read(PMT),
            Err(SectionError::Stuffing)
        ]
    );
    assert!(Sections::new(1).is_err());
    assert!(Sections::new(Packet::NULL).is_err());
}

proptest! {
    #[test]
    fn any_packet_split_preserves_the_association(count in 0_u16..=253, lengths in proptest::collection::vec(1_usize..=184,1..32)) {
        let section = pat(count);
        let data = [&[0][..],&section].concat();
        let mut bytes = &data[..];
        let mut reader = Sections::new(0).unwrap();
        let mut history = Continuity::default();
        let mut all = Vec::new();
        let mut first = true;
        let mut cc = 14;
        for &len in lengths.iter().cycle() {
            let size = len.max(if first {2} else {1}).min(bytes.len());
            let wire = packet(0,cc,first,&bytes[..size]);
            let incoming = Packet::read(&wire).unwrap();
            all.extend(reader.push(&incoming,history.check(&incoming)));
            all.extend(reader.push(&incoming,history.check(&incoming)));
            cc = (cc + 1) & 15;
            bytes = &bytes[size..];
            first = false;
            if bytes.is_empty() {break;}
        }
        prop_assert_eq!(reader.finish(),Ok(()));
        prop_assert_eq!(all,[Section::read(&section)]);
    }

    #[test]
    fn any_program_map_body_is_bounded(body in proptest::collection::vec(any::<u8>(), 0..=991), framed: bool) {
        let mut prefix = if framed { PMT[..17].to_vec() } else { PMT[..8].to_vec() };
        if framed {
            prefix.extend_from_slice(&[0x81,0xe1,1]);
            let length = u16::try_from(body.len()).unwrap();
            prefix.extend_from_slice(&(0xf000 | length).to_be_bytes());
        }
        prefix.extend_from_slice(&body);
        let bytes = finish(prefix);
        if let Ok(Section::Map(map)) = Section::read(&bytes) {
            let program_size: usize = map.descriptors().map(|d| d.data.len()+2).sum();
            let stream_size: usize = map.streams().map(|s| 5 + s.descriptors.map(|d| d.data.len()+2).sum::<usize>()).sum();
            prop_assert_eq!(map.bytes(),bytes.as_slice());
            prop_assert_eq!(program_size+stream_size+16,bytes.len());
        }
    }
}

#[test]
fn incomplete_tables_never_bridge_scrambling_or_transport_errors() {
    let head = packet(0, 0, true, &[&[0][..], &PAT[..9]].concat());
    let tail = packet(0, 1, false, &PAT[9..]);
    for (mask, reason) in [
        (0x80, SectionError::Incomplete),
        (0, SectionError::Scrambled),
    ] {
        let mut assembler = Sections::new(0).unwrap();
        assert_eq!(
            assembler.push(&Packet::read(&head).unwrap(), Sequence::First),
            []
        );
        let mut broken = tail;
        broken[1] |= mask;
        if mask == 0 {
            broken[3] |= 0x80;
        }
        let seq = if mask == 0 {
            Sequence::Next
        } else {
            Sequence::Damaged
        };
        assert_eq!(
            assembler.push(&Packet::read(&broken).unwrap(), seq),
            [Err(reason)]
        );
        assert_eq!(
            assembler.push(&Packet::read(&tail).unwrap(), Sequence::Next),
            []
        );
        assert_eq!(assembler.finish(), Ok(()));
    }
}

#[test]
fn a_bad_header_waits_for_a_pointer_instead_of_guessing() {
    let mut assembler = Sections::new(0).unwrap();
    let damaged = packet(0, 1, true, &[0, 0, 0xb3, 0xfe]);
    let middle = packet(0, 2, false, PAT);
    let restart = packet(0, 3, true, &[&[2, 1, 0][..], PAT].concat());
    assert_eq!(
        assembler.push(&Packet::read(&damaged).unwrap(), Sequence::First),
        [Err(SectionError::Length)]
    );
    assert_eq!(
        assembler.push(&Packet::read(&middle).unwrap(), Sequence::Next),
        []
    );
    assert_eq!(
        assembler.push(&Packet::read(&restart).unwrap(), Sequence::Next),
        [Section::read(PAT)]
    );
    assert_eq!(
        assembler.push(&Packet::read(&middle).unwrap(), Sequence::Next),
        [Err(SectionError::Pointer)]
    );
}

#[test]
fn a_program_number_including_zero_can_appear_only_once() {
    for number in [0, 1, 0xffff_u16] {
        let mut body = PAT[..8].to_vec();
        for pid in [0xf000, 0xf001_u16] {
            body.extend_from_slice(&number.to_be_bytes());
            body.extend_from_slice(&pid.to_be_bytes());
        }
        assert_eq!(
            Section::read(&finish(body)),
            Err(SectionError::RepeatedProgram(number))
        );
    }
}

#[test]
fn only_an_untimed_map_can_omit_the_clock() {
    let mut body = PMT[..28].to_vec();
    body[8..10].fill(0xff);
    assert_eq!(
        Section::read(&finish(body.clone())),
        Err(SectionError::MissingClock)
    );
    body[12] = 0x06;
    assert_eq!(
        Section::read(&finish(body.clone())),
        Err(SectionError::MissingClock)
    );
    body.truncate(12);
    assert!(Section::read(&finish(body)).is_ok());
}

#[test]
fn private_sections_can_share_a_map_pid_even_across_packet_boundaries() {
    let short = vec![0x80, 0x30, 1, 0xaa];
    let long = finish(vec![0xfe, 0, 0, 0, 9, 0xc1, 0, 0, 99]);
    let mut largest = vec![0x44; 4096];
    largest[..3].copy_from_slice(&[0x40, 0x7f, 0xfd]);
    for private in [short, long, largest] {
        let data = [&[0][..], private.as_slice(), PMT].concat();
        for limit in [2, 3, 17, 184] {
            let mut sections = Sections::new(0x1000).unwrap();
            let mut all = Vec::new();
            let mut at = 0;
            let mut cc = 0;
            while at < data.len() {
                let start = at == 0 || at == private.len() + 1;
                let size = if at == 0 && limit == 184 && data.len() <= 184 {
                    data.len()
                } else if at <= private.len() {
                    (private.len() + 1 - at).min(limit)
                } else {
                    data.len() - at
                };
                let mut payload = data[at..at + size].to_vec();
                if start && at != 0 {
                    payload.insert(0, 0);
                }
                let bytes = packet(0x1000, cc, start, &payload);
                let sequence = if at == 0 {
                    Sequence::First
                } else {
                    Sequence::Next
                };
                all.extend(sections.push(&Packet::read(&bytes).unwrap(), sequence));
                cc = (cc + 1) & 15;
                at += size;
            }
            assert_eq!(
                all,
                [
                    Ok(Section::Private(private.clone().into_boxed_slice())),
                    Section::read(PMT)
                ]
            );
            assert_eq!(sections.finish(), Ok(()));
        }
    }
    let mut broken = finish(vec![0x44, 0, 0, 0, 1, 0xc1, 0, 0]);
    broken[4] ^= 1;
    assert_eq!(Section::read(&broken), Err(SectionError::Checksum));
    assert_eq!(
        Section::read(&[0x80, 0x3f, 0xfe]),
        Err(SectionError::Length)
    );
}
