//! Copies files with the writer and reads them back.

use std::ops::Range;

use media_matroska::{
    Block, Element, Entry, Event, Finished, Id, Info, Preface, Target, Track, WriteError, Writer,
};
use media_types::Discard;
use proptest::collection::vec;
use proptest::prelude::*;

use crate::build::*;
use crate::hostile::{detoured, varied};
use crate::read::{Driver, Pick, Read};

pub(crate) const MS: i64 = 1_000_000;

/// The bytes of `file` in `range`.
pub(crate) fn slice(file: &[u8], range: Range<u64>) -> &[u8] {
    let index = |at| usize::try_from(at).unwrap();
    &file[index(range.start)..index(range.end)]
}

/// What a copy of `file` starts with, and the blocks and other elements that come after.
pub(crate) fn front(file: &[u8]) -> Result<(Preface, Vec<Entry>, Vec<Event>), WriteError> {
    let events = Read::with(file, Driver::Mapped).events;
    let bytes = |element: &Element| slice(file, element.range());
    let (mut header, mut info, mut entries) = (&[][..], &[][..], Vec::new());
    for event in &events {
        match event {
            Event::Header(read) => header = bytes(&read.element),
            Event::Info(read) => info = bytes(&read.element),
            Event::Track(track) => entries.push(Entry::copied(bytes(&track.element))?),
            _ => {}
        }
    }
    Ok((Preface::copied(header, info, "test 1")?, entries, events))
}

/// A writer that starts like `file`, and the blocks and other elements to give it.
fn start(file: &[u8], target: Target) -> Result<(Writer, Vec<Event>), WriteError> {
    let (preface, entries, events) = front(file)?;
    Ok((Writer::new(target, &preface, &entries)?, events))
}

/// The output of a finished writer, given what it wrote before.
fn finish(mut out: Bytes, writer: Writer) -> Bytes {
    let Finished { bytes, patches } = writer.finish();
    out.extend(bytes);
    let len = out.len();
    for patch in patches {
        let at = usize::try_from(patch.at).unwrap();
        out.splice(at..at + patch.bytes.len(), patch.bytes);
    }
    assert_eq!(out.len(), len, "a patch went past the end");
    out
}

/// Copies all of `file` that can be, with every time moved by `shift` nanoseconds.
pub(crate) fn copy(file: &[u8], target: Target, shift: i64) -> Result<Bytes, WriteError> {
    let (mut writer, events) = start(file, target)?;
    let mut out = writer.take();
    for event in &events {
        match event {
            Event::Block(block) => {
                let bytes = slice(file, block.element.range());
                writer.copy(block.track, block.pts.unwrap() + shift, block, bytes)?;
                out.extend(writer.take());
            }
            Event::Element(element)
                if matches!(element.id, Id::TAGS | Id::CHAPTERS | Id::ATTACHMENTS) =>
            {
                out.extend(writer.pass(element)?);
                out.extend(slice(file, element.range()));
            }
            _ => {}
        }
    }
    Ok(finish(out, writer))
}

/// Everything a copy has to keep.
#[derive(Debug, PartialEq)]
pub(crate) struct Facts {
    doc_type: String,
    info: (u32, Option<String>, Vec<Bytes>),
    tracks: Vec<(Track, Vec<Bytes>)>,
    pub(crate) blocks: Vec<BlockFacts>,
    pub(crate) passed: Vec<Bytes>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct BlockFacts {
    track: u32,
    pts: Option<i64>,
    duration: Option<u64>,
    key: bool,
    discard: Discard,
    invisible: bool,
    discardable: bool,
    frames: Vec<(Option<i64>, Bytes)>,
    other: Vec<Bytes>,
}

impl Facts {
    /// Its ticks, title, duration and how many elements Info has besides.
    pub(crate) fn info_of(info: &Info) -> (u32, Option<String>, Option<f64>, usize) {
        let other = info.other.iter().filter(|other| other.id != Id::VOID);
        (
            info.timestamp_scale,
            info.title.clone(),
            info.duration,
            other.count(),
        )
    }

