//! Feed the writer through the independent section, continuity and PES readers.

use media_mpegts::{
    AvcAccessUnit, AvcMuxer, Continuity, MuxError, Packet, Pes, PesEnd, PesEvent, PesHeader,
    Programs, Sequence,
};
use proptest::prelude::*;

const PREFIX: &[u8] = b"\0\0\0\x01\x09\xf0\0\0\0\x01\x65\x88";

fn picture(dts: u64) -> AvcAccessUnit<'static> {
    AvcAccessUnit {
        bytes: PREFIX,
        dts,
        pts: dts,
        random_access: true,
    }
}

#[test]
fn one_picture_has_complete_tables_and_two_clock_references() {
    let mut mux = AvcMuxer::new([66, 0xc0, 30]);
    let mut packets = mux
        .packets(picture(AvcMuxer::LEAD))
        .unwrap()
        .collect::<Vec<_>>();
    packets.push(mux.finish().unwrap());
    assert_eq!(packets.len(), 4);
    let mut programs = Programs::default();
    let mut counters = Continuity::default();
    let mut clocks = Vec::new();
    for (i, bytes) in packets.iter().enumerate() {
        let packet = Packet::read(bytes).unwrap();
        let sequence = counters.check(&packet);
        assert_eq!(
            sequence,
            if i == 3 {
                Sequence::Next
            } else {
                Sequence::First
            }
        );
        counters.update_programs(&mut programs, &packet, sequence, |_, event| {
            event.unwrap();
        });
        if let Some(field) = packet.adaptation() {
            let clock = field.pcr.unwrap();
            assert_eq!(clock.extension(), 0);
            clocks.push(clock.base());
            assert_eq!(packet.counter(), 0);
            assert_eq!(field.random_access(), i == 2);
            assert_eq!(packet.starts_unit(), i == 2);
            assert_eq!(packet.payload().is_empty(), i == 3);
        }
    }
    assert_eq!(clocks, [0, 9_000]);
    assert!(programs.all_mapped());
    assert_eq!(programs.map_pid(1), Some(AvcMuxer::MAP_PID));
    let map = programs.map(1).unwrap();
    let stream = map.streams().next().unwrap();
    assert_eq!(map.pcr_pid(), Some(AvcMuxer::VIDEO_PID));
    assert_eq!(
        (stream.pid, stream.stream_type),
        (AvcMuxer::VIDEO_PID, 0x1b)
    );
    assert_eq!(
        stream
            .descriptors
            .map(|d| (d.tag, d.data))
            .collect::<Vec<_>>(),
        [(0x28, &[66, 0xc0, 30, 0xbf][..]), (0x2a, &[0x7e, 0x3f])]
    );
    assert_eq!(programs.finish(), []);
}

fn roundtrip(bytes: &[u8], dts: u64, offset: u64) {
    let mut mux = AvcMuxer::new([66, 0xc0, 30]);
    let mut counters = Continuity::default();
    let mut pes = Pes::new(AvcMuxer::VIDEO_PID).unwrap();
    let pts = dts + offset;
    let unit = AvcAccessUnit {
        bytes,
        pts,
        ..picture(dts)
    };
    let mut packets = mux.packets(unit).unwrap();
    let mut count = packets.len();
    let mut seen = Vec::new();
    let mut headers = 0;
    let mut complete = false;
    let length = u16::try_from(bytes.len() + if offset == 0 { 8 } else { 13 }).unwrap_or(0);
    while let Some(packet) = packets.next() {
        count -= 1;
        assert_eq!(packets.len(), count);
        let packet = Packet::read(&packet).unwrap();
        let sequence = counters.check(&packet);
        assert!(matches!(sequence, Sequence::First | Sequence::Next));
        for event in pes.push(&packet, sequence) {
            match event.unwrap() {
                PesEvent::Header(header) => {
                    headers += 1;
                    assert!(header.aligned());
                    assert_eq!(header.packet_length(), length);
                    assert_eq!(header.pts(), Some(pts % PesHeader::PERIOD));
                    assert_eq!(
                        header.dts(),
                        (pts != dts).then_some(dts % PesHeader::PERIOD)
                    );
                }
                PesEvent::Data(data) => seen.extend_from_slice(data),
                PesEvent::End(PesEnd::Length) => complete = true,
                PesEvent::End(_) => panic!("unexpected boundary"),
            }
        }
    }
    assert_eq!(count, 0);
    assert_eq!(headers, 1);
    assert_eq!(complete, length != 0);
    assert_eq!(
        pes.finish().unwrap(),
        (length == 0).then_some(PesEnd::Input)
    );
    assert_eq!(seen, bytes);
    mux.finish().unwrap();
}

#[test]
fn all_stuffing_sizes_and_the_limit_of_a_finite_pes() {
    for extra in (0..400).chain(65_504..65_536) {
        let data = [PREFIX, &vec![0xff; extra]].concat();
        for offset in [0, 6_006] {
            roundtrip(&data, PesHeader::PERIOD - 1, offset);
        }
    }
    roundtrip(PREFIX, u64::MAX, 0);
}

proptest! {
    #[test]
    fn every_timestamp_bit_and_arbitrary_payloads(
        payload in proptest::collection::vec(any::<u8>(), 0..2_000),
        dts in AvcMuxer::LEAD..u64::MAX-PesHeader::PERIOD,
        offset in 0..PesHeader::PERIOD/2,
    ) {
        roundtrip(&[PREFIX, &payload].concat(), dts, offset);
    }
}

