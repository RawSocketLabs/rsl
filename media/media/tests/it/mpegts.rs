//! Opening a transport stream stops after reading its first set of program maps.

mod elementary;
mod transport;

pub(crate) use transport::video as avc_track;

use media::media_mpegts::{Error as PacketError, Packet, SectionError};
use media::media_types::Packing;
use media::{
    Codec, Container, Coverage, ErrorKind, Fault, Format, Image, Kind, MpegTs, MpegTsFault, Note,
    Source, Stored,
};

use super::clip::Clip;
use super::plan::Folder;

type Bytes = [u8; Packet::SIZE];

/// Pad a section out to one packet after appending its CRC, one bit at a time.
fn table(pid: u16, mut bytes: Vec<u8>) -> Bytes {
    let length = u16::try_from(bytes.len() + 1).unwrap();
    bytes[1..3].copy_from_slice(&(0xb000 | length).to_be_bytes());
    let mut crc = u32::MAX;
    for &byte in &bytes {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc >> 31 == 0 { 0 } else { 0x04c1_1db7 };
        }
    }
    bytes.extend_from_slice(&crc.to_be_bytes());
    let mut packet = [0xff; Packet::SIZE];
    let [hi, lo] = pid.to_be_bytes();
    packet[..5].copy_from_slice(&[0x47, 0x40 | hi, lo, 0x10, 0]);
    packet[5..5 + bytes.len()].copy_from_slice(&bytes);
    packet
}

fn directory(programs: &[u8]) -> Bytes {
    directory_version(3, 0, programs)
}

fn directory_version(version: u8, counter: u8, programs: &[u8]) -> Bytes {
    let mut bytes = vec![0, 0, 0, 0, 42, 0xc1 | (version << 1), 0, 0];
    for &number in programs {
        bytes.extend_from_slice(&[0, number, 0xf0, number]);
    }
    let mut packet = table(0, bytes);
    packet[3] |= counter;
    packet
}

fn map(number: u8, entries: &[(u8, u8, &[u8])]) -> Bytes {
    let mut bytes = vec![2, 0, 0, 0, number, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0];
    for &(pid, ty, descriptors) in entries {
        let len = u8::try_from(descriptors.len()).unwrap();
        bytes.extend_from_slice(&[ty, 0xe1, pid, 0xf0, len]);
        bytes.extend_from_slice(descriptors);
    }
    table(0x1000 | u16::from(number), bytes)
}

fn video() -> Bytes {
    map(1, &[(0, 0x1b, &[])])
}