    pub(crate) fn of(file: &[u8], events: &[Event]) -> Self {
        // A copy leaves out filler and checksums.
        let bytes = |elements: &[Element]| -> Vec<Bytes> {
            let kept = elements
                .iter()
                .filter(|element| !matches!(element.id, Id::VOID | Id::CRC_32));
            kept.map(|element| slice(file, element.range()).to_vec())
                .collect()
        };
        let mut facts = Self {
            doc_type: String::new(),
            info: (0, None, Vec::new()),
            tracks: Vec::new(),
            blocks: Vec::new(),
            passed: Vec::new(),
        };
        for event in events {
            match event {
                Event::Header(header) => facts.doc_type.clone_from(&header.doc_type),
                Event::Info(info) => {
                    let title = info.title.clone();
                    facts.info = (info.timestamp_scale, title, bytes(&info.other));
                }
                Event::Track(track) => {
                    let mut plain = (**track).clone();
                    let other = bytes(&plain.other);
                    plain.number = 0;
                    plain.other = Vec::new();
                    plain.element = Element {
                        id: Id::TRACK_ENTRY,
                        at: 0,
                        body: 0..0,
                    };
                    facts.tracks.push((plain, other));
                }
                Event::Block(block) => facts.blocks.push(BlockFacts {
                    track: block.track,
                    pts: block.pts,
                    duration: block.duration,
                    key: block.key,
                    discard: block.discard,
                    invisible: block.invisible,
                    discardable: block.discardable,
                    frames: frames(file, block),
                    other: bytes(&block.other),
                }),
                Event::Element(element)
                    if matches!(element.id, Id::TAGS | Id::CHAPTERS | Id::ATTACHMENTS) =>
                {
                    let one = slice(file, element.range()).to_vec();
                    facts.passed.push(one);
                }
                _ => {}
            }
        }
        facts
    }
}

fn frames(file: &[u8], block: &Block) -> Vec<(Option<i64>, Bytes)> {
    let packets = block.packets();
    let bytes = packets.map(|packet| {
        let ranges = packet.payload.ranges();
        let bytes: Vec<_> = ranges.map(|range| slice(file, range)).collect();
        (packet.pts, bytes.concat())
    });
    bytes.collect()
}

/// An element read without the crate's help, so that a mistake in how it reads and writes can't
/// hide itself.
#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub(crate) id: u32,

    /// Offset from the start of what the outermost call was given.
    pub(crate) at: usize,

    /// Where its contents are.
    pub(crate) body: Range<usize>,
}

impl Node {
    /// The elements in `range` of `file`, whose sizes must all be stated and fit exactly.
    fn list(file: &[u8], range: Range<usize>) -> Vec<Self> {
        let mut nodes = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let id_len = 1 + file[at].leading_zeros() as usize;
            let number = |bytes: &[u8]| bytes.iter().fold(0, |n, &byte| n << 8 | u64::from(byte));
            let id = number(&file[at..at + id_len]);
            let size_at = at + id_len;
            let size_len = 1 + file[size_at].leading_zeros() as usize;
            let size = number(&file[size_at..size_at + size_len]) - (1 << (7 * size_len));
            assert_ne!(size, (1 << (7 * size_len)) - 1, "open size at {at}");
            let start = size_at + size_len;
            let end = start + usize::try_from(size).unwrap();
            assert!(end <= range.end, "the element at {at} runs over");
            nodes.push(Self {
                id: u32::try_from(id).unwrap(),
                at,
                body: start..end,
            });
            at = end;
        }
        nodes
    }

    pub(crate) fn children(&self, file: &[u8]) -> Vec<Self> {
        Self::list(file, self.body.clone())
    }

    /// The value of its only child that is an `id`, as an unsigned integer.
    pub(crate) fn value(&self, file: &[u8], id: Id) -> Option<u64> {
        let children = self.children(file);
        let mut found = children.iter().filter(|child| child.id == id.get());
        let child = found.next()?;
        assert!(found.next().is_none(), "two of {id}");
        Some(
            file[child.body.clone()]
                .iter()
                .fold(0, |n, &byte| n << 8 | u64::from(byte)),
        )
    }

    pub(crate) fn is(&self, id: Id) -> bool {
        self.id == id.get()
    }
}

/// The Segment of a finished file and what is in it.
pub(crate) fn segment(file: &[u8]) -> (Node, Vec<Node>) {
    let top = Node::list(file, 0..file.len());
    assert_eq!(top.len(), 2, "a header and a Segment");
    let children = top[1].children(file);
    (top[1].clone(), children)
}

