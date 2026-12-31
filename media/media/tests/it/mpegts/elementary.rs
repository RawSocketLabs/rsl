//! Exact extraction across packet boundaries and program changes.

use std::fs;
use std::io::{self, Write};

use media::media_mpegts::{Error as PacketError, PesError, SectionError};
use media::{Action, ElementaryPlan, ErrorKind, MpegTsFault, Refusal, Source};

use super::{Bytes, Clip, Folder, directory, directory_version, map, null, table, video};

/// Use adaptation stuffing so every payload byte is significant.
fn packet(pid: u16, counter: u8, start: bool, data: &[u8]) -> Bytes {
    let [hi, lo] = pid.to_be_bytes();
    let mut bytes = [0xff; 188];
    bytes[..4].copy_from_slice(&[0x47, hi | (u8::from(start) << 6), lo, 0x30 | counter]);
    let adaptation = 183 - data.len();
    bytes[4] = u8::try_from(adaptation).unwrap();
    bytes[5] = 0;
    bytes[5 + adaptation..].copy_from_slice(data);
    bytes
}

fn pes(id: u8, data: &[u8]) -> Vec<u8> {
    let [hi, lo] = u16::try_from(3 + data.len()).unwrap().to_be_bytes();
    let mut bytes = vec![0, 0, 1, id, hi, lo, 0x80, 0, 0];
    bytes.extend_from_slice(data);
    bytes
}

fn picture(counter: u8) -> Bytes {
    packet(256, counter, true, &pes(0xe0, b"\0\0\x01\x09\xf0"))
}

fn piped(packets: &[Bytes]) -> Source {
    media::spool(&packets.concat()[..]).unwrap()
}

fn refused(packets: &[Bytes]) -> (u64, MpegTsFault) {
    let error = piped(packets).elementary(0).unwrap_err();
    assert_eq!(error.action, Action::Copy);
    let ErrorKind::Refused {
        track: Some(0),
        reason: Refusal::MpegTs { at, kind },
    } = error.kind
    else {
        panic!("wrong error {error:?}");
    };
    (at, kind)
}

#[test]
fn a_shared_pid_is_copied_once_even_with_repeats_and_a_split_header() {
    let mut bytes = vec![directory(&[1, 2]), video(), map(2, &[(0, 0x1b, &[])])];
    let first = pes(0xe0, b"\0\0\0\x01\x67abcd\xff");
    let split = packet(256, 15, true, &first[..4]);
    bytes.extend([split, split]);
    bytes.extend(std::iter::repeat_n(null(), 96));
    bytes.push(packet(256, 0, false, &first[4..]));
    // A second packet with no declared length ends only at EOF.
    let mut last = pes(0xe0, b"\0\0\x01\x68a");
    last[4..6].fill(0);
    bytes.push(packet(256, 1, true, &last));
    let plan = piped(&bytes).elementary(0).unwrap();
    let want = [&first[9..], &last[9..]].concat();
    assert_eq!((plan.track(), plan.pid(), plan.packets()), (0, 256, 2));
    assert_eq!(plan.size(), want.len() as u64);
    assert!(plan.ends_at_input());
    assert!(
        plan.to_string()
            .contains("the last PES has no declared length")
    );
    for _ in 0..2 {
        let mut out = Vec::new();
        plan.write(&mut out).unwrap();
        assert_eq!(out, want);
    }
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("video.h264");
    let named = plan.named(&path).unwrap();
    assert!(!path.exists());
    named.run().unwrap();
    assert!(matches!(named.run().unwrap_err().kind, ErrorKind::Exists));
    assert!(matches!(
        ElementaryPlan::check_destination(&path).unwrap_err().kind,
        ErrorKind::Exists
    ));
    assert_eq!(fs::read(path).unwrap(), want);
}

