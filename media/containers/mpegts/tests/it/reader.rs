//! The transport reader must make the same decisions in a large window,
//! in the exact requested slices and when reading a pipe forward.

use media_mpegts::{
    Error, Packet, Programs, ReadError, Reader, SectionError, Sections, Sequence, Step,
};
use proptest::prelude::*;

use super::data;
use super::sections::{PAT, PMT, packet};

#[derive(Clone, Copy, Debug)]
enum Input {
    /// Give all available bytes every time.
    Whole,

    /// Hand over exactly the requested range.
    Exact,

    /// Read this many bytes ahead, retaining any overlap.
    Pipe(usize),
}

fn walk(bytes: &[u8], mode: Input) -> Vec<Result<Step<'_>, ReadError>> {
    let mut reader = Reader::new(bytes.len() as u64);
    let mut window = match mode {
        Input::Whole => 0..bytes.len(),
        _ => 0..0,
    };
    let mut events = Vec::new();
    for _ in 0..=(bytes.len() / 188 + 1) * 3 {
        match reader.read(window.start as u64, &bytes[window.clone()]) {
            Ok(Step::Need(wanted)) => {
                let from = usize::try_from(wanted.start).unwrap();
                let to = usize::try_from(wanted.end).unwrap();
                assert!(from < to && to <= bytes.len() && to - from <= Reader::MOST);
                assert_eq!(from, events.len() * Packet::SIZE);
                match mode {
                    Input::Whole => panic!("already supplied {wanted:?}"),
                    Input::Exact => window = from..to,
                    Input::Pipe(ahead) => {
                        assert!(window.start <= from && from <= window.end);
                        assert!(window.end < to);
                        window = from..bytes.len().min(to + ahead);
                    }
                }
            }
            ending @ (Ok(Step::Done) | Err(_)) => {
                assert_eq!(reader.read(0, &[]), ending);
                events.push(ending);
                return events;
            }
            event => events.push(event),
        }
    }
    panic!("stalled")
}

#[test]
fn windows_never_need_the_whole_stream() {
    let wire = [
        packet(0, 7, true, &[&[0][..], PAT].concat()),
        packet(0x1000, 12, true, &[&[0][..], PMT].concat()),
        data(256, 15),
        data(256, 15),
        data(256, 0),
        data(257, 1),
    ]
    .concat();
    let complete = walk(&wire, Input::Whole);
    assert_eq!(complete, walk(&wire, Input::Exact));
    for ahead in [0, 1, 75, 187, 188, 189, 399] {
        assert_eq!(complete, walk(&wire, Input::Pipe(ahead)));
    }
    let mut programs = Programs::default();
    assert!(!programs.all_mapped());
    let mut sequences = Vec::new();
    for event in complete {
        if let Step::Packet {
            at,
            packet,
            sequence,
        } = event.unwrap()
        {
            assert_eq!(at, sequences.len() as u64 * 188);
            assert_eq!(
                packet.bytes().as_ptr(),
                wire[usize::try_from(at).unwrap()..].as_ptr()
            );
            for result in programs.push(&packet, sequence) {
                result.unwrap();
            }
            assert_eq!(programs.all_mapped(), at >= 188);
            sequences.push(sequence);
        }
    }
    assert_eq!(
        sequences,
        [
            Sequence::First,
            Sequence::First,
            Sequence::First,
            Sequence::Duplicate,
            Sequence::Next,
            Sequence::First
        ]
    );
}

#[test]
fn partial_windows_and_changed_lengths_respect_the_declared_size() {
    let mut reader = Reader::new(191);
    let wire = [data(0, 1), data(256, 2)].concat();
    assert_eq!(reader.read(u64::MAX, &wire), Ok(Step::Need(0..188)));
    assert_eq!(reader.read(0, &wire[..187]), Ok(Step::Need(0..188)));
    assert!(matches!(
        reader.read(0, &wire),
        Ok(Step::Packet { at: 0, .. })
    ));
    let failed = ReadError {
        at: 188,
        reason: Error::Size(3),
    };
    assert_eq!(reader.read(0, &wire), Err(failed));
    assert_eq!(reader.read(188, &wire), Err(failed));
    assert_eq!(Reader::new(0).read(0, &wire), Ok(Step::Done));
    assert_eq!(Reader::new(u64::MAX).read(1, &wire), Ok(Step::Need(0..188)));
    assert!(
        wire.iter()
            .enumerate()
            .all(|(n, _)| Reader::may_start_with(&wire[..n]))
    );
    let mut bad = wire;
    bad[188] = 0;
    assert!(!Reader::may_start_with(&bad));
}