/// A source with every kind of thing in it that can be copied.
pub(crate) fn rich() -> Bytes {
    let unknown = [0x42, 0x99, 0x81, 7];
    let header = el(
        Id::EBML,
        bytes![
            el(Id::CRC_32, [1, 2, 3, 4]),
            el(Id::DOC_TYPE, "webm"),
            uint(Id::DOC_TYPE_VERSION, 4),
            unknown,
        ],
    );
    let info = el(
        Id::INFO,
        bytes![
            el(Id::CRC_32, [1, 2, 3, 4]),
            uint(Id::TIMESTAMP_SCALE, 500_000),
            el(Id::DURATION, 1e6_f64.to_be_bytes()),
            el(Id::TITLE, "a film"),
            el(Id::MUXING_APP, "other"),
            el(Id::VOID, [0; 9]),
            [0x73, 0xA4, 0x90],
            [9; 16],
        ],
    );
    let first = bytes![
        track(5),
        uint(Id::DEFAULT_DURATION, 20 * MS as u64),
        el(Id::VOID, [0; 200]),
        el(Id::CODEC_PRIVATE, [3; 300]),
        unknown,
    ];
    let second = bytes![
        uint(Id::TRACK_NUMBER, 9),
        uint(Id::TRACK_UID, 78),
        uint(Id::TRACK_TYPE, 2),
        el(Id::CODEC_ID, "A_OPUS"),
        uint(Id::CODEC_DELAY, 6_500_000),
    ];
    let entries = bytes![el(Id::TRACK_ENTRY, first), el(Id::TRACK_ENTRY, second)];
    let group = bytes![
        el(Id::CRC_32, [1, 2, 3, 4]),
        el(Id::REFERENCE_BLOCK, [0xFE]),
        el(Id::BLOCK, block(9, 3, 0b0010, [2, 1, 1, 7, 8, 9])),
        el(Id::VOID, [0; 130]),
        uint(Id::BLOCK_DURATION, 4),
        el(Id::DISCARD_PADDING, [0xFF, 0]),
        el(Id::BLOCK_ADDITIONS, [0; 200]),
    ];
    let one = bytes![
        uint(Id::TIMESTAMP, 1000),
        uint(Id::POSITION, 77),
        simple(5, -40, 0b1000_0000, [1; 200]),
        simple(5, 0, 0b0110, [2, 0x82, 0xBF, 1, 2, 3, 4, 5]),
        simple(5, 40, 0b1001, "z"),
        el(Id::BLOCK_GROUP, group),
    ];
    let two = bytes![
        uint(Id::TIMESTAMP, 90_000),
        uint(Id::PREV_SIZE, 77),
        simple(9, 5, 0b1000_0100, [1, 7, 7]),
        el(Id::BLOCK_GROUP, el(Id::BLOCK, block(5, 6, 0, "key"))),
    ];
    let children = bytes![
        info,
        el(Id::TRACKS, entries),
        el(Id::CHAPTERS, [0xEC, 0x80]),
        el(Id::ATTACHMENTS, [0; 500]),
        el(Id::CLUSTER, one),
        el(Id::CLUSTER, two),
        el(Id::TAGS, "not read"),
    ];
    bytes![header, el(Id::SEGMENT, children)]
}

#[test]
fn nothing_is_lost() {
    let source = rich();
    let events = Read::all(&source);
    let expected = Facts::of(&source, &events);
    assert_eq!((expected.blocks.len(), expected.passed.len()), (6, 3));
    for target in [Target::File, Target::Pipe] {
        let made = copy(&source, target, 0).unwrap();
        let read = Read::all(&made);
        assert_eq!(read.faults().len(), 0);
        assert_eq!(Facts::of(&made, &read), expected, "{target:?}");
        let info = read.info();
        assert_eq!(info.writing_app.as_deref(), Some("test 1"));
        let library = concat!("media-matroska ", env!("CARGO_PKG_VERSION"));
        assert_eq!(info.muxing_app.as_deref(), Some(library));
        let Event::Header(header) = &read[0] else {
            panic!("{:?}", read[0]);
        };
        assert_eq!((header.version, header.read_version), (4, 2));
        assert_eq!(header.other.len(), 4, "{header:?}");
    }
}

/// So a copy of a copy is the same file.
#[test]
fn copying_again_changes_nothing() {
    for target in [Target::File, Target::Pipe] {
        let once = copy(&rich(), target, 0).unwrap();
        assert_eq!(copy(&once, target, 0).unwrap(), once);
    }
}