#[test]
fn sound_keeps_its_own_framing_and_ignores_damage_on_an_unrelated_pid() {
    let adts = b"\xff\xf1\x4c\x80\x01\x7f\xfcdata";
    let audio = packet(257, 0, true, &pes(0xc0, adts));
    let mut bad = picture(0);
    bad[3] = 0;
    let source = piped(&[
        directory(&[1]),
        map(1, &[(0, 0x1b, &[]), (1, 0x0f, &[])]),
        bad,
        audio,
    ]);
    let plan = source.elementary(1).unwrap();
    assert_eq!((plan.track(), plan.pid(), plan.packets()), (1, 257, 1));
    assert!(!plan.ends_at_input());
    let mut out = Vec::new();
    plan.write(&mut out).unwrap();
    assert_eq!(out, adts);
}

#[test]
fn reject_missing_or_wrong_tracks_and_empty_payloads() {
    let source = piped(&[directory(&[1]), map(1, &[(0, 0x06, &[])])]);
    assert!(matches!(
        source.elementary(0).unwrap_err().kind,
        ErrorKind::ElementaryInput
    ));
    assert!(matches!(
        source.elementary(1).unwrap_err().kind,
        ErrorKind::NoTrack(1)
    ));
    let with_sound = [
        directory(&[1]),
        map(1, &[(0, 0x1b, &[]), (1, 0x0f, &[])]),
        packet(257, 0, true, &pes(0xc0, b"audio")),
    ];
    assert_eq!(refused(&with_sound), (564, MpegTsFault::NoPayload(256)));
    assert_eq!(piped(&with_sound).elementary(1).unwrap().size(), 5);
    let other = Folder::with_clip("talk.mp4").open("talk.mp4");
    assert!(matches!(
        other.elementary(0).unwrap_err().kind,
        ErrorKind::ElementaryInput
    ));
}

#[test]
fn never_silently_drop_a_leading_continuation_or_a_cut_off_unit() {
    let partial = packet(256, 0, false, b"tail");
    let incomplete = MpegTsFault::Pes {
        pid: 256,
        reason: PesError::Incomplete,
    };
    assert_eq!(
        refused(&[directory(&[1]), video(), partial, picture(1)]),
        (376, incomplete)
    );
    let pes = pes(0xe0, b"payload");
    for end in 1..pes.len() {
        let truncated = packet(256, 0, true, &pes[..end]);
        assert_eq!(
            refused(&[directory(&[1]), video(), truncated]),
            (564, incomplete)
        );
    }
}

#[test]
fn loss_and_scrambling_fail_during_planning_at_the_first_uncertain_packet() {
    let fail = |bad| refused(&[directory(&[1]), video(), picture(0), bad, picture(2)]);
    let mut bad = picture(1);
    bad[0] = 0;
    assert_eq!(fail(bad), (564, MpegTsFault::Packet(PacketError::Sync(0))));
    let mut bad = picture(1);
    bad[1] |= 0x80;
    assert_eq!(fail(bad), (564, MpegTsFault::Damaged(256)));
    let mut bad = picture(1);
    bad[3] |= 0x80;
    assert_eq!(
        fail(bad),
        (
            564,
            MpegTsFault::Pes {
                pid: 256,
                reason: PesError::TransportScrambling
            }
        )
    );
    let mut bad = picture(3);
    assert_eq!(
        fail(bad),
        (
            564,
            MpegTsFault::Gap {
                pid: 256,
                expected: 1,
                found: 3
            }
        )
    );
    bad[5] |= 0x80;
    assert_eq!(fail(bad), (564, MpegTsFault::Interrupted(256)));
    for id in [0xc0, 0xe1] {
        let changed = packet(256, 1, true, &pes(id, b"wrong"));
        assert_eq!(fail(changed), (564, MpegTsFault::StreamId { pid: 256, id }));
    }
}

fn replacement(stream_type: u8, pid: u8) -> Bytes {
    let mut packet = table(
        4097,
        vec![
            2,
            0,
            0,
            0,
            1,
            0xc3,
            0,
            0,
            0xe1,
            0,
            0xf0,
            0,
            stream_type,
            0xe1,
            pid,
            0xf0,
            0,
        ],
    );
    packet[3] += 1;
    packet
}

