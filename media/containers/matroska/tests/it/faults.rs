//! Damage: what ends the read, and what is stepped over.

use media_matroska::{ErrorKind, Event, Id};

use crate::build::*;
use crate::read::{Driver, Pick, Read};

/// The kinds of fault stepped over in `file`, which must otherwise be sound, and how many blocks
/// it gave.
fn stepped_over(file: &[u8]) -> (Vec<ErrorKind>, usize) {
    let events = Read::all(file);
    let faults = events
        .faults()
        .iter()
        .map(|fault| fault.kind.clone())
        .collect();
    (faults, events.blocks().len())
}

#[test]
fn not_matroska() {
    let mp4 = b"\0\0\0\x18ftypisom";
    assert_eq!(Read::error(mp4).kind, ErrorKind::NotEbml);
    assert_eq!(Read::error(b"RIFF\0\0\0\0WAVE").kind, ErrorKind::NotEbml);
    assert_eq!(Read::error(b"").kind, ErrorKind::Truncated);
    let other = el(Id::EBML, el(Id::DOC_TYPE, "other"));
    assert_eq!(Read::error(&other).kind, ErrorKind::DocType("other".into()));
    assert_eq!(
        Read::error(&el(Id::EBML, "")).kind,
        ErrorKind::Missing(Id::DOC_TYPE)
    );
    let version = |id, version| {
        Read::error(&el(
            Id::EBML,
            bytes![el(Id::DOC_TYPE, "webm"), uint(id, version)],
        ))
        .kind
    };
    assert_eq!(version(Id::DOC_TYPE_READ_VERSION, 5), ErrorKind::Version(5));
    assert_eq!(version(Id::EBML_READ_VERSION, 2), ErrorKind::Version(2));
}

#[test]
fn faults_that_lose_the_place_are_final() {
    let sound = || bytes![info(), tracks(track(5))];
    let ends = |segment: Bytes| Read::error(&file(bytes![sound(), segment])).kind;
    assert_eq!(ends(bytes![[0x00]]), ErrorKind::BadElement);
    assert_eq!(ends(sized(Id::TAGS, 1, "")), ErrorKind::Overrun(Id::TAGS));
    assert_eq!(ends(open(Id::TAGS, "")), ErrorKind::OpenSize(Id::TAGS));
    assert_eq!(ends(ebml()), ErrorKind::Misplaced(Id::EBML));
    // Nothing says where to go on after a fault in a Cluster of open size.
    assert_eq!(
        ends(open(Id::CLUSTER, bytes![[0x00], [0; 20]])),
        ErrorKind::BadElement
    );

    let before_segment = bytes![ebml(), info()];
    assert_eq!(
        Read::error(&before_segment).kind,
        ErrorKind::Misplaced(Id::INFO)
    );
    assert_eq!(
        Read::error(&file(tracks(track(5)))).kind,
        ErrorKind::Missing(Id::INFO)
    );
    let no_scale = el(Id::INFO, uint(Id::TIMESTAMP_SCALE, 0));
    assert_eq!(
        Read::error(&file(no_scale)).kind,
        ErrorKind::BadValue(Id::TIMESTAMP_SCALE)
    );
}

/// RFC 9559 section 4.3 allows IDs of four bytes at most. RFC 8794 section 5 rules out the others here: all
/// zeros, all ones, and a value that fits in fewer bytes.
#[test]
fn ids_that_no_element_can_have() {
    for id in [
        &[0x01, 0, 0, 0, 0, 0, 0, 1][..],
        &[0x08, 0, 0, 0, 1],
        &[0x80],
        &[0xFF],
        &[0x40, 0x7E],
    ] {
        let file = file(bytes![info(), id, [0x80]]);
        assert_eq!(Read::error(&file).kind, ErrorKind::BadElement, "{id:X?}");
    }
    // 127 can't be stored in one byte, where it would be all ones.
    let events = Read::all(&file(bytes![info(), [0x40, 0x7F, 0x80]]));
    let Some(Event::Element(element)) = events.last() else {
        panic!("{events:?}")
    };
    assert_eq!((element.id.get(), element.id.name()), (0x407F, None));
}

#[test]
fn an_error_says_where() {
    let file = file(bytes![info(), sized(Id::TAGS, 1, "")]);
    let error = Read::error(&file);
    assert_eq!(error.at, file.len() as u64 - 12);
    assert_eq!(
        error.to_string(),
        format!("byte {}: Tags runs past the end of its parent", error.at)
    );
}