/// RFC 9559 section 6.3: the lists name every element beside them but the first list, and the
/// second one names Clusters only. Returns what comes after the first and its filler.
pub(crate) fn listed(made: &[u8]) -> Vec<Node> {
    let (segment, children) = segment(made);
    let entries = |seek_head: &Node| -> Vec<(u32, usize)> {
        let seeks = seek_head.children(made);
        let entry = |seek: &Node| {
            assert!(seek.is(Id::SEEK));
            let id = seek.value(made, Id::SEEK_ID).unwrap();
            let position = seek.value(made, Id::SEEK_POSITION).unwrap();
            let at = segment.body.start + usize::try_from(position).unwrap();
            (u32::try_from(id).unwrap(), at)
        };
        seeks.iter().map(entry).collect()
    };
    let is_list = |child: &&Node| child.is(Id::SEEK_HEAD);
    let heads: Vec<_> = children.iter().filter(is_list).collect();
    assert_eq!(heads[0].at, segment.body.start);
    assert!(children[1].is(Id::VOID), "room to add to the list");
    let expected = |clusters: bool| -> Vec<(u32, usize)> {
        let others = children[2..].iter();
        let listed = others.filter(|child| child.is(Id::CLUSTER) == clusters);
        listed.map(|child| (child.id, child.at)).collect()
    };
    assert_eq!(entries(heads[0]), expected(false));
    let in_second = heads.get(1).map(|&head| entries(head));
    assert_eq!(in_second.unwrap_or_default(), expected(true));
    children[2..].to_vec()
}

#[test]
fn seek_heads_list_everything() {
    let made = copy(&rich(), Target::File, 0).unwrap();
    let after = listed(&made);
    let clusters = after.iter().filter(|child| child.is(Id::CLUSTER));
    assert_eq!(clusters.count(), 2);
}

/// Where each index entry points: its track number, time in ticks and duration, checked against
/// the block that is there.
pub(crate) fn cues(file: &[u8]) -> Vec<(u64, u64, Option<u64>)> {
    let (segment, children) = segment(file);
    let Some(cues) = children.iter().find(|child| child.is(Id::CUES)) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for point in cues.children(file) {
        assert!(point.is(Id::CUE_POINT));
        let time = point.value(file, Id::CUE_TIME).unwrap();
        for position in &point.children(file)[1..] {
            assert!(position.is(Id::CUE_TRACK_POSITIONS));
            let value = |id| position.value(file, id);
            let number = value(Id::CUE_TRACK).unwrap();
            let at = value(Id::CUE_CLUSTER_POSITION).unwrap();
            let at = segment.body.start + usize::try_from(at).unwrap();
            let cluster = children.iter().find(|child| child.at == at).unwrap();
            assert!(cluster.is(Id::CLUSTER));
            let blocks = cluster.children(file);
            let block = match value(Id::CUE_RELATIVE_POSITION) {
                Some(inside) => {
                    let at = cluster.body.start + usize::try_from(inside).unwrap();
                    let block = blocks[2..].iter().find(|child| child.at == at);
                    block.expect("a block after the first")
                }
                None => &blocks[1],
            };
            let held = if block.is(Id::SIMPLE_BLOCK) {
                block.clone()
            } else {
                let mut held = block.children(file).into_iter();
                held.rfind(|child| child.is(Id::BLOCK)).unwrap()
            };
            let start = &file[held.body];
            assert_eq!(u64::from(start[0]), 0x80 | number);
            let relative = i16::from_be_bytes([start[1], start[2]]);
            let base = cluster.value(file, Id::TIMESTAMP).unwrap();
            assert_eq!(base.checked_add_signed(relative.into()), Some(time));
            found.push((number, time, value(Id::CUE_DURATION)));
        }
    }
    assert!(found.is_sorted_by_key(|(_, time, _)| *time));
    found
}

/// A file with tracks of these types, numbered from 1, and `SimpleBlock`s given as track, time in
/// milliseconds, and whether it is a keyframe.
pub(crate) fn film(types: &[u64], blocks: &[(u8, i64, bool)]) -> Bytes {
    let entries = (1..).zip(types).map(|(number, &kind)| {
        let fields = bytes![
            uint(Id::TRACK_NUMBER, number),
            uint(Id::TRACK_UID, number),
            uint(Id::TRACK_TYPE, kind),
            el(Id::CODEC_ID, "X"),
        ];
        el(Id::TRACK_ENTRY, fields)
    });
    let entries: Vec<_> = entries.collect();
    let clusters = blocks.iter().map(|&(number, time, key)| {
        let block = simple(number, 0, u8::from(key) << 7, [number]);
        let time = uint(Id::TIMESTAMP, u64::try_from(time).unwrap());
        el(Id::CLUSTER, bytes![time, block])
    });
    let clusters: Vec<_> = clusters.collect();
    file(bytes![
        info(),
        el(Id::TRACKS, entries.concat()),
        clusters.concat()
    ])
}

/// The times in ticks of each Cluster and how many blocks it has.
pub(crate) fn clusters(file: &[u8]) -> Vec<(u64, usize)> {
    let (_, children) = segment(file);
    let clusters = children.iter().filter(|child| child.is(Id::CLUSTER));
    clusters
        .map(|cluster| {
            let time = cluster.value(file, Id::TIMESTAMP).unwrap();
            (time, cluster.children(file).len() - 1)
        })
        .collect()
}