#[test]
fn follow_a_new_version_but_refuse_pid_reuse_or_lost_routing() {
    let prefix = [directory(&[1]), video(), picture(0)];
    let change = |packet| [prefix[0], prefix[1], prefix[2], packet, picture(1)];
    let same = change(replacement(0x1b, 0));
    assert_eq!(piped(&same).elementary(0).unwrap().size(), 10);
    assert_eq!(
        refused(&change(replacement(0x24, 0))),
        (564, MpegTsFault::Conflict(256))
    );
    assert_eq!(
        refused(&change(replacement(0x1b, 1))),
        (564, MpegTsFault::Assignment(256))
    );
    let mut broken = replacement(0x1b, 0);
    broken[17] ^= 1;
    assert_eq!(
        refused(&change(broken)),
        (
            564,
            MpegTsFault::Section {
                pid: 4097,
                reason: SectionError::Checksum,
            }
        )
    );
    let early = [directory(&[1]), picture(0), video()];
    assert_eq!(refused(&early), (188, MpegTsFault::Assignment(256)));
    let protected = map(1, &[(0, 0x1b, b"\x09\x04\x01\x00\xe1\x10")]);
    assert_eq!(
        refused(&[directory(&[1]), protected, picture(0)]),
        (188, MpegTsFault::ConditionalAccess(256))
    );
}

#[test]
fn a_changed_file_cannot_leave_an_output_behind() {
    let bytes = [directory(&[1]), video(), picture(0)].concat();
    let folder = Folder::with("source", &Clip(bytes));
    let selection = folder.open("source").elementary(0).unwrap();
    let plan = selection.named(folder.path("out")).unwrap();
    fs::write(folder.path("source"), b"short").unwrap();
    assert!(matches!(plan.run().unwrap_err().kind, ErrorKind::Changed));
    assert_eq!(folder.names(), ["source"]);
}

struct FailedFlush;

