//! Where things may sit in a file, and what blocks hold.

use media_matroska::{Block, ErrorKind, Event, Id, Reader, Step};

use crate::build::*;
use crate::read::{Driver, Pick, Read};

/// Bytes of every packet, as (offset, size).
fn places(file: &[u8]) -> Vec<(u64, u64)> {
    let ranges = Read::all(file).packets();
    let ranges = ranges
        .iter()
        .flat_map(|packet| packet.payload.ranges().collect::<Vec<_>>());
    ranges
        .map(|range| (range.start, range.end - range.start))
        .collect()
}

fn times(file: &[u8]) -> Vec<Option<i64>> {
    Read::all(file)
        .packets()
        .iter()
        .map(|packet| packet.pts)
        .collect()
}

/// Offset of the last `len` bytes.
fn tail(file: &[u8], len: usize) -> u64 {
    (file.len() - len) as u64
}

#[test]
fn events_come_in_file_order_with_their_offsets() {
    let head = bytes![info(), tracks(track(5))];
    let void = el(Id::VOID, [0; 9]);
    let cluster = el(
        Id::CLUSTER,
        bytes![uint(Id::TIMESTAMP, 0), simple(5, 0, 0x80, "frame")],
    );
    let file = file(bytes![&head, &void, &cluster]);
    let start = tail(&file, head.len() + void.len() + cluster.len());
    let events = Read::all(&file);
    let [
        Event::Header(header),
        Event::Segment(segment),
        Event::Info(info),
        Event::Track(track),
        Event::Element(skipped),
        Event::Block(block),
    ] = &events[..]
    else {
        panic!("{events:?}");
    };
    assert_eq!(
        (
            header.doc_type.as_str(),
            header.version,
            header.read_version
        ),
        ("matroska", 1, 1)
    );
    assert_eq!(
        (segment.start, segment.end),
        (start, Some(file.len() as u64))
    );
    assert_eq!(
        (info.element.at, info.muxing_app.as_deref()),
        (start, Some("test"))
    );
    assert_eq!((track.index, track.number, track.uid), (0, 5, Some(77)));
    assert_eq!(
        (skipped.id, skipped.range()),
        (
            Id::VOID,
            start + head.len() as u64..tail(&file, cluster.len())
        )
    );
    assert_eq!(
        block.element.range(),
        tail(&file, 5 + 4 + 2)..file.len() as u64
    );
}

#[test]
fn frames_are_not_asked_for() {
    let frame = vec![0; 1 << 20];
    let file = blocks(simple(5, 0, 0, frame));
    let mut reader = media_matroska::Reader::new();
    reader.set_len(file.len() as u64);
    let (mut at, mut asked) = (0..0, 0);
    loop {
        let bytes = &file[usize::try_from(at.start).unwrap()..usize::try_from(at.end).unwrap()];
        match reader.read(at.start, bytes).unwrap() {
            media_matroska::Step::Need(range) => {
                asked += range.end - range.start;
                at = range;
            }
            media_matroska::Step::Event(_) => {}
            media_matroska::Step::Done => break,
        }
    }
    assert!(asked < 1000, "{asked} bytes asked for");
}

/// RFC 9559 sections 10.3.2 to 10.3.4, tables 36, 38 and 39.
#[test]
fn laces_from_the_specification() {
    let sizes = |flags, lace: &[u8], total: usize| {
        let file = blocks(simple(5, 0, flags, bytes![lace, vec![0; total]]));
        let found = places(&file);
        let mut at = tail(&file, total);
        for &(offset, size) in &found {
            assert_eq!(offset, at, "frames follow each other");
            at += size;
        }
        found.iter().map(|&(_, size)| size).collect::<Vec<_>>()
    };
    let xiph = [2, 0xFF, 0xFF, 0xFF, 0x23, 0xFF, 0xF5];
    assert_eq!(sizes(0b0010, &xiph, 2300), [800, 500, 1000]);
    assert_eq!(
        sizes(0b0110, &[2, 0x43, 0x20, 0x5E, 0xD3], 2300),
        [800, 500, 1000]
    );
    assert_eq!(sizes(0b0100, &[2], 2400), [800, 800, 800]);
    // 765 is a multiple of 255, so it ends with a zero.
    assert_eq!(sizes(0b0010, &[1, 0xFF, 0xFF, 0xFF, 0], 766), [765, 1]);
    // Writers must not lace one frame, but it can be read only one way.
    assert_eq!(sizes(0b0010, &[0], 9), [9]);
}