#[test]
fn video_keyframes_are_indexed() {
    let blocks = [
        (1, 0, true),
        (2, 0, true),
        (1, 40, false),
        (1, 80, true),
        (2, 900, true),
        (1, 1000, true),
    ];
    let made = copy(&film(&[1, 2], &blocks), Target::File, 0).unwrap();
    assert_eq!(cues(&made), [(1, 0, None), (1, 80, None), (1, 1000, None)]);
    // The keyframe a second in starts a Cluster, but not the one before it.
    assert_eq!(clusters(&made), [(0, 5), (1000, 1)]);
}

#[test]
fn audio_alone_is_indexed_twice_a_second() {
    let blocks: Vec<_> = (0..60).map(|n| (1, n * 100, true)).collect();
    let made = copy(&film(&[2], &blocks), Target::File, 0).unwrap();
    let times: Vec<_> = cues(&made).into_iter().map(|(_, time, _)| time).collect();
    let expected: Vec<_> = (0..12).map(|n| n * 500).collect();
    assert_eq!(times, expected);
    assert_eq!(clusters(&made), [(0, 50), (5000, 10)]);
}

#[test]
fn subtitles_are_indexed_with_their_durations() {
    let group = |time, text: &str| {
        let block = el(Id::BLOCK, block(6, time, 0, text));
        el(
            Id::BLOCK_GROUP,
            bytes![block, uint(Id::BLOCK_DURATION, 1500)],
        )
    };
    let subtitle = bytes![
        uint(Id::TRACK_NUMBER, 6),
        uint(Id::TRACK_TYPE, 17),
        el(Id::CODEC_ID, "S_TEXT/UTF8"),
    ];
    // Two at once can't share an entry, since both are of the same track.
    let cluster = bytes![
        uint(Id::TIMESTAMP, 0),
        group(20, "a"),
        group(20, "b"),
        group(700, "c")
    ];
    let source = file(bytes![info(), tracks(subtitle), el(Id::CLUSTER, cluster)]);
    let made = copy(&source, Target::File, 0).unwrap();
    let expected = [20, 20, 700].map(|time| (1, time, Some(1500)));
    assert_eq!(cues(&made), expected);
    let (_, children) = segment(&made);
    let index = children.iter().find(|child| child.is(Id::CUES)).unwrap();
    assert_eq!(index.children(&made).len(), 3);
}

/// One entry holds every track's position at a time.
#[test]
fn an_index_entry_covers_tracks_that_share_its_time() {
    let blocks = [(1, 0, true), (2, 0, true), (1, 500, true)];
    let made = copy(&film(&[1, 1], &blocks), Target::File, 0).unwrap();
    assert_eq!(cues(&made).len(), 3);
    let (_, children) = segment(&made);
    let index = children.iter().find(|child| child.is(Id::CUES)).unwrap();
    assert_eq!(index.children(&made).len(), 2);
}

#[test]
fn a_cluster_ends_at_five_megabytes() {
    let big = |time| simple(5, time, 0, vec![0; 2_000_000]);
    let huge = simple(5, 3, 0, vec![0; 6_000_000]);
    let source = blocks(bytes![big(0), big(1), big(2), huge, big(4)]);
    let made = copy(&source, Target::File, 0).unwrap();
    let sizes: Vec<_> = clusters(&made).into_iter().map(|(_, len)| len).collect();
    assert_eq!(sizes, [2, 1, 1, 1]);
}

/// Blocks count from their Cluster in 16 bits.
#[test]
fn a_cluster_ends_where_its_times_do() {
    let source = |blocks: &[(u64, i16)]| {
        let info = el(Id::INFO, uint(Id::TIMESTAMP_SCALE, 1000));
        let clusters = blocks.iter().map(|&(base, time)| {
            let time = simple(5, time, 0, "x");
            el(Id::CLUSTER, bytes![uint(Id::TIMESTAMP, base), time])
        });
        let clusters: Vec<_> = clusters.collect();
        file(bytes![info, tracks(track(5)), clusters.concat()])
    };
    let made = |blocks| copy(&source(blocks), Target::File, 0).unwrap();
    let forward = made(&[(0, 0), (0, i16::MAX), (32_768, 0)]);
    assert_eq!(clusters(&forward), [(0, 2), (32_768, 1)]);
    let back = made(&[(40_000, 0), (7232, 0), (7231, 0)]);
    assert_eq!(clusters(&back), [(40_000, 2), (7231, 1)]);
}