impl Write for FailedFlush {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

#[test]
fn a_flush_failure_belongs_to_the_destination() {
    let plan = piped(&[directory(&[1]), video(), picture(0)])
        .elementary(0)
        .unwrap();
    let err = plan.write(FailedFlush).unwrap_err();
    assert_eq!(err.action, Action::Write);
    assert!(matches!(err.kind, ErrorKind::Io(error) if error.kind() == io::ErrorKind::BrokenPipe));
}

#[test]
fn a_repeated_map_is_new_after_the_initial_directory() {
    let source = piped(&[video(), directory(&[1]), video(), picture(0)]);
    let plan = source.elementary(0).unwrap();
    assert_eq!((plan.packets(), plan.size()), (1, 5));
}

fn version(number: u8, revision: u8, present: bool) -> Bytes {
    let mut body = vec![
        2,
        0,
        0,
        0,
        number,
        0xc1 | (revision << 1),
        0,
        0,
        0xff,
        0xff,
        0xf0,
        0,
    ];
    if present {
        body[8..10].copy_from_slice(&[0xe1, 0]);
        body.extend_from_slice(&[0x1b, 0xe1, 0, 0xf0, 0]);
    }
    let mut packet = table(4096 + u16::from(number), body);
    packet[3] |= revision;
    packet
}

#[test]
fn retired_owners_cannot_rejoin_to_hide_a_break_in_assignments() {
    let packets = [
        directory(&[1, 2]),
        video(),
        version(2, 0, true),
        picture(0),
        version(1, 1, false),
        version(1, 2, true),
        version(2, 1, false),
        picture(1),
    ];
    assert_eq!(refused(&packets), (6 * 188, MpegTsFault::Assignment(256)));
}

#[test]
fn see_a_map_withdrawal_and_restoration_within_one_packet() {
    let mut change = version(1, 1, false);
    change[21..42].copy_from_slice(&version(1, 2, true)[5..26]);
    let alone = [directory(&[1]), video(), picture(0), change, picture(1)];
    assert_eq!(refused(&alone), (3 * 188, MpegTsFault::Assignment(256)));

    // With another uninterrupted assignment to the same PID extraction is safe.
    let shared = [
        directory(&[1, 2]),
        video(),
        version(2, 0, true),
        picture(0),
        change,
        picture(1),
    ];
    assert_eq!(piped(&shared).elementary(0).unwrap().size(), 10);
}

#[test]
fn all_assignments_must_be_known_and_the_network_is_not_a_track() {
    let incomplete = [directory(&[1, 2]), video(), picture(0)];
    assert_eq!(refused(&incomplete), (564, MpegTsFault::MissingMaps(1)));
    let network = table(
        0,
        vec![0, 0, 0, 0, 42, 0xc7, 0, 0, 0, 0, 0xe1, 0, 0, 1, 0xf0, 1],
    );
    assert_eq!(
        refused(&[network, video(), picture(0)]),
        (0, MpegTsFault::Assignment(256))
    );
}

#[test]
fn outstanding_maps_cannot_disappear_after_overlapping_a_selected_payload() {
    let both = directory(&[1, 2]);
    let left = directory_version(4, 1, &[1]);
    let mut moved = table(
        0,
        vec![0, 0, 0, 0, 42, 0xc9, 0, 0, 0, 1, 0xf0, 1, 0, 2, 0xf0, 3],
    );
    moved[3] |= 1;
    for lost in [left, moved] {
        let packets = [both, video(), picture(0), lost, picture(1)];
        assert_eq!(refused(&packets), (564, MpegTsFault::MissingMaps(1)));
    }

    // A full PAT can change without losing an outstanding assignment.
    let same = directory_version(4, 1, &[2, 1]);
    let later = directory_version(5, 2, &[1]);
    let late = [
        both,
        video(),
        picture(0),
        same,
        map(2, &[(1, 0x0f, &[])]),
        later,
        picture(1),
    ];
    // By the time both maps are known the PAT lists the audio track first.
    let source = piped(&late);
    let plan = source.elementary(1).unwrap();
    assert_eq!((plan.pid(), plan.size()), (256, 10));
    assert_eq!(
        refused(&[both, video(), picture(0), same, later]),
        (752, MpegTsFault::MissingMaps(1))
    );

    // No requirement for a map withdrawn before any payload.
    assert_eq!(
        piped(&[both, video(), left, picture(0)])
            .elementary(0)
            .unwrap()
            .size(),
        5
    );
}

#[test]
fn conditional_access_can_reserve_a_pid_from_another_program_or_stream() {
    let ca = b"\x09\x04\x01\x00\xe1\x00";
    let same = map(1, &[(0, 0x1b, &[]), (1, 0x0f, ca)]);
    assert_eq!(
        refused(&[directory(&[1]), same, picture(0)]),
        (188, MpegTsFault::ConditionalAccess(256))
    );
    let other = map(2, &[(1, 0x0f, ca)]);
    let mut body = vec![2, 0, 0, 0, 2, 0xc1, 0, 0, 0xe1, 1, 0xf0, 6];
    body.extend_from_slice(ca);
    body.extend_from_slice(&[0x0f, 0xe1, 1, 0xf0, 0]);
    let program = table(4098, body);
    for conflicting in [other, program] {
        let packets = [
            directory(&[1, 2]),
            video(),
            picture(0),
            conflicting,
            picture(1),
        ];
        assert_eq!(
            refused(&packets),
            (564, MpegTsFault::ConditionalAccess(256))
        );
    }
    let clear = map(2, &[(1, 0x0f, b"\x09\x04\x01\x00\xe1\x10")]);
    let packets = [directory(&[1, 2]), video(), picture(0), clear, picture(1)];
    assert_eq!(piped(&packets).elementary(0).unwrap().size(), 10);
}

#[test]
fn a_returning_program_can_use_a_duplicate_on_a_shared_map_pid() {
    let packets = super::restored_program(picture(0));
    assert_eq!(piped(&packets).elementary(0).unwrap().size(), 5);
}