fn null() -> Bytes {
    let mut packet = [0xff; Packet::SIZE];
    packet[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
    packet
}

fn transport(source: &Source) -> &MpegTs {
    let Stored::MpegTs(stored) = source.stored() else {
        panic!("expected MPEG-TS")
    };
    stored
}

#[test]
fn tracks_follow_program_order_even_if_maps_arrive_in_reverse() {
    let first = map(7, &[(0, 0x1b, &[]), (1, 0x0f, b"\x0a\x04eng\0")]);
    let second = map(2, &[(1, 0x0f, b"\x0a\x04eng\0"), (2, 0x81, b"\x83\x02aa")]);
    let file = [directory(&[0, 7, 2]), second, first, null()].concat();
    let folder = Folder::with("no_extension", &Clip(file.clone()));
    let source = folder.open("no_extension");
    let piped = media::spool(&file[..]).unwrap();
    assert_eq!(source.format(), Format::MpegTs);
    assert_eq!(source.format().to_string(), "MPEG-TS");
    assert_eq!(source.stored(), piped.stored());
    assert_eq!(source.coverage(), &Coverage::UpTo { at: 564 });
    assert_eq!(source.length(), None);
    assert_eq!(source.notes(), []);
    let stored = transport(&source);
    assert_eq!(stored.associations()[0].version(), 3);
    assert_eq!(stored.network_pid(), Some(4096));
    assert_eq!(
        stored.entries().map(|p| p.number).collect::<Vec<_>>(),
        [7, 2]
    );
    assert_eq!(stored.map(7).unwrap().pcr_pid(), Some(256));
    let last = stored.map(2).unwrap().streams().last().unwrap();
    assert_eq!(last.descriptors.bytes(), b"\x83\x02aa");
    assert_eq!(stored.track_index(257), Some(1));
    assert_eq!(stored.track_index(4098), None);
    assert_eq!(stored.pid(3), None);
    let tracks = source.tracks();
    assert_eq!(tracks.len(), 3);
    for track in tracks {
        let pid = stored.pid(track.index).unwrap();
        assert_eq!(stored.track_index(pid), Some(track.index));
        assert!(track.frame_rate.is_none() && track.start.is_none() && track.length.is_none());
        assert!(track.setups[0].picture.is_none() && track.setups[0].sound.is_none());
    }
    assert_eq!(
        (tracks[0].kind, tracks[0].setups[0].codec),
        (Kind::Video, Codec::H264)
    );
    assert_eq!(
        (tracks[1].kind, tracks[1].setups[0].codec),
        (Kind::Audio, Codec::Aac)
    );
    assert_eq!(tracks[1].language.as_deref(), Some("eng"));
    assert_eq!(
        (tracks[2].kind, tracks[2].setups[0].codec),
        (Kind::Other, Codec::Other)
    );
    assert_eq!(tracks[2].setups[0].stored_name, "0x81");
    let shown = source.to_string();
    assert!(shown.contains("transport stream 42, network PID 4096"));
    assert!(
        shown.contains("program 7  map PID 4103, PCR PID 256, track 0 PID 256, track 1 PID 257")
    );
    assert!(
        shown.contains("program 2  map PID 4098, PCR PID 256, track 1 PID 257, track 2 PID 258")
    );
    assert!(shown.contains("read the first 564 bytes for program maps"));
}

#[test]
fn different_descriptions_of_one_pid_do_not_invent_a_codec_or_language() {
    let a = map(1, &[(0, 0x24, &[]), (1, 3, b"\x0a\x04eng\x01")]);
    let b = map(
        2,
        &[
            (0, 0x33, &[]),
            (1, 3, b"\x0a\x04spa\x02\x09\x04\x01\x00\xe1\x10"),
        ],
    );
    let source = media::spool(&[directory(&[1, 2]), a, b].concat()[..]).unwrap();
    assert_eq!(source.coverage(), &Coverage::Whole);
    assert!(matches!(
        source.notes(),
        [Note::Damaged(Fault::MpegTs {
            kind: MpegTsFault::Conflict(256),
            ..
        })]
    ));
    assert_eq!(source.tracks().len(), 2);
    let video = &source.tracks()[0];
    assert_eq!(
        (video.kind, video.setups[0].codec),
        (Kind::Other, Codec::Other)
    );
    let audio = &source.tracks()[1];
    assert_eq!(audio.setups[0].codec, Codec::MpegAudio);
    assert_eq!(audio.language, None);
    assert_eq!(audio.setups[0].packing, Packing::Unknown);
}

#[test]
fn keep_a_partial_directory_and_the_first_error() {
    let mut bad = video();
    bad[17] ^= 1;
    let mut good = video();
    good[3] += 2;
    let file = [directory(&[1, 2]), bad, good].concat();
    let source = media::spool(&file[..]).unwrap();
    assert_eq!(source.tracks().len(), 1);
    let stored = transport(&source);
    assert!(stored.map(1).is_some() && stored.map(2).is_none());
    assert!(source.to_string().contains("map PID 4098, map missing"));
    assert!(matches!(
        source.notes(),
        [
            Note::Damaged(Fault::MpegTs {
                at: 188,
                kind: MpegTsFault::Section {
                    pid: 4097,
                    reason: SectionError::Checksum
                }
            }),
            Note::Damaged(Fault::MpegTs {
                at: 376,
                kind: MpegTsFault::Gap {
                    pid: 4097,
                    expected: 1,
                    found: 2
                }
            }),
            Note::Damaged(Fault::MpegTs {
                at: 564,
                kind: MpegTsFault::MissingMaps(1)
            }),
        ]
    ));
}

#[test]
fn a_truncated_packet_only_matters_if_it_is_in_the_part_read() {
    for programs in [&[1, 2][..], &[1]] {
        let mut file = [directory(programs), video()].concat();
        file.extend_from_slice(&[0x47, 1, 2, 3]);
        let source = media::spool(&file[..]).unwrap();
        if programs.len() == 1 {
            assert_eq!(source.coverage(), &Coverage::UpTo { at: 376 });
            assert_eq!(source.notes(), []);
        } else {
            assert!(matches!(
                source.coverage(),
                Coverage::Stopped(Fault::MpegTs {
                    at: 376,
                    kind: MpegTsFault::Packet(PacketError::Size(4)),
                })
            ));
        }
    }
}

#[test]
fn a_transport_prefix_alone_does_not_make_a_track() {
    let no_map = [directory(&[1]), null()].concat();
    assert!(matches!(
        media::spool(&no_map[..]).unwrap_err().kind,
        ErrorKind::NoTrackList(Fault::MpegTs {
            at: 376,
            kind: MpegTsFault::MissingMaps(1)
        })
    ));
    let nulls = [null(); 3].concat();
    assert!(matches!(
        media::spool(&nulls[..]).unwrap_err().kind,
        ErrorKind::NoTrackList(Fault::MpegTs {
            at: 564,
            kind: MpegTsFault::NoDirectory
        })
    ));
}

#[test]
fn the_scan_has_a_limit_even_when_a_map_never_arrives() {
    let limit = (16 << 20) / Packet::SIZE * Packet::SIZE;
    let mut bytes = [directory(&[1, 2, 3]), video()].concat();
    bytes.extend(null().repeat(limit / Packet::SIZE - 2));
    bytes.extend(map(2, &[(1, 0x0f, &[])]));
    let source = media::spool(&bytes[..]).unwrap();
    assert_eq!(source.coverage(), &Coverage::UpTo { at: limit as u64 });
    assert_eq!(source.tracks().len(), 1);
    assert_eq!(
        source.notes(),
        [Note::MissingProgramMaps {
            count: 2,
            searched: limit as u64
        }]
    );
    assert!(source.to_string().contains(&format!(
        "2 program maps missing in the first {limit} bytes"
    )));
}

#[test]
fn unsupported_operations_leave_the_folder_untouched() {
    let folder = Folder::with("one.ts", &Clip([directory(&[1]), video()].concat()));
    let source = folder.open("one.ts");
    for result in [
        Container::of_source(&source).unwrap_err(),
        source.plan(folder.path("file.mp4")).unwrap_err(),
        source.plan(folder.path("file.wav")).unwrap_err(),
        source.convert(folder.path("file.wav")).unwrap_err(),
        source.thumbnail().plan_as(Image::Png).unwrap_err(),
    ] {
        assert!(
            matches!(result.kind, ErrorKind::OtherFormat(Format::MpegTs)),
            "{result:?}"
        );
    }
    assert_eq!(folder.names(), ["one.ts"]);
}

#[test]
fn a_complete_directory_survives_a_bad_suffix_or_a_lost_packet() {
    let mut bytes = [directory(&[1]), video()].concat();
    bytes.push(0);
    let source = media::spool(&bytes[..]).unwrap();
    assert_eq!(source.coverage(), &Coverage::UpTo { at: 376 });

    let mut lost = null();
    lost[0] = 0;
    let bytes = [directory(&[1]), lost, video()].concat();
    let source = media::spool(&bytes[..]).unwrap();
    assert_eq!(source.tracks().len(), 1);
    assert!(matches!(
        source.notes(),
        [Note::Damaged(Fault::MpegTs {
            at: 188,
            kind: MpegTsFault::Packet(PacketError::Sync(0)),
        })]
    ));
}

#[test]
fn confirm_sync_before_spooling_an_unrelated_pipe() {
    let mut pipe = std::io::Cursor::new(b"GIF89a".repeat(200));
    let error = media::spool(&mut pipe).unwrap_err();
    assert!(matches!(error.kind, ErrorKind::UnknownFormat));
    assert!(pipe.position() <= 564);
}

#[test]
fn an_empty_map_can_be_followed_by_video() {
    let mut next = table(
        4097,
        vec![
            2, 0, 0, 0, 1, 0xc3, 0, 0, 0xe1, 0, 0xf0, 0, 0x1b, 0xe1, 0, 0xf0, 0,
        ],
    );
    next[3] += 1;
    let bytes = [directory(&[1]), map(1, &[]), next].concat();
    let source = media::spool(&bytes[..]).unwrap();
    assert_eq!(transport(&source).map(1).unwrap().version(), 1);
    assert_eq!(source.tracks()[0].setups[0].codec, Codec::H264);
    assert_eq!(source.notes(), []);
}

#[test]
fn a_new_transport_can_reuse_a_previously_scrambled_pid() {
    let mut scrambled = [0; 188];
    scrambled[..4].copy_from_slice(&[0x47, 1, 0, 0x90]);
    let mut other = table(0, vec![0, 0, 0, 0, 43, 0xc7, 0, 0, 0, 1, 0xf0, 1]);
    other[3] += 1;
    let bytes = [directory(&[1]), scrambled, other, video()].concat();
    let source = media::spool(&bytes[..]).unwrap();
    assert_eq!(
        transport(&source).associations()[0].transport_stream_id(),
        43
    );
    assert_eq!(source.tracks()[0].setups[0].packing, Packing::Whole);
}

#[test]
fn repeated_map_bytes_after_a_transport_change_are_new_information() {
    let mut other = table(0, vec![0, 0, 0, 0, 43, 0xc7, 0, 0, 0, 1, 0xf0, 1]);
    other[3] += 1;
    let bytes = [directory(&[1, 2]), video(), other, video()].concat();
    let source = media::spool(&bytes[..]).unwrap();
    assert_eq!(
        transport(&source).associations()[0].transport_stream_id(),
        43
    );
    assert_eq!(source.tracks().len(), 1);
    assert_eq!(source.notes(), []);
}

#[test]
fn reserved_control_in_the_first_packet_does_not_hide_the_directory() {
    let mut bad = [0; 188];
    bad[0] = 0x47;
    let bytes = [bad, directory(&[1]), video()].concat();
    let source = media::spool(&bytes[..]).unwrap();
    assert_eq!(source.tracks().len(), 1);
    assert!(matches!(
        source.notes(),
        [Note::Damaged(Fault::MpegTs {
            at: 0,
            kind: MpegTsFault::Packet(PacketError::Control),
        })]
    ));
}

#[test]
fn two_coincidental_sync_bytes_are_not_enough_to_start_spooling() {
    let mut gif = b"GIF89a\x01\0\x01\0\xf7\0\0".to_vec();
    gif.resize(13 + 3 * 256, 0);
    gif[188] = 0x47;
    gif.extend_from_slice(b"\x2c\0\0\0\0\x01\0\x01\0\x00\x02\x02\x44\x01\x00\x3b");
    let mut pipe = std::io::Cursor::new(gif);
    let error = media::spool(&mut pipe).unwrap_err();
    assert!(matches!(error.kind, ErrorKind::UnknownFormat));
    assert!(pipe.position() <= 564);
}

#[test]
fn a_repeated_map_first_seen_before_its_directory_can_now_be_used() {
    let bytes = [video(), directory(&[1]), video()].concat();
    let source = media::spool(&bytes[..]).unwrap();
    assert_eq!(source.tracks().len(), 1);
    assert_eq!(source.notes(), []);
}

#[test]
fn replacing_a_transport_preserves_a_split_pat_in_the_same_packet() {
    let first = table(0, vec![0, 0, 0, 0, 43, 0xc7, 0, 0, 0, 2, 0xf0, 2]);
    let next = table(0, vec![0, 0, 0, 0, 43, 0xc9, 0, 0, 0, 1, 0xf0, 1]);
    for split in 1..16 {
        let mut packet = [0xff; 188];
        let start = 188 - 17 - split;
        packet[..6].copy_from_slice(&[0x47, 0x40, 0, 0x31, u8::try_from(start - 5).unwrap(), 0]);
        packet[start..start + 17].copy_from_slice(&first[4..21]);
        packet[start + 17..].copy_from_slice(&next[5..5 + split]);
        let mut tail = [0xff; 188];
        tail[..4].copy_from_slice(&[0x47, 0, 0, 0x12]);
        tail[4..20 - split].copy_from_slice(&next[5 + split..21]);
        let bytes = [directory(&[1, 2]), packet, tail, video()].concat();
        let source = media::spool(&bytes[..]).unwrap();
        assert_eq!(
            transport(&source).associations()[0].version(),
            4,
            "split {split}"
        );
        assert_eq!(source.notes(), []);
    }
}

#[test]
fn an_announced_map_can_reappear_unchanged_after_withdrawal() {
    let bytes = [
        directory(&[1, 2]),
        video(),
        directory_version(4, 1, &[2]),
        directory_version(5, 2, &[1]),
        video(),
    ]
    .concat();
    let source = media::spool(&bytes[..]).unwrap();
    assert_eq!(source.tracks().len(), 1);
    assert_eq!(source.notes(), []);
}

#[test]
fn the_first_directory_preserves_unrelated_continuity_history() {
    let mut first = [0xff; 188];
    first[..4].copy_from_slice(&[0x47, 1, 0, 0x10]);
    let mut after = first;
    after[3] = 0x12;
    let bytes = [first, directory(&[1]), after, video()].concat();
    let source = media::spool(&bytes[..]).unwrap();
    assert!(matches!(
        source.notes(),
        [Note::Damaged(Fault::MpegTs {
            at: 376,
            kind: MpegTsFault::Gap {
                pid: 256,
                expected: 1,
                found: 2
            },
        })]
    ));
}

#[test]
fn a_usable_map_precedes_its_withdrawal_even_in_the_same_packet() {
    let mut joined = video();
    let empty = table(4097, vec![2, 0, 0, 0, 1, 0xc3, 0, 0, 0xff, 0xff, 0xf0, 0]);
    joined[26..42].copy_from_slice(&empty[5..21]);
    let mut bytes = [directory(&[1]), joined].concat();
    for coverage in [Coverage::Whole, Coverage::UpTo { at: 376 }] {
        let source = media::spool(&bytes[..]).unwrap();
        assert_eq!(source.coverage(), &coverage);
        assert_eq!(transport(&source).map(1).unwrap().version(), 0);
        assert_eq!(source.tracks().len(), 1);
        assert_eq!(source.notes(), []);
        bytes.extend_from_slice(&null());
    }
}

fn restored_program(tail: Bytes) -> [Bytes; 7] {
    let shared = |version: u8, counter: u8| {
        let mut pat = table(
            0,
            vec![
                0,
                0,
                0,
                0,
                42,
                0xc1 | (version << 1),
                0,
                0,
                0,
                1,
                0xf0,
                1,
                0,
                2,
                0xf0,
                1,
            ],
        );
        pat[3] |= counter;
        pat
    };
    let mut left = table(0, vec![0, 0, 0, 0, 42, 0xc3, 0, 0, 0, 2, 0xf0, 1]);
    left[3] |= 1;
    let mut second = map(2, &[(1, 0x0f, &[])]);
    second[2] = 1;
    second[3] |= 1;
    [
        shared(0, 0),
        video(),
        left,
        shared(2, 2),
        video(),
        second,
        tail,
    ]
}

#[test]
fn a_repeated_map_can_restore_a_program_on_a_shared_pid() {
    let bytes = restored_program(null()).concat();
    let source = media::spool(&bytes[..]).unwrap();
    assert_eq!(source.coverage(), &Coverage::UpTo { at: 1128 });
    assert_eq!(source.tracks().len(), 2);
    assert_eq!(source.notes(), []);
}

#[test]
fn a_large_quicktime_atom_can_look_like_transport_packets() {
    use std::io::{Seek, SeekFrom, Write};

    use super::movie::{Movie, Strip};

    // Keep the PCM samples at their original chunk offset. Move the
    // index to the end of a sparse file with one large leading mdat.
    let Clip(mut bytes) = Movie::new(1000, [Strip::pcm(480)]).clip();
    let start = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
    let size = u32::from_be_bytes(bytes[start..start + 4].try_into().unwrap()) as usize;
    let index = bytes[start..start + size].to_vec();
    bytes[..start + size].fill(0);
    bytes[..8].copy_from_slice(b"\x47\0\0\x10mdat");

    // The apparent transport error must leave no note on the movie.
    bytes[188..192].copy_from_slice(b"\x47\x81\0\x10");
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(&bytes).unwrap();
    file.seek(SeekFrom::Start(0x4700_0010)).unwrap();
    file.write_all(&index).unwrap();

    let movie = media::open(file.path()).unwrap();
    assert_eq!(movie.format(), Format::QuickTime { fragmented: false });
    assert_eq!(movie.tracks().len(), 1);
    assert_eq!(movie.tracks()[0].kind, Kind::Audio);
    assert_eq!(movie.coverage(), &Coverage::Whole);
    assert_eq!(movie.notes(), []);
}

#[test]
fn an_unreadable_movie_candidate_preserves_the_transport_diagnostic() {
    let mut start = null();
    start[4..8].copy_from_slice(b"mdat");
    let error = media::spool(&[start, null()].concat()[..]).unwrap_err();
    assert!(matches!(
        error.kind,
        ErrorKind::NoTrackList(Fault::MpegTs {
            kind: MpegTsFault::NoDirectory,
            ..
        })
    ));
}