#[test]
fn times_move() {
    let source = blocks(bytes![simple(5, 0, 0x80, "a"), simple(6, 10, 0x80, "b")]);
    let times = |shift| {
        let made = copy(&source, Target::File, shift)?;
        let times: Vec<_> = Read::all(&made).blocks().iter().map(|b| b.pts).collect();
        Ok((times, cues(&made).len()))
    };
    let at = |a, b| vec![Some(a * MS), Some(b * MS)];
    assert_eq!(times(7 * MS), Ok((at(1007, 1017), 2)));
    // Below zero there is no index entry, because its time has no sign.
    assert_eq!(times(-1005 * MS), Ok((at(-5, 5), 1)));
    assert_eq!(times(-33_768 * MS), Ok((at(-32_768, -32_758), 0)));
    assert_eq!(times(-33_769 * MS), Err(WriteError::TimeRange));
    assert_eq!(times(1), Err(WriteError::BetweenTicks));
}

#[test]
fn it_says_how_long_it_lasts() {
    let duration = |file: &[u8]| Read::all(file).info().duration;
    let made = copy(&rich(), Target::File, 0).unwrap();
    // The first block starts at tick 960. The last starts at 90,006 and lasts 20 ms, which is 40 ticks.
    assert_eq!(duration(&made), Some(89_086.0));
    assert_eq!(duration(&copy(&rich(), Target::Pipe, 0).unwrap()), None);

    // Nothing says how long the frame of track 6 lasts, but the source may know better.
    let source = blocks(simple(6, 0, 0x80, "a"));
    let (mut writer, events) = start(&source, Target::File).unwrap();
    let out = writer.take();
    let first = events.blocks()[0].clone();
    let bytes = slice(&source, first.element.range());
    writer.copy(1, 1000 * MS, &first, bytes).unwrap();
    writer.lasts(20_000_000);
    assert_eq!(duration(&finish(out, writer)), Some(20.0));
    let empty = file(bytes![info(), tracks(track(5))]);
    assert_eq!(duration(&copy(&empty, Target::File, 0).unwrap()), None);
}

/// Stopping early leaves a file that can be read up to the last whole Cluster.
#[test]
fn an_unfinished_file_can_be_read() {
    let blocks: Vec<_> = (0..60).map(|n| (1, n * 100, true)).collect();
    let source = film(&[2], &blocks);
    let (mut writer, events) = start(&source, Target::File).unwrap();
    for block in events.blocks() {
        let bytes = slice(&source, block.element.range());
        writer.copy(0, block.pts.unwrap(), block, bytes).unwrap();
    }
    let out = writer.take();
    assert_eq!(Read::all(&out).blocks().len(), 50);
}

#[test]
fn many_tracks_have_wider_numbers() {
    let types = [2; 200];
    let entries = Read::all(&film(&types, &[]));
    assert_eq!(entries.tracks().len(), 200);
    let source = film(&types, &[(1, 0, true), (100, 5, true)]);
    let (mut writer, events) = start(&source, Target::File).unwrap();
    let mut out = writer.take();
    for (track, block) in [(126, 0), (127, 0), (199, 1)] {
        let block = events.blocks()[block];
        let bytes = slice(&source, block.element.range());
        writer.copy(track, 0, block, bytes).unwrap();
    }
    out.extend(writer.take());
    let read = Read::all(&finish(out, writer));
    let tracks: Vec<_> = read.blocks().iter().map(|block| block.track).collect();
    assert_eq!(tracks, [126, 127, 199]);
}

/// The reader passes over a Block that is damaged and one too many. A copy must take the one it
/// reported.
#[test]
fn only_the_block_that_was_read_is_copied() {
    let group = bytes![
        el(Id::BLOCK, ""),
        el(Id::BLOCK, block(5, 0, 0, "good")),
        el(Id::BLOCK, block(5, 1, 0, "extra")),
    ];
    let source = blocks(el(Id::BLOCK_GROUP, group));
    let read = Read::with(&source, Driver::Mapped).events;
    assert_eq!(read.faults().len(), 2);
    let made = copy(&source, Target::File, 0).unwrap();
    let copied = Read::all(&made);
    assert_eq!(copied.faults().len(), 0);
    let frames = frames(&made, copied.blocks()[0]);
    assert_eq!(frames, [(Some(1000 * MS), b"good".to_vec())]);
}

