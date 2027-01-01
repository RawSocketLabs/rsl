//! Exercise directory changes independently of packet counter checks.

use media_mpegts::{Change, Packet, Program, Programs, SectionError, Sequence};
use proptest::prelude::*;

use super::sections::{PAT, PMT, finish, packet};

const PID: u16 = 4096;

fn directory(ts: u16, version: u8, section: u8, last: u8, entries: &[(u16, u16)]) -> Vec<u8> {
    let mut bytes = vec![0, 0, 0];
    bytes.extend_from_slice(&ts.to_be_bytes());
    bytes.extend_from_slice(&[0xc1 | (version << 1), section, last]);
    for &(number, pid) in entries {
        bytes.extend_from_slice(&number.to_be_bytes());
        bytes.extend_from_slice(&(0xe000 | pid).to_be_bytes());
    }
    finish(bytes)
}

fn map(number: u16, version: u8, empty: bool) -> Vec<u8> {
    let mut bytes = PMT[..if empty { 12 } else { 28 }].to_vec();
    bytes[3..5].copy_from_slice(&number.to_be_bytes());
    bytes[5] = 0xc1 | (version << 1);
    if empty {
        bytes[8..10].fill(0xff);
    }
    finish(bytes)
}

fn announced(section: &[u8]) -> Vec<u8> {
    let mut body = section[..section.len() - 4].to_vec();
    body[5] &= !1;
    finish(body)
}

type Update = Result<Change, SectionError>;

fn feed(programs: &mut Programs, pid: u16, section: &[u8]) -> Vec<Update> {
    let raw = packet(pid, 0, true, &[&[0][..], section].concat());
    programs.push(&Packet::read(&raw).unwrap(), Sequence::Next)
}

fn active() -> Programs {
    let mut programs = Programs::default();
    assert_eq!(feed(&mut programs, 0, PAT), [Ok(Change::Association)]);
    assert_eq!(
        feed(&mut programs, PID, PMT),
        [Ok(Change::Map(Program {
            number: 1,
            pid: PID
        }))]
    );
    programs
}