#[test]
fn a_long_lace_is_read_in_growing_pieces() {
    let mut lace = vec![255; 1];
    lace.extend([255, 255, 255, 1].repeat(255));
    let sizes = [255 * 3 + 1; 255];
    let total = sizes.iter().sum::<usize>() + 3;
    let file = blocks(simple(5, 0, 0b0010, bytes![lace, vec![0; total]]));
    assert_eq!(places(&file).len(), 256);
    assert_eq!(places(&file).last(), Some(&(tail(&file, 3), 3)));
}

/// The first frame has the block's time; the rest follow at the track's frame duration.
#[test]
fn laced_frames_get_times_only_from_a_declared_duration() {
    let lace = |number| blocks(simple(number, -10, 0b0100, [2, 0, 0, 0]));
    let at = |ms: i64| Some(ms * 1_000_000);
    assert_eq!(times(&lace(5)), [at(990), at(1010), at(1030)]);
    assert_eq!(times(&lace(6)), [at(990), None, None]);
}

#[test]
fn a_codec_addition_borrows_its_payload_at_the_original_offset() {
    let payload = el(Id::BLOCK_ADDITIONAL, "alpha");
    let one = uint(Id::BLOCK_ADD_ID, 1);
    let skipped = el(Id::VOID, "ignored");
    for more in [
        payload.clone(),
        bytes![one, payload],
        bytes![payload, skipped, one],
        bytes![el(Id::BLOCK_ADD_ID, ""), payload],
    ] {
        let body = bytes![skipped, el(Id::BLOCK_MORE, more)];
        let data = el(Id::BLOCK_ADDITIONS, &body);
        let block = el(Id::BLOCK, block(5, 2, 0, "x"));
        let file = blocks(el(Id::BLOCK_GROUP, bytes![block, data]));
        let events = Read::all(&file);
        let stored = &events.blocks()[0].other[0];
        let bytes = stored.codec_addition(&body).unwrap().unwrap();
        assert_eq!(bytes, b"alpha");
        assert_eq!(
            bytes.as_ptr(),
            body[body.windows(5).position(|s| s == b"alpha").unwrap()..].as_ptr()
        );
        let short = stored.codec_addition(&body[1..]).unwrap_err();
        assert_eq!(short.at, stored.at);
    }
}

#[test]
fn a_prefix_can_only_end_inside_a_final_payload() {
    let element = |body: &[u8]| media_matroska::Element {
        id: Id::BLOCK_ADDITIONS,
        at: 100,
        body: 104..104 + body.len() as u64,
    };
    let payload = el(Id::BLOCK_ADDITIONAL, "alpha");
    let skipped = el(Id::VOID, "x");
    let one = uint(Id::BLOCK_ADD_ID, 1);
    for before in [
        Vec::new(),
        one.clone(),
        bytes![skipped, one],
        el(Id::BLOCK_ADD_ID, ""),
    ] {
        let body = bytes![skipped, el(Id::BLOCK_MORE, bytes![before, payload])];
        let stored = element(&body);
        let start = body.len() - 5;
        for end in 0..=body.len() {
            let expected = (end >= start).then(|| &body[start..end]);
            assert_eq!(stored.codec_addition_prefix(&body[..end]), expected);
        }
        assert_eq!(stored.codec_addition_prefix(&bytes![body, [0]]), None);
    }

    let more = el(Id::BLOCK_MORE, &payload);
    for body in [
        bytes![more, more],
        bytes![more, skipped],
        el(Id::BLOCK_MORE, bytes![payload, one]),
        el(Id::BLOCK_MORE, bytes![payload, payload]),
        el(Id::BLOCK_MORE, bytes![uint(Id::BLOCK_ADD_ID, 2), payload]),
        el(Id::BLOCK_MORE, bytes![one, one, payload]),
    ] {
        let stored = element(&body);
        for end in 0..body.len() {
            assert_eq!(stored.codec_addition_prefix(&body[..end]), None);
        }
        assert_eq!(
            stored.codec_addition_prefix(&body),
            stored.codec_addition(&body).ok().flatten()
        );
    }
}