/// Every refusal leaves the writer as it was.
#[test]
fn refusals() {
    let state = bytes![
        el(Id::BLOCK, block(5, 0, 0, "x")),
        el(Id::CODEC_STATE, "new")
    ];
    let source = blocks(bytes![simple(5, 0, 0, "good"), el(Id::BLOCK_GROUP, state)]);
    let (mut writer, events) = start(&source, Target::File).unwrap();
    let (good, state) = (events.blocks()[0], events.blocks()[1]);
    let bytes = |block: &Block| slice(&source, block.element.range());

    // With a Cluster open, there is something to spoil.
    let mut out = writer.take();
    writer.copy(0, 1000 * MS, good, bytes(good)).unwrap();

    let other = file(bytes![
        el(Id::INFO, uint(Id::TIMESTAMP_SCALE, 1000)),
        tracks(track(5)),
        el(
            Id::CLUSTER,
            bytes![uint(Id::TIMESTAMP, 0), simple(5, 0, 0, "good")]
        ),
    ]);
    let other_events = Read::all(&other);
    let scaled = bytes![
        track(5),
        el(Id::TRACK_TIMESTAMP_SCALE, 2.0_f64.to_be_bytes())
    ];
    let scaled = file(bytes![
        info(),
        tracks(scaled),
        el(
            Id::CLUSTER,
            bytes![uint(Id::TIMESTAMP, 0), simple(5, 0, 0, "good")]
        ),
    ]);
    let scaled_events = Read::all(&scaled);

    let not_this = Err(WriteError::NotThis(Id::SIMPLE_BLOCK));
    let short = &bytes(good)[..bytes(good).len() - 1];
    let longer = simple(5, 0, 0, "longer");
    let twice = bytes(good).repeat(2);
    assert_eq!(
        writer.copy(2, 0, good, bytes(good)),
        Err(WriteError::UnknownTrack(2))
    );
    assert_eq!(
        writer.copy(0, 0, state, bytes(state)),
        Err(WriteError::CodecState)
    );
    assert_eq!(
        writer.copy(0, 0, other_events.blocks()[0], bytes(good)),
        Err(WriteError::OtherTicks)
    );
    assert_eq!(
        writer.copy(0, 0, scaled_events.blocks()[0], bytes(good)),
        Err(WriteError::ScaledTrack)
    );
    assert_eq!(writer.copy(0, 0, good, bytes(state)), not_this);
    assert_eq!(writer.copy(0, 0, good, &longer), not_this);
    assert_eq!(writer.copy(0, 0, good, &twice), not_this);
    assert_eq!(writer.copy(0, 0, good, &[]), not_this);
    assert!(matches!(
        writer.copy(0, 0, good, short),
        Err(WriteError::Damaged(_))
    ));
    assert_eq!(
        writer.copy(0, i64::MIN / MS * MS, good, bytes(good)),
        Err(WriteError::TimeRange)
    );
    let mut pass = |id, at, body| writer.pass(&Element { id, at, body });
    assert_eq!(
        pass(Id::CUES, 0, 4..5),
        Err(WriteError::Misplaced(Id::CUES))
    );
    let too_large = Err(WriteError::TooLarge(Id::TAGS));
    assert_eq!(pass(Id::TAGS, 0, 5..u64::MAX), too_large);
    assert_eq!(pass(Id::TAGS, 0, 5..1 << 55), too_large);
    assert_eq!(pass(Id::TAGS, 10, 0..5), too_large);
    assert_eq!(writer.take().len(), 0);

    writer.copy(0, 1001 * MS, good, bytes(good)).unwrap();
    out.extend(writer.take());
    let made = finish(out, writer);
    let both = bytes![simple(5, 0, 0, "good"), simple(5, 1, 0, "good")];
    assert_eq!(made, copy(&blocks(both), Target::File, 0).unwrap());
}

#[test]
fn elements_that_cannot_be_passed() {
    let source = blocks(simple(5, 0, 0, "x"));
    let element = |id| Element {
        id,
        at: 0,
        body: 4..5,
    };
    for target in [Target::File, Target::Pipe] {
        let (mut writer, events) = start(&source, target).unwrap();
        let pass = |writer: &mut Writer, id| writer.pass(&element(id)).map(|_| ());
        let _ = writer.take();
        for id in [Id::CUES, Id::SEEK_HEAD, Id::CLUSTER, Id::VOID, Id::POSITION] {
            assert_eq!(pass(&mut writer, id), Err(WriteError::Misplaced(id)));
        }
        assert_eq!(pass(&mut writer, Id::CHAPTERS), Ok(()));
        let again = Err(WriteError::Duplicate(Id::CHAPTERS));
        assert_eq!(pass(&mut writer, Id::CHAPTERS), again);
        let block = events.blocks()[0];
        let bytes = slice(&source, block.element.range());
        writer.copy(0, 0, block, bytes).unwrap();
        let late = if target == Target::Pipe {
            Err(WriteError::Late(Id::ATTACHMENTS))
        } else {
            Ok(())
        };
        assert_eq!(pass(&mut writer, Id::ATTACHMENTS), late);
        // The list at the front of a file has room for so many. A pipe has no list.
        let tags = (0..100).take_while(|_| pass(&mut writer, Id::TAGS).is_ok());
        let room = if target == Target::Pipe { 100 } else { 42 };
        assert_eq!(tags.count(), room);
    }
}