#[test]
fn out_of_order_announcements_and_repeats_cannot_replace_a_complete_table() {
    let mut programs = active();
    let next = directory(1, 1, 0, 1, &[(0, 16), (1, PID)]);
    let last = directory(1, 1, 1, 1, &[(2, PID)]);
    assert_eq!(feed(&mut programs, 0, &announced(&next)), []);
    for _ in 0..3 {
        assert_eq!(feed(&mut programs, 0, &last), []);
        assert_eq!(feed(&mut programs, 0, PAT), []);
        assert_eq!(feed(&mut programs, PID, PMT), []);
        assert_eq!(programs.map_pid(2), None);
        assert_eq!(programs.network_pid(), None);
    }
    assert_eq!(feed(&mut programs, 0, &next), [Ok(Change::Association)]);
    assert_eq!(programs.network_pid(), Some(16));
    assert_eq!(programs.map_pid(0), None);
    assert_eq!(
        programs.entries().map(|p| p.number).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(programs.associations()[0].bytes(), next);
    assert_eq!(programs.associations()[1].bytes(), last);
    assert_eq!(programs.map(1).unwrap().bytes(), PMT);
    assert_eq!(programs.map(2), None);
    assert!(!programs.all_mapped());
    assert_eq!(
        feed(&mut programs, PID, &map(2, 31, false)),
        [Ok(Change::Map(Program {
            number: 2,
            pid: PID
        }))]
    );
    assert!(programs.all_mapped());
    assert_eq!(
        feed(&mut programs, PID, &map(3, 0, false)),
        [Err(SectionError::Unannounced(3))]
    );
    assert_eq!(programs.finish(), []);
}

#[test]
fn network_information_alone_is_not_a_mapped_program() {
    let mut programs = Programs::default();
    let network = directory(1, 0, 0, 0, &[(0, 16)]);
    assert_eq!(feed(&mut programs, 0, &network), [Ok(Change::Association)]);
    assert!(!programs.all_mapped());
}

#[test]
fn version_wrap_and_an_empty_map_invalidate_old_streams_immediately() {
    let mut programs = active();
    let empty = map(1, 31, true);
    assert_eq!(feed(&mut programs, PID, &announced(&empty)), []);
    assert_eq!(programs.map(1).unwrap().streams().count(), 2);
    let event = Ok(Change::Map(Program {
        number: 1,
        pid: PID,
    }));
    assert_eq!(feed(&mut programs, PID, &empty), [event]);
    assert_eq!(programs.map(1).unwrap().streams().count(), 0);
    assert_eq!(
        feed(&mut programs, PID, &map(1, 31, false)),
        [Err(SectionError::Conflict)]
    );
    assert_eq!(feed(&mut programs, PID, PMT), [event]);
    assert_eq!(programs.map(1).unwrap().streams().count(), 2);
    let both = [empty.as_slice(), PMT].concat();
    assert_eq!(feed(&mut programs, PID, &both), [event, event]);
    assert_eq!(programs.map(1).unwrap().bytes(), PMT);
}

#[test]
fn a_new_transport_or_moved_assignment_cannot_inherit_an_old_map() {
    let mut programs = active();
    let effect = [Ok(Change::Association)];
    assert_eq!(
        feed(&mut programs, 0, &directory(2, 0, 0, 0, &[(1, PID)])),
        effect
    );
    assert_eq!(programs.map(1), None);
    assert_eq!(feed(&mut programs, PID, PMT).len(), 1);
    assert_eq!(
        feed(
            &mut programs,
            0,
            &directory(2, 1, 0, 0, &[(1, 150), (2, PID)])
        ),
        effect
    );
    assert_eq!(programs.map(1), None);
    assert_eq!(
        feed(&mut programs, PID, PMT),
        [Err(SectionError::Unannounced(1))]
    );
    assert_eq!(feed(&mut programs, 150, PMT).len(), 1);
    assert_eq!(
        feed(&mut programs, 0, &directory(2, 2, 0, 0, &[(2, PID)])),
        effect
    );
    assert_eq!(feed(&mut programs, 150, PMT), []);
    assert_eq!(
        feed(
            &mut programs,
            0,
            &directory(2, 3, 0, 0, &[(1, 150), (2, PID)])
        ),
        effect
    );
    assert_eq!(programs.map(1), None);
}

#[test]
fn partial_maps_cannot_cross_transports_or_retired_pids() {
    let head = packet(PID, 4, true, &[&[0][..], &PMT[..12]].concat());
    let last = packet(PID, 5, false, &PMT[12..]);
    let mut programs = Programs::default();
    assert_eq!(feed(&mut programs, 0, PAT).len(), 1);
    assert_eq!(
        programs.push(&Packet::read(&head).unwrap(), Sequence::Next),
        []
    );
    assert_eq!(
        feed(&mut programs, 0, &directory(2, 0, 0, 0, &[(1, PID)])).len(),
        1
    );
    assert_eq!(
        programs.push(&Packet::read(&last).unwrap(), Sequence::Next),
        []
    );
    assert_eq!(programs.map(1), None);
    assert_eq!(
        programs.push(&Packet::read(&head).unwrap(), Sequence::Next),
        []
    );
    assert_eq!(
        feed(
            &mut programs,
            0,
            &directory(2, 1, 0, 0, &[(1, PID), (2, 300)])
        )
        .len(),
        1
    );
    assert_eq!(
        programs
            .push(&Packet::read(&last).unwrap(), Sequence::Next)
            .len(),
        1
    );
    assert_eq!(programs.map(1).unwrap().bytes(), PMT);
}

#[test]
fn rejected_candidates_preserve_active_state_and_incomplete_input_is_reported() {
    let mut programs = active();
    let first = directory(1, 1, 0, 1, &[(0, 16), (1, PID)]);
    for bad in [
        directory(1, 1, 1, 2, &[]),
        directory(1, 1, 0, 1, &[(0, 17)]),
    ] {
        assert_eq!(feed(&mut programs, 0, &first), []);
        assert_eq!(feed(&mut programs, 0, &bad), [Err(SectionError::Conflict)]);
    }
    assert_eq!(
        feed(&mut programs, 0, &directory(1, 0, 0, 0, &[])),
        [Err(SectionError::Conflict)]
    );
    for number in [0, 1] {
        assert_eq!(feed(&mut programs, 0, &first), []);
        let repeated = directory(1, 1, 1, 1, &[(number, 16)]);
        assert_eq!(
            feed(&mut programs, 0, &repeated),
            [Err(SectionError::RepeatedProgram(number))]
        );
    }
    assert_eq!(feed(&mut programs, 0, &first), []);
    assert_eq!(feed(&mut programs, PID, &PMT[..10]), []);
    assert_eq!(
        programs.finish(),
        [
            (0, SectionError::Incomplete),
            (PID, SectionError::Incomplete)
        ]
    );
    assert_eq!(programs.finish(), []);
    assert_eq!(programs.map(1).unwrap().bytes(), PMT);
}

#[test]
fn a_conflicting_final_entry_discards_all_256_candidate_sections() {
    let mut programs = active();
    for index in 0..255 {
        let part = directory(1, 1, index, 255, &[(u16::from(index) + 1, PID)]);
        assert_eq!(feed(&mut programs, 0, &part), []);
        assert_eq!(feed(&mut programs, 0, &part), []);
    }
    let repeated = directory(1, 1, 255, 255, &[(1, PID)]);
    assert_eq!(
        feed(&mut programs, 0, &repeated),
        [Err(SectionError::RepeatedProgram(1))]
    );
    assert_eq!(feed(&mut programs, 0, &repeated), []);
    assert_eq!(programs.entries().count(), 1);
    assert_eq!(programs.finish(), [(0, SectionError::Incomplete)]);
}

proptest! {
    #[test]
    fn any_change_keeps_only_continuous_assignments(
        changes in proptest::collection::vec((1_u16..4,any::<bool>(),100_u16..104),1..64)
    ) {
        let mut programs = Programs::default();
        let mut previous = None;
        for (index,(ts,listed,pid)) in changes.into_iter().enumerate() {
            let version = u8::try_from(index%32).unwrap();
            let entries = [(7,pid)];
            let next = directory(ts,version,0,0,if listed {&entries} else {&[]});
            prop_assert_eq!(feed(&mut programs,0,&next),[Ok(Change::Association)]);
            prop_assert_eq!(programs.map(7).is_some(),listed && previous == Some((ts,pid)));
            let _ = feed(&mut programs,pid,&map(7,version,false));
            prop_assert_eq!(programs.map(7).is_some(),listed);
            previous = listed.then_some((ts,pid));
        }
    }
}

#[test]
fn a_counter_jump_can_separate_two_complete_sections_of_one_version() {
    let mut programs = Programs::default();
    let first = directory(1, 7, 0, 1, &[(1, PID)]);
    let next = directory(1, 7, 1, 1, &[(2, PID)]);
    assert_eq!(feed(&mut programs, 0, &first), []);
    let packet = packet(0, 9, true, &[&[0][..], &next].concat());
    assert_eq!(
        programs.push(
            &Packet::read(&packet).unwrap(),
            Sequence::Discontinuity { counter_jump: true }
        ),
        [Ok(Change::Association)]
    );
    assert_eq!(programs.entries().count(), 2);
    assert_eq!(programs.finish(), []);
}

#[test]
fn adding_a_program_on_a_shared_pid_preserves_a_partial_map_for_the_old_program() {
    for split in 1..PMT.len() {
        let mut programs = Programs::default();
        assert_eq!(feed(&mut programs, 0, PAT).len(), 1);
        assert_eq!(feed(&mut programs, PID, &PMT[..split]), []);
        let shared = directory(1, 1, 0, 0, &[(1, PID), (2, PID)]);
        assert_eq!(feed(&mut programs, 0, &shared).len(), 1);
        let end = packet(PID, 1, false, &PMT[split..]);
        assert_eq!(
            programs.push(&Packet::read(&end).unwrap(), Sequence::Next),
            [Ok(Change::Map(Program {
                number: 1,
                pid: PID
            }))]
        );
        assert_eq!(programs.map(1).unwrap().bytes(), PMT);
        assert_eq!(programs.finish(), []);
    }
}

#[test]
fn a_reassigned_program_cannot_inherit_partial_bytes_even_before_the_number_is_known() {
    let mut programs = Programs::default();
    let both = [(1, PID), (2, PID)];
    assert_eq!(
        feed(&mut programs, 0, &directory(1, 1, 0, 0, &both)).len(),
        1
    );
    assert_eq!(feed(&mut programs, PID, &PMT[..2]), []);
    assert_eq!(
        feed(&mut programs, 0, &directory(1, 2, 0, 0, &[(2, PID)])).len(),
        1
    );
    assert_eq!(
        feed(&mut programs, 0, &directory(1, 3, 0, 0, &both)).len(),
        1
    );
    let body = [&[30][..], &PMT[2..], &map(2, 0, false)].concat();
    let end = packet(PID, 1, true, &body);
    assert_eq!(
        programs.push(&Packet::read(&end).unwrap(), Sequence::Next),
        [
            Err(SectionError::Unannounced(1)),
            Ok(Change::Map(Program {
                number: 2,
                pid: PID
            }))
        ]
    );
    assert_eq!(programs.map(1), None);
    assert!(programs.map(2).is_some());
    assert_eq!(feed(&mut programs, PID, PMT).len(), 1);
}

#[test]
fn observers_see_every_version_even_in_a_single_packet() {
    let mut history = media_mpegts::Continuity::default();
    let mut programs = Programs::default();
    let new = directory(2, 1, 0, 0, &[(1, PID)]);
    let mut seen = Vec::new();
    let mut sizes = Vec::new();
    let first = map(1, 1, true);
    let last = map(1, 2, false);
    for bytes in [
        packet(0, 0, true, &[&[0][..], PAT, &new, PAT].concat()),
        packet(PID, 0, true, &[&[0][..], PMT, &first, &last].concat()),
    ] {
        let packet = Packet::read(&bytes).unwrap();
        let sequence = history.check(&packet);
        history.update_programs(
            &mut programs,
            &packet,
            sequence,
            |current, event| match event.unwrap() {
                Change::Association => seen.push(current.associations()[0].transport_stream_id()),
                Change::Map(entry) => {
                    sizes.push(current.map(entry.number).unwrap().streams().count());
                }
                _ => panic!(),
            },
        );
    }
    assert_eq!(seen, [1, 2, 1]);
    assert_eq!(sizes, [2, 0, 2]);
}

#[test]
fn a_shared_map_pid_keeps_history_only_while_an_assignment_continues() {
    let mut history = media_mpegts::Continuity::default();
    let mut programs = Programs::default();
    let a = directory(1, 1, 0, 0, &[(1, PID), (2, PID)]);
    let b = directory(1, 2, 0, 0, &[(3, PID)]);
    let mut seen = Vec::new();
    for (bytes, expected) in [
        (
            packet(0, 0, true, &[&[0][..], PAT].concat()),
            Sequence::First,
        ),
        (
            packet(PID, 2, true, &[&[0][..], &PMT[..9]].concat()),
            Sequence::First,
        ),
        (packet(0, 1, true, &[&[0][..], &a].concat()), Sequence::Next),
        (packet(PID, 3, false, &PMT[9..]), Sequence::Next),
        (packet(0, 2, true, &[&[0][..], &b].concat()), Sequence::Next),
        (
            packet(PID, 3, true, &[&[0][..], &map(3, 0, false)].concat()),
            Sequence::First,
        ),
    ] {
        let packet = Packet::read(&bytes).unwrap();
        let sequence = history.check(&packet);
        assert_eq!(sequence, expected);
        history.update_programs(&mut programs, &packet, sequence, |_, event| {
            if let Change::Map(entry) = event.unwrap() {
                seen.push(entry.number);
            }
        });
    }
    assert_eq!(seen, [1, 3]);
}

#[test]
fn switching_away_and_back_in_one_packet_still_starts_new_map_history() {
    let mut history = media_mpegts::Continuity::default();
    let mut programs = Programs::default();
    let other = directory(2, 0, 0, 0, &[(1, PID)]);
    let same = packet(PID, 0, true, &[&[0][..], PMT].concat());
    for bytes in [
        packet(0, 0, true, &[&[0][..], PAT].concat()),
        same,
        packet(0, 1, true, &[&[0][..], &other, PAT].concat()),
        same,
    ] {
        let packet = Packet::read(&bytes).unwrap();
        let sequence = history.check(&packet);
        if packet.pid() == PID {
            assert_eq!(sequence, Sequence::First);
        }
        history.update_programs(&mut programs, &packet, sequence, |_, event| {
            event.unwrap();
        });
    }
    assert!(programs.all_mapped());
}

#[test]
fn a_repeat_on_a_shared_pid_only_supplies_the_returning_program() {
    let both = [(1, PID), (2, PID)];
    let start = directory(1, 0, 0, 0, &both);
    let left = directory(1, 1, 0, 0, &[(2, PID)]);
    let back = directory(1, 2, 0, 0, &both);
    let again = map(1, 1, false);
    for split in 1..=again.len() {
        let mut history = media_mpegts::Continuity::default();
        let mut programs = Programs::default();
        let mut seen = Vec::new();
        let one = map(1, 0, true);
        let two = map(2, 0, false);
        let next = map(2, 1, true);
        let body = [&[0][..], &one, &two, &next, &again[..split]].concat();
        let repeated = packet(PID, 4, true, &body);
        let mut packets = vec![
            packet(0, 0, true, &[&[0][..], &start].concat()),
            repeated,
            packet(0, 1, true, &[&[0][..], &left, &back].concat()),
            repeated,
        ];
        if split < again.len() {
            packets.push(packet(PID, 5, false, &again[split..]));
        }
        for (i, bytes) in packets.iter().enumerate() {
            let packet = Packet::read(bytes).unwrap();
            let sequence = history.check(&packet);
            if i == 3 {
                assert_eq!(sequence, Sequence::Duplicate);
            }
            history.update_programs(&mut programs, &packet, sequence, |current, event| {
                if let Change::Map(entry) = event.unwrap() {
                    seen.push((entry.number, current.map(entry.number).unwrap().version()));
                }
            });
        }
        let mut expected = vec![(1, 0), (2, 0), (2, 1)];
        if split == again.len() {
            expected.push((1, 1));
        }
        expected.extend([(1, 0), (1, 1)]);
        assert_eq!(seen, expected, "split {split}");
        assert!(programs.all_mapped());
        assert_eq!(programs.finish(), []);
    }
}