#[test]
fn only_one_unambiguous_codec_addition_can_be_taken() {
    let read = |inside: &[u8]| {
        let stored = media_matroska::Element {
            id: Id::BLOCK_ADDITIONS,
            at: 100,
            body: 104..104 + inside.len() as u64,
        };
        stored.codec_addition(inside).map(|value| value.is_some())
    };
    let data = el(Id::BLOCK_ADDITIONAL, "alpha");
    let more = el(Id::BLOCK_MORE, &data);
    let one = el(Id::BLOCK_ADD_ID, [1]);
    let of = |bytes| read(&el(Id::BLOCK_MORE, bytes));
    assert_eq!(read(&bytes![more, more]), Ok(false));
    assert_eq!(of(bytes![uint(Id::BLOCK_ADD_ID, 2), data]), Ok(false));
    assert_eq!(of(bytes![el(Id::NAME, "other"), data]), Ok(false));
    assert_eq!(
        read(&[]).unwrap_err().kind,
        ErrorKind::Missing(Id::BLOCK_MORE)
    );
    assert_eq!(
        of(bytes![one]).unwrap_err().kind,
        ErrorKind::Missing(Id::BLOCK_ADDITIONAL)
    );
    assert_eq!(
        of(bytes![data, data]).unwrap_err().kind,
        ErrorKind::Duplicate(Id::BLOCK_ADDITIONAL)
    );
    for first in [one.clone(), el(Id::BLOCK_ADD_ID, "")] {
        let bad = of(bytes![first, one, data]).unwrap_err();
        assert_eq!(bad.kind, ErrorKind::Duplicate(Id::BLOCK_ADD_ID));
        assert_eq!(bad.at, 106 + first.len() as u64);
    }
    let bad = of(bytes![uint(Id::BLOCK_ADD_ID, 0), data]).unwrap_err();
    assert_eq!(
        (bad.at, bad.kind),
        (106, ErrorKind::BadValue(Id::BLOCK_ADD_ID))
    );
    let over = of(sized(Id::BLOCK_ADDITIONAL, 15, "cut")).unwrap_err();
    assert_eq!(
        (over.at, over.kind),
        (106, ErrorKind::Overrun(Id::BLOCK_ADDITIONAL))
    );
}

#[test]
fn a_block_group_gives_duration_padding_and_dependencies() {
    let group = |inside: Bytes| {
        let block = el(Id::BLOCK, block(5, 2, 0, "x"));
        let file = blocks(el(Id::BLOCK_GROUP, bytes![block, inside]));
        let events = Read::all(&file);
        let [found] = events.blocks()[..] else {
            panic!("{events:?}")
        };
        found.clone()
    };
    let alone = group(bytes![]);
    assert_eq!(
        (alone.pts, alone.duration, alone.key),
        (Some(1_002_000_000), None, true)
    );

    let additions = el(Id::BLOCK_ADDITIONS, "alpha");
    let full = group(bytes![
        uint(Id::BLOCK_DURATION, 40),
        el(Id::REFERENCE_BLOCK, [0xD8]),
        el(Id::DISCARD_PADDING, [0x01, 0x00]),
        additions,
    ]);
    assert_eq!((full.duration, full.key), (Some(40_000_000), false));
    assert_eq!((full.discard.start, full.discard.end), (0, 256));
    let other: Vec<_> = full.other.iter().map(|element| element.id).collect();
    assert_eq!(other, [Id::REFERENCE_BLOCK, Id::BLOCK_ADDITIONS]);

    // Two bytes with the top bit set are negative, which takes off the start.
    let early = group(el(Id::DISCARD_PADDING, [0xFF, 0x00]));
    assert_eq!((early.discard.start, early.discard.end), (256, 0));
}

#[test]
fn padding_and_duration_of_a_lace_go_where_they_belong() {
    let block = el(Id::BLOCK, block(5, 0, 0b0100, [1, 0, 0]));
    let group = |padding| {
        let extra = bytes![
            uint(Id::BLOCK_DURATION, 40),
            el(Id::DISCARD_PADDING, [padding])
        ];
        let file = blocks(el(Id::BLOCK_GROUP, bytes![&block, extra]));
        let events = Read::all(&file);
        assert_eq!(events.blocks()[0].duration, Some(40_000_000));
        let packets = events.packets();
        assert!(packets.iter().all(|packet| packet.duration.is_none()));
        [packets[0].discard, packets[1].discard].map(|discard| (discard.start, discard.end))
    };
    assert_eq!(group(5), [(0, 0), (0, 5)]);
    assert_eq!(group(0xFB), [(5, 0), (0, 0)]);
}

#[test]
fn simple_block_flags() {
    let flags = |flags| {
        let file = blocks(simple(5, 0, flags, "x"));
        let events = Read::all(&file);
        let block = events.blocks()[0].clone();
        (block.key, block.invisible, block.discardable)
    };
    assert_eq!(flags(0), (false, false, false));
    assert_eq!(flags(0x80), (true, false, false));
    assert_eq!(flags(0x08), (false, true, false));
    assert_eq!(flags(0x01), (false, false, true));
}