/// A newer file may hold elements this crate only passes on, so it may not claim to be older.
#[test]
fn a_newer_version_is_kept() {
    let header = bytes![
        el(Id::DOC_TYPE, "matroska"),
        uint(Id::DOC_TYPE_VERSION, 7),
        uint(Id::DOC_TYPE_READ_VERSION, 3),
    ];
    let source = bytes![
        el(Id::EBML, header),
        el(Id::SEGMENT, bytes![info(), tracks(track(5))])
    ];
    let made = Read::all(&copy(&source, Target::File, 0).unwrap());
    let Event::Header(header) = &made[0] else {
        panic!("{:?}", made[0]);
    };
    assert_eq!((header.version, header.read_version), (7, 3));
}

#[test]
fn a_track_that_scales_its_times_is_refused() {
    let entry = |scale: f64| {
        let scale = el(Id::TRACK_TIMESTAMP_SCALE, scale.to_be_bytes());
        Entry::copied(&el(Id::TRACK_ENTRY, bytes![track(5), scale])).map(|_| ())
    };
    assert_eq!(entry(1.0), Ok(()));
    assert_eq!(entry(2.0), Err(WriteError::ScaledTrack));
}

#[test]
fn tracks_that_cannot_share_a_file() {
    let source = film(&[1], &[]);
    let events = Read::all(&source);
    let entry = Entry::copied(slice(&source, events.tracks()[0].element.range())).unwrap();
    let info = events.info();
    let preface = Preface::copied(&ebml(), slice(&source, info.element.range()), "").unwrap();
    let new = |entries: &[Entry]| Writer::new(Target::File, &preface, entries).map(|_| ());
    assert_eq!(new(&[]), Err(WriteError::Missing(Id::TRACK_ENTRY)));
    let twice = [entry.clone(), entry];
    assert_eq!(new(&twice), Err(WriteError::Duplicate(Id::TRACK_UID)));
    let unnamed = bytes![
        uint(Id::TRACK_NUMBER, 1),
        uint(Id::TRACK_TYPE, 1),
        el(Id::CODEC_ID, "X")
    ];
    let unnamed = Entry::copied(&el(Id::TRACK_ENTRY, unnamed)).unwrap();
    assert_eq!(new(&vec![unnamed.clone(); 4096]), Ok(()));
    let many = Err(WriteError::TooMany(Id::TRACK_ENTRY));
    assert_eq!(new(&vec![unnamed; 4097]), many);
}

proptest! {
    /// Whatever the reader makes of a damaged file, the copy says the same about its blocks.
    #[test]
    fn a_damaged_file_is_copied_as_it_was_read(
        which in 0_usize..3,
        pipe in any::<bool>(),
        changes in vec((any::<prop::sample::Index>(), any::<u8>()), 0..6),
    ) {
        let mut source = [varied, detoured, rich][which]();
        for (at, byte) in changes {
            let at = at.index(source.len());
            source[at] = byte;
        }
        let read = Read::with(&source, Driver::Mapped);
        let target = if pipe { Target::Pipe } else { Target::File };
        let timed = read.events.blocks().iter().all(|block| block.pts.is_some());
        if read.events.tracks().is_empty() || !timed {
            return Ok(());
        }
        let made = match copy(&source, target, 0) {
            Ok(made) => made,
            // What the reader reports but one file can't hold.
            Err(
                WriteError::Duplicate(Id::TRACK_UID | Id::CHAPTERS | Id::ATTACHMENTS)
                | WriteError::Late(Id::CHAPTERS | Id::ATTACHMENTS)
                | WriteError::CodecState
                | WriteError::ScaledTrack,
            ) => return Ok(()),
            Err(error) => return Err(TestCaseError::fail(format!("{error:?}"))),
        };
        let copied = Read::with(&made, Driver::Mapped);
        prop_assert_eq!(copied.error, None);
        prop_assert_eq!(Facts::of(&made, &copied.events), Facts::of(&source, &read.events));
        if !pipe {
            cues(&made);
        }
    }
}