#[test]
fn malformed_packet_resets_only_its_own_pid() {
    let mut bad = data(257, 3);
    bad[3] = 0;
    let wire = [data(256, 0), data(257, 2), bad, data(256, 1), data(257, 4)].concat();
    let steps = walk(&wire, Input::Pipe(1));
    assert_eq!(
        steps[2],
        Ok(Step::Skipped {
            at: 376,
            pid: Some(257),
            reason: Error::Control
        })
    );
    assert!(matches!(
        steps[3],
        Ok(Step::Packet {
            sequence: Sequence::Next,
            ..
        })
    ));
    assert!(matches!(
        steps[4],
        Ok(Step::Packet {
            sequence: Sequence::First,
            ..
        })
    ));
}

#[test]
fn unknown_loss_invalidates_even_a_flagged_continuation() {
    let head = packet(0, 2, true, &[&[0][..], &PAT[..8]].concat());
    let mut damaged = data(257, 5);
    damaged[0] = 0;
    let mut tail = packet(0, 3, false, &PAT[8..]);
    tail[5] = 0x80;
    let good = packet(0, 4, true, &[&[0][..], PAT].concat());
    let wire = [head, damaged, tail, good].concat();
    let steps = walk(&wire, Input::Whole);
    assert_eq!(steps, walk(&wire, Input::Pipe(0)));
    assert_eq!(steps, walk(&wire, Input::Exact));
    assert_eq!(
        steps[1],
        Ok(Step::Skipped {
            at: 188,
            pid: None,
            reason: Error::Sync(0)
        })
    );
    assert!(matches!(
        steps[2],
        Ok(Step::Packet {
            sequence: Sequence::First,
            ..
        })
    ));
    let mut assembler = Sections::default();
    let mut events = Vec::new();
    for step in steps {
        if let Step::Packet {
            packet, sequence, ..
        } = step.unwrap()
        {
            events.extend(assembler.push(&packet, sequence));
        }
    }
    assert_eq!(
        events,
        [
            Err(SectionError::Incomplete),
            media_mpegts::Section::read(PAT)
        ]
    );
}

#[test]
fn no_search_inside_a_payload_after_loss_of_alignment() {
    let mut damaged = data(257, 5);
    damaged[0] = 1;
    damaged[1] = 0x47;
    let bytes = [data(0, 0), damaged, damaged, data(0, 1)].concat();
    for mode in [Input::Whole, Input::Exact, Input::Pipe(23)] {
        let steps = walk(&bytes, mode);
        assert_eq!(steps.len(), 2);
        assert_eq!(
            steps[1],
            Err(ReadError {
                at: 188,
                reason: Error::Sync(1)
            })
        );
    }
}

proptest! {
    #[test]
    fn any_forward_window_matches_the_whole_file(
        packets in proptest::collection::vec(any::<[u8;188]>(),0..25),
        suffix in proptest::collection::vec(any::<u8>(),0..188),
        ahead in 0_usize..512
    ) {
        let mut bytes = Vec::new();
        for mut packet in packets {
            if packet[0] > 14 {packet[0] = 0x47;}
            bytes.extend_from_slice(&packet);
        }
        bytes.extend_from_slice(&suffix);
        let whole = walk(&bytes,Input::Whole);
        prop_assert_eq!(&whole,&walk(&bytes,Input::Exact));
        prop_assert_eq!(&whole,&walk(&bytes,Input::Pipe(ahead)));
    }
}

#[test]
fn a_partial_last_packet_cannot_confirm_alignment() {
    let mut bytes = [data(0, 1), data(0, 2)].concat();
    bytes[0] = 0;
    for mode in [Input::Whole, Input::Exact, Input::Pipe(0)] {
        assert_eq!(
            walk(&bytes[..375], mode),
            [Err(ReadError {
                at: 0,
                reason: Error::Sync(0)
            })]
        );
        let steps = walk(&bytes, mode);
        assert!(matches!(
            steps[..],
            [
                Ok(Step::Skipped { at: 0, .. }),
                Ok(Step::Packet { at: 188, .. }),
                Ok(Step::Done)
            ]
        ));
    }
}

#[test]
fn updating_the_directory_keeps_its_own_counter_and_unrelated_pids() {
    let pat = packet(0, 7, true, &[&[0][..], PAT].concat());
    let map = packet(0x1000, 12, true, &[&[0][..], PMT].concat());
    let bytes = [data(256, 0), map, pat, pat, map, data(256, 2)].concat();
    let mut reader = Reader::new(bytes.len() as u64);
    let mut programs = Programs::default();
    for expected in [
        Sequence::First,
        Sequence::First,
        Sequence::First,
        Sequence::Duplicate,
        Sequence::First,
        Sequence::Gap {
            expected: 1,
            found: 2,
        },
    ] {
        let Ok(Step::Packet {
            packet, sequence, ..
        }) = reader.read(0, &bytes)
        else {
            panic!()
        };
        assert_eq!(sequence, expected);
        reader.update_programs(&mut programs, &packet, sequence, |_, event| {
            event.unwrap();
        });
    }
    assert!(programs.all_mapped());
    assert_eq!(reader.read(0, &bytes), Ok(Step::Done));
}
