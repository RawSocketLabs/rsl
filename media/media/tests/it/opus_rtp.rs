//! Whole Opus packets on the encoded timeline, including both file trims.

use std::fs;
use std::io;
use std::time::Duration;

use media::rtp::{Packet, Sender};
use media::{ErrorKind, Kind, OpusStream};

use crate::clip::Clip;
use crate::ogg::{FIRST, GOES_ON, LAST, NEVER, head, page, page_of, raw, tags};
use crate::plan::Folder;

const MONO: &[u8] = &[0xf8, 0xff, 0xfe];
const STEREO: &[u8] = &[0xfc, 0xff, 0xfe];

fn header(skip: u16) -> Vec<u8> {
    let mut bytes = head();
    bytes[10..12].copy_from_slice(&skip.to_le_bytes());
    bytes
}

fn file(head: &[u8], audio: &[u8]) -> Vec<u8> {
    [
        page(FIRST, 0, 0, &[head]),
        page(0, 1, 0, &[&tags()]),
        audio.to_vec(),
    ]
    .concat()
}

fn prepare(bytes: &[u8]) -> Result<OpusStream, ErrorKind> {
    media::spool(bytes)
        .and_then(|s| s.only(Kind::Audio).prepare_opus())
        .map_err(|e| e.kind)
}