/// The top and bottom flag bits are reserved in a Block, so they must not be taken for a
/// `SimpleBlock`'s.
#[test]
fn block_ignores_simple_block_flags() {
    let group = bytes![
        el(Id::BLOCK, block(5, 0, 0x81, "x")),
        el(Id::REFERENCE_BLOCK, [1])
    ];
    let events = Read::all(&blocks(el(Id::BLOCK_GROUP, group)));
    assert!(!events.blocks()[0].key && !events.blocks()[0].discardable);
}

/// Live streams leave both sizes open. A Cluster then ends where the next one starts.
#[test]
fn open_sizes() {
    let cluster = |time| {
        open(
            Id::CLUSTER,
            bytes![uint(Id::TIMESTAMP, time), simple(5, 0, 0, "x")],
        )
    };
    let body = bytes![
        info(),
        tracks(track(5)),
        cluster(1),
        cluster(2),
        el(Id::CUES, "")
    ];
    let file = bytes![ebml(), open(Id::SEGMENT, &body)];
    assert_eq!(times(&file), [Some(1_000_000), Some(2_000_000)]);
    let events = Read::all(&file);
    assert!(matches!(events.last(), Some(Event::Element(cues)) if cues.id == Id::CUES));

    // The same Clusters in a Segment that says where it ends, and the input goes on.
    let file = bytes![ebml(), el(Id::SEGMENT, &body), "junk"];
    let events = Read::all(&file);
    assert_eq!(events.blocks().len(), 2);
    assert_eq!(events.last(), Some(&Event::Trailing(tail(&file, 4))));
}

#[test]
fn a_second_document_is_trailing_and_can_be_read() {
    let first = bytes![ebml(), open(Id::SEGMENT, info())];
    let both = bytes![&first, blocks(simple(5, 0, 0, "x"))];
    let events = Read::all(&both);
    assert_eq!(events.last(), Some(&Event::Trailing(first.len() as u64)));

    let mut reader = media_matroska::Reader::starting_at(first.len() as u64);
    reader.set_len(both.len() as u64);
    let mut found = Vec::new();
    while let media_matroska::Step::Event(event) = reader.read(0, &both).unwrap() {
        found.push(event);
    }
    let [packet] = &found.packets()[..] else {
        panic!("{found:?}")
    };
    assert_eq!(
        packet.payload.ranges().next(),
        Some(tail(&both, 1)..both.len() as u64)
    );
}

/// Info may follow Tracks, but a track's grain comes from Info.
#[test]
fn tracks_wait_for_info() {
    let scale = el(Id::INFO, uint(Id::TIMESTAMP_SCALE, 250));
    let file = file(bytes![tracks(track(5)), el(Id::VOID, ""), scale]);
    let events = Read::all(&file);
    let order: Vec<_> = events
        .iter()
        .map(|event| match event {
            Event::Info(_) => "info",
            Event::Track(_) => "track",
            Event::Element(_) => "void",
            _ => "",
        })
        .collect();
    assert_eq!(order, ["", "", "void", "info", "track"]);
    assert_eq!(events.tracks()[0].timing.grain, 250);
}

fn seek_to(id: Id, position: u64) -> Bytes {
    let id = id.get().to_be_bytes();
    el(
        Id::SEEK,
        bytes![el(Id::SEEK_ID, id), uint(Id::SEEK_POSITION, position)],
    )
}

/// `mkvpropedit` moves Tracks to the end when they outgrow their place, and points to them.
#[test]
fn late_tracks_and_info_are_found_through_the_seek_head() {
    let entry = seek_to(Id::TRACKS, 0).len();
    let front = 2 * entry + 5;
    let cluster = el(
        Id::CLUSTER,
        bytes![uint(Id::TIMESTAMP, 3), simple(5, 0, 0, "x")],
    );
    let info_at = (front + cluster.len()) as u64;
    let tracks_at = info_at + info().len() as u64;
    let seeks = bytes![seek_to(Id::TRACKS, tracks_at), seek_to(Id::INFO, info_at)];
    let head = el(Id::SEEK_HEAD, seeks);
    assert_eq!(head.len(), front);
    let segment = bytes![head, cluster, info(), tracks(track(5)), el(Id::TAGS, "")];
    let events = Read::all(&file(segment));
    let kinds: Vec<_> = events.iter().map(std::mem::discriminant).collect();
    assert_eq!(events.tracks().len(), 1);
    assert_eq!(events.blocks()[0].pts, Some(3_000_000));
    // Neither is reported a second time when the reader gets to where it sits.
    assert_eq!(kinds.len(), 7, "{events:?}");
}