#[test]
fn a_bad_value_is_left_out_and_the_first_of_two_kept() {
    let entry = bytes![
        track(5),
        uint(Id::FLAG_DEFAULT, 2),
        uint(Id::DEFAULT_DURATION, 0),
        el(Id::NAME, "first"),
        el(Id::NAME, "second"),
        el(Id::VIDEO, uint(Id::PIXEL_WIDTH, 9)),
        el(Id::CODEC_DELAY, [0; 9]),
    ];
    let events = Read::all(&file(bytes![info(), tracks(entry)]));
    let kinds: Vec<_> = events
        .faults()
        .iter()
        .map(|fault| fault.kind.clone())
        .collect();
    assert_eq!(
        kinds,
        [
            ErrorKind::BadValue(Id::FLAG_DEFAULT),
            ErrorKind::BadValue(Id::DEFAULT_DURATION),
            ErrorKind::Duplicate(Id::NAME),
            ErrorKind::Missing(Id::PIXEL_HEIGHT),
            ErrorKind::BadValue(Id::CODEC_DELAY),
        ]
    );
    let track = events.tracks()[0];
    assert_eq!(
        (track.name.as_deref(), track.video, track.default),
        (Some("first"), None, true)
    );
}

#[test]
fn an_unusable_track_takes_only_its_own_blocks_with_it() {
    let nameless = bytes![uint(Id::TRACK_NUMBER, 4), uint(Id::TRACK_TYPE, 1)];
    let entries = [nameless, track(5), track(5), track(6)];
    let entries = entries.map(|entry| el(Id::TRACK_ENTRY, entry)).concat();
    let cluster = bytes![
        uint(Id::TIMESTAMP, 0),
        simple(4, 0, 0, "x"),
        simple(6, 0, 0, "x")
    ];
    let file = file(bytes![
        info(),
        el(Id::TRACKS, entries),
        el(Id::CLUSTER, cluster)
    ]);
    let events = Read::all(&file);
    let kinds: Vec<_> = events
        .faults()
        .iter()
        .map(|fault| fault.kind.clone())
        .collect();
    assert_eq!(
        kinds,
        [
            ErrorKind::Missing(Id::CODEC_ID),
            ErrorKind::Duplicate(Id::TRACK_NUMBER),
            ErrorKind::UnknownTrack(4),
        ]
    );
    // Numbered without gaps, and the block follows its track.
    let numbers: Vec<_> = events
        .tracks()
        .iter()
        .map(|track| (track.index, track.number))
        .collect();
    assert_eq!(numbers, [(0, 5), (1, 6)]);
    assert_eq!(events.blocks()[0].track, 1);
}

#[test]
fn damage_inside_tracks_loses_only_the_rest_of_the_list() {
    let list = bytes![
        el(Id::TRACK_ENTRY, track(5)),
        [0x00],
        el(Id::TRACK_ENTRY, track(6))
    ];
    let cluster = bytes![uint(Id::TIMESTAMP, 0), simple(5, 0, 0, "x")];
    let file = file(bytes![
        info(),
        el(Id::TRACKS, list),
        el(Id::CLUSTER, cluster)
    ]);
    assert_eq!(stepped_over(&file), (vec![ErrorKind::BadElement], 1));
}

#[test]
fn a_bad_block_is_stepped_over() {
    let good = simple(5, 0, 0, "x");
    let bad = |body: &[u8]| {
        let file = blocks(bytes![el(Id::SIMPLE_BLOCK, body), &good]);
        assert_eq!(
            stepped_over(&file),
            (vec![ErrorKind::BadBlock], 1),
            "{body:?}"
        );
    };
    bad(&[]);
    bad(&[0x00, 0, 0, 0]);
    bad(&[0x85, 0, 0]);
    // Laces with no count, sizes that stop early, too long or below zero, and an uneven split.
    bad(&block(5, 0, 0b0010, ""));
    bad(&block(5, 0, 0b0010, [1, 255]));
    bad(&block(5, 0, 0b0010, [1, 2, 0]));
    bad(&block(5, 0, 0b0110, [2, 0x81, 0x80, 0]));
    bad(&block(5, 0, 0b0110, bytes![[1, 0x01], [0xFF; 7], [0]]));
    bad(&block(5, 0, 0b0100, [1, 0, 0, 0]));
}

#[test]
fn damage_inside_a_cluster_loses_only_the_rest_of_it() {
    let block = simple(5, 0, 0, "x");
    let sound = el(Id::CLUSTER, bytes![uint(Id::TIMESTAMP, 0), &block]);
    let after = |damage: Bytes| {
        let cluster = bytes![uint(Id::TIMESTAMP, 0), &block, damage, &block];
        let clusters = bytes![el(Id::CLUSTER, cluster), &sound];
        stepped_over(&file(bytes![info(), tracks(track(5)), clusters]))
    };
    assert_eq!(after(bytes![[0x00]]), (vec![ErrorKind::BadElement], 2));
    let misplaced = ErrorKind::Misplaced(Id::INFO);
    assert_eq!(after(info()), (vec![misplaced], 2));
    let overrun = ErrorKind::Overrun(Id::SIMPLE_BLOCK);
    assert_eq!(after(sized(Id::SIMPLE_BLOCK, 99, "")), (vec![overrun], 2));
}