#[test]
fn file_trims_are_never_sent_implicitly() {
    let original = Clip::load("talk.opus");
    let stream = prepare(&original.0).unwrap();
    assert_eq!(stream.track(), 0);
    assert_eq!(stream.channels(), 1);
    assert!(!stream.has_stereo());
    assert_eq!(stream.pre_skip(), 312);
    assert_eq!(stream.end_trim(), 648);
    assert_eq!(stream.packets(), 101);
    assert_eq!(stream.encoded_samples(), 96_960);
    let mut sender = Sender::new(19, 7);
    let refused = stream.send_opus(&mut sender, 111, 0, 1328, |_, _| panic!());
    assert!(matches!(
        refused.unwrap_err().kind,
        ErrorKind::OpusTrimmed {
            before: 312,
            after: 648
        }
    ));
    assert_eq!(sender.next_sequence(), 7);
    let approved = stream.clone().include_trimmed();
    let mut count = 0;
    approved
        .send_opus(&mut sender, 111, 500, 1328, |when, data| {
            assert_eq!(when, Duration::from_millis(20 * u64::from(count)));
            let packet = Packet::decode(data.bytes()).unwrap();
            assert_eq!(packet.header.timestamp, 500 + 960 * count);
            count += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(count, 101);
    assert_eq!(sender.packet_count(), 101);
    assert_eq!(approved.end_trim(), 648);
    assert!(
        stream
            .send_opus(&mut sender, 111, 0, 1328, |_, _| panic!())
            .is_err()
    );
}

#[test]
fn one_packet_per_datagram_counts_samples_per_channel_across_wrap() {
    // 2.5 ms, 20 ms, two frames totalling 40 ms, six frames totalling 120 ms.
    let packets = [
        &[0xe0, 1][..],
        STEREO,
        &[0xf9, 2, 3],
        &[0xfb, 6, 1, 2, 3, 4, 5, 6],
    ];
    let first = page(0, 2, 40_000 + 1080, &packets[..2]);
    let last = page(LAST, 3, 40_000 + 8760, &packets[2..]);
    let stream = prepare(&file(&header(0), &[first, last].concat())).unwrap();
    assert_eq!(stream.packets(), 4);
    assert_eq!(stream.encoded_samples(), 8760);
    assert_eq!(stream.end_trim(), 0);
    assert_eq!(stream.channels(), 2);
    assert!(stream.has_stereo());
    assert_eq!(stream.minimum_datagram_bytes(), 20);
    let mut sender = Sender::new(7, 65534);
    let initial = u32::MAX - 80;
    let mut i = 0;
    stream
        .send_opus(&mut sender, 127, initial, 20, |due, pending| {
            let expected = [0, 120, 1080, 3000][i];
            let data = Packet::decode(pending.bytes()).unwrap();
            data.check_v2().unwrap();
            assert_eq!(data.header.ssrc, 7);
            assert_eq!(data.header.payload_type, 127);
            assert!(!data.header.marker);
            assert_eq!(data.header.sequence, [65534, 65535, 0, 1][i]);
            assert_eq!(data.header.timestamp, initial.wrapping_add(expected));
            assert_eq!(data.payload, packets[i]);
            assert_eq!(due, Duration::from_micros(u64::from(expected) * 1000 / 48));
            assert_eq!(pending.sender().packet_count(), u32::try_from(i).unwrap());
            i += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(i, packets.len());
    assert_eq!(sender.octet_count(), 16);
}

#[test]
fn preflight_uses_the_largest_packet_and_commits_only_confirmed_sends() {
    let last = [0xf8; 1250];
    let audio = page(LAST, 2, 1920, &[MONO, &last]);
    let stream = prepare(&file(&header(0), &audio)).unwrap();
    let mut sender = Sender::new(1, 80);
    for pt in [0, 33, 95, 128, 255] {
        let error = stream
            .send_opus(&mut sender, pt, 0, 1262, |_, _| panic!())
            .unwrap_err();
        assert!(matches!(error.kind, ErrorKind::OpusPayloadType(value) if value == pt));
    }
    let error = stream
        .send_opus(&mut sender, 96, 0, 1261, |_, _| panic!())
        .unwrap_err();
    assert!(matches!(
        error.kind,
        ErrorKind::OpusBudget {
            needed: 1262,
            available: 1261
        }
    ));
    assert_eq!(sender.next_sequence(), 80);
    let error = stream
        .send_opus(&mut sender, 96, 0, 1262, |due, _| {
            if due.is_zero() {
                Ok(())
            } else {
                Err(io::Error::other("refused"))
            }
        })
        .unwrap_err();
    assert!(matches!(error.kind, ErrorKind::Io(_)));
    assert_eq!(sender.next_sequence(), 81);
    assert_eq!(sender.octet_count(), 3);

    let mut expected = [
        (Duration::ZERO, 81, MONO),
        (Duration::from_millis(20), 82, &last),
    ]
    .into_iter();
    stream
        .send_opus(&mut sender, 96, 0, 1262, |due, data| {
            let packet = Packet::decode(data.bytes()).unwrap();
            assert_eq!(
                (due, packet.header.sequence, packet.payload),
                expected.next().unwrap()
            );
            Ok(())
        })
        .unwrap();
    assert!(expected.next().is_none());
    assert_eq!(sender.next_sequence(), 83);
}

#[test]
fn trailing_trim_alone_or_leading_trim_alone_requires_consent() {
    for (skip, end) in [(0, 959), (959, 960)] {
        let stream = prepare(&file(&header(skip), &page(LAST, 2, end, &[MONO]))).unwrap();
        let mut sender = Sender::new(1, 10);
        let error = stream
            .send_opus(&mut sender, 111, 0, 512, |_, _| panic!())
            .unwrap_err();
        assert!(
            matches!(error.kind, ErrorKind::OpusTrimmed { before, after } if before == skip && after == 960 - end)
        );
    }
    for end in [0, 311, 312] {
        assert!(prepare(&file(&header(312), &page(LAST, 2, end, &[MONO]))).is_err());
    }
}

#[test]
fn exact_page_positions_and_clean_end_are_required() {
    let audio = page(0, 2, 960, &[MONO]);
    let end = page(LAST, 3, 1920, &[MONO]);
    let clip = |last: &[u8]| file(&header(0), &[audio.as_slice(), last].concat());
    assert!(prepare(&clip(&end)).is_ok());
    for last in [
        vec![],
        page(LAST, 3, 959, &[MONO]),
        page(LAST, 3, 1921, &[MONO]),
        page(0, 3, 1920, &[MONO]),
        page(LAST, 4, 1920, &[MONO]),
        page(LAST, 3, NEVER, &[MONO]),
    ] {
        assert!(prepare(&clip(&last)).is_err());
    }
    let incomplete = [page(0, 2, 959, &[MONO]), end.clone()].concat();
    assert!(prepare(&file(&header(0), &incomplete)).is_err());
    let first = clip(&end);
    let second = clip(&end);
    assert!(prepare(&[first, second].concat()).is_err());
    let mut corrupt = clip(&end);
    *corrupt.last_mut().unwrap() ^= 1;
    assert!(prepare(&corrupt).is_err());
}

#[test]
fn a_packet_spanning_pages_is_delivered_whole() {
    let mut packet = vec![0xa5; 512];
    packet[0] = 0xf8;
    let audio = [
        raw(7, 0, 2, NEVER, &[255], &packet[..255]),
        raw(7, GOES_ON, 3, NEVER, &[255], &packet[255..510]),
        page(GOES_ON | LAST, 4, 960, &[&packet[510..]]),
    ]
    .concat();
    let stream = prepare(&file(&header(0), &audio)).unwrap();
    assert_eq!(stream.packets(), 1);
    assert_eq!(stream.minimum_datagram_bytes(), 524);
    let mut sender = Sender::new(8, 9);
    stream
        .send_opus(&mut sender, 96, 10, 524, |_, data| {
            assert_eq!(Packet::decode(data.bytes()).unwrap().payload, packet);
            Ok(())
        })
        .unwrap();
    assert_eq!(sender.packet_count(), 1);
}

#[test]
fn refuse_damaged_audio_and_unrepresentable_playback_instructions() {
    for bytes in [&[0xf8][..], &[0xfa, 0, 1], &[0xfa, 42, 1], &[0xff, 0], &[]] {
        let audio = page(LAST, 2, 960, &[bytes]);
        assert!(prepare(&file(&header(0), &audio)).is_err(), "{bytes:?}");
    }
    let audio = page(LAST, 2, 960, &[MONO]);
    let mut gain = header(0);
    gain[16] = 1;
    assert!(matches!(
        prepare(&file(&gain, &audio)),
        Err(ErrorKind::OpusRtpMapping)
    ));
    let mut mapped = header(0);
    mapped[18] = 1;
    mapped.extend([1, 1, 0, 1]);
    assert!(matches!(
        prepare(&file(&mapped, &audio)),
        Err(ErrorKind::OpusRtpMapping)
    ));
    let mut mono = header(0);
    mono[9] = 1;
    assert!(matches!(
        prepare(&file(&mono, &page(LAST, 2, 960, &[STEREO]))),
        Err(ErrorKind::OpusRtpMapping)
    ));
}

#[test]
fn only_the_selected_stream_reaches_the_receiver() {
    let layout = [
        page(FIRST, 0, 0, &[&header(0)]),
        page_of(8, FIRST, 0, 0, &[&header(0)]),
        page(0, 1, 0, &[&tags()]),
        page_of(8, 0, 1, 0, &[&tags()]),
        page(LAST, 2, 960, &[MONO]),
        page_of(8, LAST, 2, 1920, &[STEREO, STEREO]),
    ]
    .concat();
    let source = media::spool(&layout[..]).unwrap();
    assert!(matches!(
        source.only(Kind::Audio).prepare_opus().unwrap_err().kind,
        ErrorKind::OpusRtpInput
    ));
    let second = source.keep([1]).prepare_opus().unwrap();
    assert_eq!((second.track(), second.packets()), (1, 2));
    assert!(second.has_stereo());
    assert!(
        source
            .keep([1])
            .range(Duration::ZERO..)
            .prepare_opus()
            .is_err()
    );
}

#[test]
fn changing_the_source_invalidates_the_private_spool() {
    let folder = Folder::with_clip("talk.opus");
    let stream = folder
        .open("talk.opus")
        .keep([0])
        .prepare_opus()
        .unwrap()
        .include_trimmed();
    fs::write(folder.path("talk.opus"), b"now different").unwrap();
    let mut sender = Sender::new(0, 10);
    let error = stream
        .send_opus(&mut sender, 111, 0, 1328, |_, _| panic!())
        .unwrap_err();
    assert!(matches!(error.kind, ErrorKind::Changed));
    assert_eq!(sender.packet_count(), 0);
}

#[test]
fn padded_packets_have_a_checked_wire_limit() {
    let stream = |size| {
        let large = crate::ogg_to_wav::padded(MONO, size);
        prepare(&file(&header(0), &page(LAST, 2, 960, &[&large])))
    };
    let largest = stream(61_440).unwrap();
    assert_eq!(largest.minimum_datagram_bytes(), 61_452);
    assert_eq!(largest.encoded_samples(), 960);
    assert!(matches!(stream(61_441), Err(ErrorKind::OpusRtpPacket(0))));
}

#[test]
fn a_continued_comment_must_end_on_its_own_page() {
    let mut comment = tags();
    comment.resize(300, 0);
    let prefix = [
        page(FIRST, 0, 0, &[&header(0)]),
        raw(7, 0, 1, NEVER, &[255], &comment[..255]),
    ]
    .concat();
    let joined = page(GOES_ON | LAST, 2, 960, &[&comment[255..], MONO]);
    assert!(prepare(&[prefix.as_slice(), &joined].concat()).is_err());
    let separate = [
        prefix,
        page(GOES_ON, 2, 0, &[&comment[255..]]),
        page(LAST, 3, 960, &[MONO]),
    ]
    .concat();
    assert_eq!(prepare(&separate).unwrap().packets(), 1);
}

fn with_tags(comment: &[u8]) -> Result<OpusStream, ErrorKind> {
    prepare(&tagged(comment))
}

fn tagged(comment: &[u8]) -> Vec<u8> {
    let mut pages = vec![page(FIRST, 0, 0, &[&header(0)])];
    let mut left = comment;
    let mut number = 1;
    while left.len() >= 255 {
        let flags = if number == 1 { 0 } else { GOES_ON };
        pages.push(raw(7, flags, number, NEVER, &[255], &left[..255]));
        left = &left[255..];
        number += 1;
    }
    let flags = if number == 1 { 0 } else { GOES_ON };
    pages.push(page(flags, number, 0, &[left]));
    pages.push(page(LAST, number + 1, 960, &[MONO]));
    pages.concat()
}

#[test]
fn the_vendor_and_every_declared_comment_must_fit() {
    let mut vendor = tags();
    vendor[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut count = tags();
    count[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut length = tags();
    length[12] = 1;
    length.extend(u32::MAX.to_le_bytes());
    let mut bad_text = tags();
    bad_text[12] = 1;
    bad_text.extend(1_u32.to_le_bytes());
    bad_text.push(0xe2);
    let mut bad_vendor = tags();
    bad_vendor[8] = 1;
    bad_vendor.insert(12, 0xff);
    for comment in [vendor, count, length, bad_text, bad_vendor] {
        assert!(with_tags(&comment).is_err(), "{comment:?}");
    }
}

#[test]
fn comment_lengths_and_unicode_may_cross_pages_and_the_tail_is_binary() {
    for split in 0..=15 {
        let mut bytes = b"OpusTags".to_vec();
        let vendor = "x".repeat(230 + split) + "🎙";
        bytes.extend(u32::try_from(vendor.len()).unwrap().to_le_bytes());
        bytes.extend(vendor.bytes());
        bytes.extend(2_u32.to_le_bytes());
        for text in ["TITLE=日本語", "ARTIST=Test"] {
            bytes.extend(u32::try_from(text.len()).unwrap().to_le_bytes());
            bytes.extend(text.bytes());
        }
        assert!(with_tags(&bytes[..bytes.len() - 1]).is_err());
        bytes.extend([0xff, 0x80, 1]);
        assert_eq!(with_tags(&bytes).unwrap().packets(), 1);
    }
}

#[test]
fn a_nil_end_page_can_repeat_the_last_completed_position() {
    for position in [960, 50_000] {
        let before = page(0, 2, position, &[MONO]);
        let finish = |end| {
            prepare(&file(
                &header(0),
                &[before.clone(), page(LAST, 3, end, &[])].concat(),
            ))
        };
        let valid = finish(position).unwrap();
        assert_eq!((valid.encoded_samples(), valid.end_trim()), (960, 0));
        assert!(finish(position - 1).is_err());
        assert!(finish(position + 1).is_err());
    }
    assert!(prepare(&file(&header(0), &page(LAST, 2, 0, &[]))).is_err());
}

#[test]
fn compatible_identification_extensions_do_not_change_the_playback_fields() {
    for (version, len) in [(2, 20), (15, 1025)] {
        let mut head = header(312);
        head[8] = version;
        head.resize(len, 0xaa);
        let stream = prepare(&file(&head, &page(LAST, 2, 960, &[MONO]))).unwrap();
        assert_eq!((stream.channels(), stream.pre_skip()), (2, 312));
        for incompatible in [1, 16] {
            head[8] = incompatible;
            assert!(prepare(&file(&head, &page(LAST, 2, 960, &[MONO]))).is_err());
        }
    }
}

#[test]
fn a_page_embedded_in_the_comment_tail_is_not_a_chained_stream() {
    let mut comment = tags();
    comment.resize(32, 0);
    comment.extend(page_of(8, FIRST, 0, 0, &[&header(0)]));
    // The usual tail probe starts at byte 105, inside the comment and
    // two bytes before the embedded page. Its real page starts at 47.
    comment.resize(117_705, 0);
    let source = media::spool(&tagged(&comment)[..]).unwrap();
    assert!(!source.notes().contains(&media::Note::MoreFiles));
    let stream = source.only(Kind::Audio).prepare_opus().unwrap();
    assert_eq!(stream.packets(), 1);
}

#[test]
fn empty_pages_without_a_granule_neither_add_samples_nor_finish_a_packet() {
    let audio = [
        page(0, 2, 960, &[MONO]),
        page(0, 3, NEVER, &[]),
        page(LAST, 4, 1920, &[MONO]),
    ]
    .concat();
    assert_eq!(
        prepare(&file(&header(0), &audio))
            .unwrap()
            .encoded_samples(),
        1920
    );
    let ended = [page(0, 2, 960, &[MONO]), page(LAST, 3, NEVER, &[])].concat();
    let stream = prepare(&file(&header(0), &ended)).unwrap();
    assert_eq!((stream.encoded_samples(), stream.end_trim()), (960, 0));
    let dangling = [
        page(0, 2, 960, &[MONO]),
        raw(7, 0, 3, NEVER, &[255], &[0; 255]),
        page(LAST, 4, NEVER, &[]),
    ]
    .concat();
    assert!(prepare(&file(&header(0), &dangling)).is_err());
}