#[test]
fn a_seek_head_that_is_wrong_ends_in_missing_tracks() {
    let cluster = el(Id::CLUSTER, uint(Id::TIMESTAMP, 3));
    let missing = |position| {
        let head = el(Id::SEEK_HEAD, seek_to(Id::TRACKS, position));
        let file = file(bytes![head, info(), &cluster, el(Id::VOID, [0; 40])]);
        Read::error(&file).kind
    };
    // At itself, before the Cluster, at something else, past the end, past what fits.
    for position in [0, 1, 60, 5000, u64::MAX] {
        assert_eq!(
            missing(position),
            ErrorKind::Missing(Id::TRACKS),
            "{position}"
        );
    }
    let file = file(bytes![info(), cluster]);
    assert_eq!(Read::error(&file).kind, ErrorKind::Missing(Id::TRACKS));
}

/// Any place the file is cut, everything before it comes out, and a pipe gets at most one more
/// thing: it can't know yet that the end of a block or element won't arrive.
#[test]
fn a_file_cut_short_gives_what_came_before() {
    let group = bytes![
        el(Id::BLOCK, block(5, 0, 0, "abc")),
        uint(Id::BLOCK_DURATION, 1)
    ];
    let file = blocks(bytes![
        simple(5, 0, 0b0110, [1, 0x81, 1, 2, 3]),
        el(Id::BLOCK_GROUP, group),
        el(Id::PREV_SIZE, [1]),
    ]);
    let whole = Read::all(&file);
    for cut in 0..file.len() {
        let mapped = Read::with(&file[..cut], Driver::Mapped);
        let kind = mapped.error.as_ref().map(|error| &error.kind);
        assert_eq!(kind, Some(&ErrorKind::Truncated), "cut at {cut}");
        assert!(whole.starts_with(&mapped.events), "cut at {cut}");
        assert_eq!(
            Read::with(&file[..cut], Driver::Exact),
            mapped,
            "cut at {cut}"
        );
        let piped = Read::with(&file[..cut], Driver::Pipe(3));
        let kind = piped.error.as_ref().map(|error| &error.kind);
        assert_eq!(kind, Some(&ErrorKind::Truncated), "cut at {cut}");
        assert!(whole.starts_with(&piped.events), "cut at {cut}");
        assert!(
            piped.events.len() - mapped.events.len() <= 1,
            "cut at {cut}"
        );
    }
}

/// With both sizes open there is nothing to say the file should go on, unless an element is cut.
#[test]
fn an_open_stream_may_end_after_any_element() {
    let head = bytes![ebml(), open(Id::SEGMENT, bytes![info(), tracks(track(5))])];
    let first = open(Id::CLUSTER, uint(Id::TIMESTAMP, 1));
    let block = simple(5, 0, 0, "x");
    let file = bytes![&head, &first, &block, &block];
    let sound = [
        head.len(),
        head.len() + first.len(),
        file.len() - block.len(),
    ];
    for cut in head.len()..file.len() {
        let error = Read::with(&file[..cut], Driver::Pipe(2)).error;
        let header = head.len() + 5;
        assert_eq!(
            error.is_none(),
            sound.contains(&cut) || cut == header,
            "cut at {cut}"
        );
    }
}

/// Once the caller comes back, it has what it wanted of an element that was stepped over.
#[test]
fn a_pipe_does_not_hold_what_is_skipped() {
    let long = 1 << 40;
    let start = bytes![info(), tracks(track(5))];
    let void = sized(Id::VOID, long, "");
    let block = sized(Id::SIMPLE_BLOCK, long, block(5, 0, 0, [0; 40]));
    let cluster = open(Id::CLUSTER, bytes![uint(Id::TIMESTAMP, 0), block]);
    for (id, last) in [(Id::VOID, void), (Id::SIMPLE_BLOCK, cluster)] {
        let bytes = bytes![ebml(), open(Id::SEGMENT, bytes![start, last])];
        let mut reader = Reader::new();
        let mut skipped = 0..0;
        let step = loop {
            match reader.read(0, &bytes).unwrap() {
                Step::Event(Event::Element(element) | Event::Block(Block { element, .. })) => {
                    assert!(reader.retain_from() <= element.at);
                    skipped = element.at..element.body.end;
                }
                Step::Event(_) => {}
                step => break step,
            }
        };
        assert!(skipped.end > long, "{id}");
        assert_eq!(step, Step::Need(skipped.end..skipped.end + 1), "{id}");
        assert_eq!(reader.retain_from(), skipped.end, "{id}");
    }
}