#[test]
fn sparse_pictures_reordering_and_clock_wrap_keep_counters_and_cadence() {
    let mut mux = AvcMuxer::new([66, 0xc0, 30]);
    let mut history = Continuity::default();
    let mut dts = PesHeader::PERIOD - 3_003;
    let mut clocks = Vec::new();
    let mut tables = Vec::new();
    let mut starts = Vec::new();
    for i in 0..90 {
        let key = i % 4 == 0;
        let unit = AvcAccessUnit {
            pts: if key { dts + 6_006 } else { dts },
            random_access: key,
            ..picture(dts)
        };
        let mut order = Vec::new();
        for bytes in mux.packets(unit).unwrap() {
            let packet = Packet::read(&bytes).unwrap();
            assert!(matches!(
                history.check(&packet),
                Sequence::First | Sequence::Next
            ));
            if packet.pid() == Packet::PAT {
                tables.push(i);
            }
            if let Some(field) = packet.adaptation() {
                clocks.push(field.pcr.unwrap().base());
                if packet.starts_unit() {
                    assert_eq!(field.random_access(), key);
                    starts.push(i);
                }
            }
            order.push(packet.pid());
        }
        if key {
            assert!(order.ends_with(&[0, AvcMuxer::MAP_PID, AvcMuxer::VIDEO_PID]));
        }
        dts += [3_003, 9_001, 18_000, 63_000][i % 4];
    }
    assert_eq!(starts.len(), 90);
    assert!(tables.len() > 32);
    assert!(clocks.windows(2).any(|pair| pair[1] < pair[0]));
    for pair in clocks.windows(2) {
        let diff = (pair[1] + PesHeader::PERIOD - pair[0]) % PesHeader::PERIOD;
        assert!((3_003..=9_000).contains(&diff));
    }
}

#[test]
fn reject_before_output_and_never_resume_after_a_partial_picture() {
    let start = AvcMuxer::LEAD;
    assert_eq!(AvcMuxer::new([66, 0xc0, 30]).finish(), Err(MuxError::Start));
    let mut mux = AvcMuxer::new([66, 0xc0, 30]);
    let first = picture(start);
    for (unit, fault) in [
        (
            AvcAccessUnit {
                random_access: false,
                ..first
            },
            MuxError::Start,
        ),
        (picture(start - 1), MuxError::Lead),
        (
            AvcAccessUnit {
                pts: start - 1,
                ..first
            },
            MuxError::Presentation,
        ),
        (
            AvcAccessUnit {
                pts: start + PesHeader::PERIOD / 2,
                ..first
            },
            MuxError::Presentation,
        ),
        (
            AvcAccessUnit {
                bytes: b"",
                ..first
            },
            MuxError::Delimiter,
        ),
        (
            AvcAccessUnit {
                bytes: &PREFIX[..6],
                ..first
            },
            MuxError::Delimiter,
        ),
        (
            AvcAccessUnit {
                bytes: &PREFIX[6..],
                ..first
            },
            MuxError::Delimiter,
        ),
    ] {
        assert_eq!(mux.packets(unit).unwrap_err(), fault);
    }
    assert_eq!(mux.packets(first).unwrap().count(), 3);
    for dts in [start, start + AvcMuxer::MAX_INTERVAL + 1, u64::MAX] {
        assert_eq!(mux.packets(picture(dts)).unwrap_err(), MuxError::Interval);
    }
    assert!(mux.packets(picture(start + 1)).unwrap().next().is_some());
    assert_eq!(
        mux.packets(picture(start + 2)).unwrap_err(),
        MuxError::Incomplete
    );
    assert_eq!(mux.finish(), Err(MuxError::Incomplete));
}

#[test]
fn segment_start_follows_any_extra_clock_packets() {
    let mut mux = AvcMuxer::new([66, 0xc0, 30]);
    let start = AvcMuxer::LEAD;
    for (offset, key, leading) in [
        (0, true, Some(0)),
        (3000, false, None),
        (25_500, true, Some(2)),
        (88_500, false, Some(6)),
    ] {
        let unit = AvcAccessUnit {
            random_access: key,
            ..picture(start + offset)
        };
        let mut packets = mux.packets(unit).unwrap();
        assert_eq!(packets.packets_before_pat(), leading);
        if let Some(count) = leading {
            for before in (1..=count).rev() {
                assert_eq!(packets.packets_before_pat(), Some(before));
                let bytes = packets.next().unwrap();
                let packet = Packet::read(&bytes).unwrap();
                assert_eq!(packet.pid(), AvcMuxer::VIDEO_PID);
                assert_eq!(packet.payload(), []);
            }
            assert_eq!(packets.packets_before_pat(), Some(0));
            let pat = packets.next().unwrap();
            assert_eq!(Packet::read(&pat).unwrap().pid(), Packet::PAT);
            assert_eq!(packets.packets_before_pat(), None);
            let map = packets.next().unwrap();
            assert_eq!(Packet::read(&map).unwrap().pid(), AvcMuxer::MAP_PID);
        }
        assert_eq!(packets.packets_before_pat(), None);
        assert_eq!(packets.by_ref().count(), 1);
        assert_eq!(packets.packets_before_pat(), None);
    }
}