#[test]
fn damage_inside_a_group_loses_only_that_group() {
    let inner = el(Id::BLOCK, block(5, 0, 0, "x"));
    let after = |damage: Bytes| {
        let group = el(Id::BLOCK_GROUP, bytes![&inner, damage]);
        stepped_over(&blocks(bytes![group, simple(5, 0, 0, "x")]))
    };
    assert_eq!(after(bytes![[0x00]]), (vec![ErrorKind::BadElement], 1));
    let overrun = ErrorKind::Overrun(Id::CODEC_STATE);
    assert_eq!(after(sized(Id::CODEC_STATE, 99, "")), (vec![overrun], 1));
    let open_size = ErrorKind::OpenSize(Id::CODEC_STATE);
    assert_eq!(after(open(Id::CODEC_STATE, "")), (vec![open_size], 1));
}

/// Without Info the tracks can't be given, but what else was found in them can.
#[test]
fn faults_in_tracks_come_out_even_if_info_never_does() {
    let entry = bytes![track(5), uint(Id::DEFAULT_DURATION, 0)];
    let list = bytes![el(Id::TRACK_ENTRY, entry), el(Id::VOID, "")];
    let read = Read::with(&file(el(Id::TRACKS, list)), Driver::Mapped);
    let kind = read.error.map(|error| error.kind);
    assert_eq!(kind, Some(ErrorKind::Missing(Id::INFO)));
    let [.., Event::Damaged(fault), Event::Element(void)] = &read.events[..] else {
        panic!("{:?}", read.events)
    };
    assert_eq!(fault.kind, ErrorKind::BadValue(Id::DEFAULT_DURATION));
    assert_eq!(void.id, Id::VOID);
}

#[test]
fn a_bad_group_is_stepped_over() {
    let inner = el(Id::BLOCK, block(5, 0, 0, "x"));
    let group = |inside: Bytes| {
        let file = blocks(bytes![el(Id::BLOCK_GROUP, inside), simple(5, 0, 0, "x")]);
        stepped_over(&file)
    };
    let missing = ErrorKind::Missing(Id::BLOCK);
    assert_eq!(group(bytes![]), (vec![missing.clone()], 1));
    assert_eq!(
        group(el(Id::BLOCK, "")),
        (vec![ErrorKind::BadBlock, missing], 1)
    );
    assert_eq!(
        group(bytes![&inner, &inner]),
        (vec![ErrorKind::Duplicate(Id::BLOCK)], 2)
    );
    let duration = el(Id::BLOCK_DURATION, [0; 9]);
    let kinds = vec![ErrorKind::BadValue(Id::BLOCK_DURATION)];
    assert_eq!(group(bytes![inner, duration]), (kinds, 2));
}

#[test]
fn a_block_before_its_clusters_time_has_none() {
    let block = simple(5, 0, 0, "x");
    let late = el(Id::CLUSTER, bytes![&block, uint(Id::TIMESTAMP, 1), &block]);
    let file = file(bytes![info(), tracks(track(5)), late]);
    assert_eq!(
        stepped_over(&file),
        (vec![ErrorKind::Missing(Id::TIMESTAMP)], 1)
    );
}

#[test]
fn a_time_that_does_not_fit_is_a_fault_and_never_wraps() {
    let at = |time, block: Bytes| {
        let entry = bytes![track(5), uint(Id::DEFAULT_DURATION, 20_000_000)];
        let cluster = el(Id::CLUSTER, bytes![uint(Id::TIMESTAMP, time), block]);
        stepped_over(&file(bytes![info(), tracks(entry), cluster]))
    };
    let last = i64::MAX.unsigned_abs() / 1_000_000;
    let range = || (vec![ErrorKind::TimeRange], 0);
    assert_eq!(at(last, simple(5, 0, 0, "x")), (vec![], 1));
    assert_eq!(at(last, simple(5, 1, 0, "x")), range());
    assert_eq!(at(u64::MAX, simple(5, i16::MAX, 0, "x")), range());
    // The first frame's time fits, but not the second's.
    assert_eq!(at(last, simple(5, 0, 0b0100, [1, 0, 0])), range());
    let long = bytes![
        el(Id::BLOCK, block(5, 0, 0, "x")),
        uint(Id::BLOCK_DURATION, u64::MAX)
    ];
    assert_eq!(at(0, el(Id::BLOCK_GROUP, long)), range());
}

#[test]
fn a_second_info_or_tracks_is_reported_and_not_used() {
    let again = bytes![el(Id::INFO, uint(Id::TIMESTAMP_SCALE, 9)), tracks(track(9))];
    let events = Read::all(&file(bytes![info(), tracks(track(5)), again]));
    let repeated = |event: &&Event| matches!(event, Event::Element(_));
    assert_eq!(events.iter().filter(repeated).count(), 2);
    assert_eq!(
        (events.info().timestamp_scale, events.tracks().len()),
        (1_000_000, 1)
    );
}
