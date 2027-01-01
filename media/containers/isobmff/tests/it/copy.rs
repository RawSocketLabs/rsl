//! Files written from the packets of others.
//!
//! What is expected is put together with this suite's own code, or read back. That other programs
//! agree is for `media/scripts/crosscheck.py` to show, on real files.

use std::ops::Range;

use media_isobmff::{
    Atom, Code, Event, FileType, Gap, Index, Piece, Plan, Preface, Track, TrackPreface, WriteError,
};
use media_types::{Clock, Discard, Edit, Packet, Payload, Span};
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

use crate::build::*;
use crate::made::assembled;
use crate::read::{Driver, Pick, Read, Row, find, row};

/// A file to copy from, and what to change on the way.
struct Source {
    file: Bytes,
    file_type: Option<FileType>,
    events: Vec<Event>,

    /// Those to copy, which can be changed first.
    tracks: Vec<Track>,

    /// All packets, with the place of their track in `tracks`.
    packets: Vec<(u32, Packet)>,
}

impl Source {
    fn new(file: impl Into<Bytes>) -> Self {
        let file = file.into();
        let read = Read::with(&file, Driver::Mapped);
        assert_eq!(read.error, None);
        assert_eq!(read.events.fault_kinds(), []);
        Self::read(file, read.events)
    }

    fn read(file: Bytes, events: Vec<Event>) -> Self {
        let file_type = events.iter().find_map(|event| match event {
            Event::FileType(file_type) => Some(file_type.clone()),
            _ => None,
        });
        let samples = events.samples();
        let packets = samples.iter().flat_map(|samples| samples.packets());
        Self {
            file_type,
            tracks: events.tracks().into_iter().cloned().collect(),
            packets: packets.map(|packet| (packet.track, packet)).collect(),
            events,
            file,
        }
    }

    /// The video track with these tables.
    fn tables(tables: impl AsRef<[u8]>) -> Self {
        Self::new(with_data(&single(&Trak::default().with_tables(tables))))
    }

    fn moov(&self) -> &[u8] {
        let range = self.events.movie().atom.range();
        &self.file[place(range.start)..place(range.end)]
    }

    fn prefaces(&self) -> Result<(Preface, Vec<TrackPreface>), WriteError> {
        let movie = self.events.movie();
        let preface = Preface::copied(self.file_type.as_ref(), movie, self.moov())?;
        let tracks = self.tracks.iter();
        let tracks = tracks.map(|track| TrackPreface::copied(track, movie, self.moov()));
        Ok((preface, tracks.collect::<Result<_, _>>()?))
    }

    fn index(&self) -> Result<Index, WriteError> {
        let (preface, tracks) = self.prefaces()?;
        Index::new(preface, tracks)
    }

    fn plan(&self) -> Result<Plan, WriteError> {
        let mut index = self.index()?;
        for (track, packet) in &self.packets {
            index.add(*track, packet)?;
        }
        index.finish()
    }

    /// The same in fragments. One starts before each of the packets that `breaks` counts, from 0 on.
    fn plan_in_fragments(&self, breaks: &[usize]) -> Result<Plan, WriteError> {
        let (preface, tracks) = self.prefaces()?;
        let mut index = Index::fragmented(preface, tracks)?;
        for (nth, (track, packet)) in self.packets.iter().enumerate() {
            if breaks.contains(&nth) {
                index.start_fragment();
            }
            index.add(*track, packet)?;
        }
        index.finish()
    }

    /// The new file.
    fn copy(&self) -> Bytes {
        let plan = self.plan().expect("it can be copied");
        self.assemble(&plan)
    }

    fn assemble(&self, plan: &Plan) -> Bytes {
        let mut new = Bytes::new();
        let mut bytes = &plan.bytes[..];
        for piece in &plan.pieces {
            new.extend_from_slice(
                bytes
                    .split_off(..piece.new)
                    .expect("no more than there are"),
            );
            let Range { start, end } = piece.range;
            new.extend_from_slice(&self.file[place(start)..place(end)]);
        }
        bytes![new, bytes]
    }
}

fn place(at: u64) -> usize {
    usize::try_from(at).expect("tests run on 64 bits")
}

/// `file` with an `mdat` after it, up to byte 6000, in which no two frames are likely to be the same.
fn with_data(file: &[u8]) -> Bytes {
    let body = file.len() + 8..6000;
    let body: Bytes = body.map(|at| (at * at / 7).to_le_bytes()[0]).collect();
    bytes![file, atom(Code::MDAT, body)]
}

/// Reads a new file, in which nothing may be wrong.
fn read(file: &[u8]) -> Vec<Event> {
    let events = Read::all(file);
    assert_eq!(events.fault_kinds(), []);
    events
}

/// The contents of the first atom with this code in `file`, however deep.
fn contents(file: &[u8], code: Code) -> &[u8] {
    let at = place(find(file, code));
    let size = u32::from_be_bytes(file[at..at + 4].try_into().unwrap());
    &file[at + 8..at + size as usize]
}

fn has(file: &[u8], code: Code) -> bool {
    file.windows(4).any(|four| *four == code.0)
}

fn codes(atoms: &[Atom]) -> Vec<Code> {
    atoms.iter().map(|atom| atom.code).collect()
}

/// Every byte of a small file: the tables are made anew, durations follow from them, and the rest is as
/// it was.
#[test]
fn a_whole_file() {
    let source = Source::tables(four());
    let start = words(&[0, 0, 0, 1000, 100]);
    let mvhd = atom(
        Code::MVHD,
        bytes![start, [0; 16], words(&MATRIX), [0; 24], words(&[8])],
    );
    let tkhd = words(&[1, 0, 0, 7, 0, 100]);
    let size = words(&[640 << 16, (360 << 16) + 0x8000]);
    let head = |frames: u32| {
        let trak = Trak {
            tkhd: atom(Code::TKHD, bytes![tkhd, [0; 16], words(&MATRIX), size]),
            ..Trak::default()
        };
        // `mdhd` comes before what was kept, as it did.
        let media = bytes![words(&[0, 0, 0, 600, 60]), 0x55C4u16.to_be_bytes(), [0; 2]];
        let trak = Trak {
            mdhd: atom(Code::MDHD, media),
            ..trak
        };
        let trak = trak.with_tables(bytes![
            table(Code::STTS, &[[2, 10], [2, 20]]),
            table(Code::STSC, &[[1, 4, 1]]),
            sizes(&[1, 2, 3, 4]),
            table(Code::STCO, &[[frames]]),
        ]);
        let moov = atom(Code::MOOV, bytes![mvhd, trak.bytes()]);
        bytes![ftyp(), moov, words(&[8 + 10]), Code::MDAT.0]
    };
    let frames = u32::try_from(head(0).len()).unwrap();
    let plan = source.plan().unwrap();
    assert_eq!(plan.bytes, head(frames));
    let pieces = [(head(frames).len(), 1000..1003), (0, 2000..2007)].map(|(new, range)| Piece {
        new,
        track: 0,
        range,
    });
    assert_eq!(plan.pieces, pieces);
    assert_eq!((plan.left_out.len(), plan.gaps.len()), (0, 0));
    // A copy of the copy is the same.
    let copy = source.assemble(&plan);
    assert_eq!(Source::new(copy.clone()).copy(), copy);
}

/// Everything about samples that the tables can say comes back.
#[test]
fn what_samples_say_is_kept() {
    let source = Source::tables(bytes![
        four(),
        table(Code::STSS, &[[1], [3]]),
        table(Code::CTTS, &[[1, 20], [2, 0], [1, 10]]),
    ]);
    let copy = source.copy();
    let frames = copy.len() as u64 - 10;
    let expected: [Row; 4] = [
        (20, 0, 10, frames, 1, true),
        (10, 10, 10, frames + 1, 2, false),
        (20, 20, 20, frames + 3, 3, true),
        (50, 40, 20, frames + 6, 4, false),
    ];
    assert_eq!(read(&copy).rows(), expected);
    assert_eq!(copy[place(frames)..][3..], source.file[2000..2007]);
}

/// Version 0 can't hold negative shifts in MP4. `QuickTime` has nothing else, and there it can.
#[test]
fn negative_shifts() {
    let shifted = bytes![four(), table(Code::CTTS, &[[4, (-5i32).cast_unsigned()]])];
    let trak = Trak::default().with_tables(shifted);
    let quicktime = atom(Code::FTYP, b"qt  \0\0\0\0qt  ");
    for (start, version) in [(ftyp(), 1), (quicktime, 0), (Bytes::new(), 0)] {
        let source = Source::new(with_data(&bytes![start, moov(trak.bytes())]));
        let copy = source.copy();
        assert_eq!(contents(&copy, Code::CTTS)[0], version);
        assert_eq!(read(&copy).rows()[0].0, -5);
        assert_eq!(has(&copy, Code::FTYP), source.file_type.is_some());
    }
}

/// Four frames of one track, and three of another, the last of which has another setup.
fn two_tracks() -> Source {
    let other = Trak {
        tkhd: Trak::tkhd(9),
        stsd: Trak::stsd(bytes![picture(code("avc1"), ""), picture(code("hvc1"), "")]),
        ..Trak::default()
    };
    let other = other.with_tables(bytes![
        table(Code::STTS, &[[3, 10]]),
        table(Code::STSC, &[[1, 1, 1], [3, 1, 2]]),
        sizes(&[5, 5, 5]),
        table(Code::STCO, &[[3000], [3005], [3010]]),
    ]);
    let traks = bytes![Trak::default().with_tables(four()).bytes(), other.bytes()];
    let mut source = Source::new(with_data(&file(traks)));
    source.packets[1..5].rotate_right(1);
    source
}

/// Two tracks take turns, and each stretch of one is a chunk of its own.
#[test]
fn tracks_take_turns() {
    let source = two_tracks();
    let copy = source.copy();
    let plan = source.plan().unwrap();
    // One of track 0, one of track 1, three of track 0, two of track 1 with a setup each.
    let ranges = plan
        .pieces
        .iter()
        .map(|piece| (piece.track, piece.range.clone()));
    let expected = [
        (0, 1000..1001),
        (1, 3000..3005),
        (0, 1001..1003),
        (0, 2000..2007),
        (1, 3005..3015),
    ];
    assert_eq!(ranges.collect::<Vec<_>>(), expected);
    let events = read(&copy);
    let samples = events.samples();
    let first: Vec<_> = samples[1].packets().map(|packet| packet.setup).collect();
    assert_eq!(first, [0, 0, 1]);
    for (track, old) in [(0, 0..4), (1, 4..7)] {
        let new = samples[track]
            .packets()
            .map(|packet| bytes_of(&copy, &packet));
        let own = source
            .packets
            .iter()
            .filter(|(at, _)| *at as usize == track);
        let own = own.map(|(_, packet)| bytes_of(&source.file, packet));
        assert!(new.eq(own), "track {track}, packets {old:?}");
    }
}

/// All samples of a track in a fragment have one setup, so another one takes another fragment. In each of them the
/// frames of a track are together.
#[test]
fn another_setup_starts_a_fragment() {
    let source = two_tracks();
    let plan = source.plan_in_fragments(&[]).unwrap();
    let pieces = plan.pieces.iter();
    let ranges = pieces.map(|piece| (piece.track, piece.range.clone(), piece.new > 0));
    let expected = [
        (0, 1000..1003, true),
        (0, 2000..2007, false),
        (1, 3000..3010, false),
        (1, 3010..3015, true),
    ];
    assert_eq!(ranges.collect::<Vec<_>>(), expected);
    let copy = source.assemble(&plan);
    let events = read(&copy);
    let samples = events.samples();
    let packets = samples.iter().flat_map(|samples| samples.packets());
    let told = |packet: &Packet, file: &[u8]| {
        let bytes = bytes_of(file, packet).to_vec();
        (
            packet.track,
            packet.setup,
            packet.pts,
            packet.duration,
            bytes,
        )
    };
    let mut new: Vec<_> = packets.map(|packet| told(&packet, &copy)).collect();
    let old = source.packets.iter();
    let mut old: Vec<_> = old.map(|(_, packet)| told(packet, &source.file)).collect();
    // The order of the tracks is another one.
    new.sort_by_key(|packet| packet.0);
    old.sort_by_key(|packet| packet.0);
    assert_eq!(new, old);
}

fn bytes_of<'a>(file: &'a [u8], packet: &Packet) -> &'a [u8] {
    let range = packet.payload.ranges().next().unwrap();
    &file[place(range.start)..place(range.end)]
}

/// A reader has to take in a chunk to skip in it, so none gets very large.
#[test]
fn chunks_have_a_limit() {
    let half = 1 << 19;
    let source = Source::new(single(&Trak::default().with_tables(bytes![
        table(Code::STTS, &[[5, 10]]),
        table(Code::STSC, &[[1, 5, 1]]),
        sizes(&[half, half, half, 3 * half, 1]),
        table(Code::STCO, &[[1000]]),
    ])));
    let head = source.plan().unwrap().bytes;
    let rows = words(&[0, 2, 1, 2, 1, 2, 1, 1]);
    assert_eq!(contents(&head, Code::STSC), rows);
    assert_eq!(contents(&head, Code::STCO)[..8], words(&[0, 4]));
}

/// From 4 GiB on, places in the file take 64 bits.
#[test]
fn large_files() {
    let big = |list: &[u32]| {
        let count = u32::try_from(list.len()).unwrap();
        let places: Vec<_> = (0..count).map(|nth| [1000 + nth]).collect();
        let source = Source::new(single(&Trak::default().with_tables(bytes![
            table(Code::STTS, &[[count, 10]]),
            table(Code::STSC, &[[1, 1, 1]]),
            sizes(list),
            table(Code::STCO, &places),
        ])));
        source.plan().unwrap().bytes
    };
    let short = big(&[2]).len() as u64;
    let most = u32::MAX - u32::try_from(short).unwrap();
    let head = big(&[most]);
    assert_eq!(head.len() as u64, short);
    assert_eq!(head[head.len() - 8..], bytes![words(&[most + 8]), "mdat"]);
    // One byte more, so many that the frames alone would just fit, and far more.
    for list in [
        &[most + 1][..],
        &[u32::MAX - 8],
        &[u32::MAX - 7],
        &[u32::MAX; 3],
    ] {
        let head = big(list);
        let size: u64 = list.iter().map(|&size| u64::from(size)).sum();
        let start = bytes![words(&[1]), "mdat", (size + 16).to_be_bytes()];
        assert_eq!(head[head.len() - 16..], start);
        let mut places = words(&[0, u32::try_from(list.len()).unwrap()]);
        let mut at = head.len() as u64;
        for &size in list {
            places.extend(at.to_be_bytes());
            at += u64::from(size);
        }
        assert_eq!(contents(&head, Code::CO64), places);
        assert!(!has(&head, Code::STCO));
    }
}

/// Times over 32 bits need the longer layout of each header, and leave the rest of it alone.
#[test]
fn long_tracks() {
    let hour = u32::MAX;
    let source = Source::new(single(&Trak::default().with_tables(bytes![
        table(Code::STTS, &[[1, hour], [1, 1]]),
        table(Code::STSC, &[[1, 2, 1]]),
        sizes(&[1, 1]),
        table(Code::STCO, &[[1000]]),
    ])));
    let head = source.plan().unwrap().bytes;
    let events = read(&bytes![head, [0; 2]]);
    let track = events.track();
    assert_eq!(track.duration, Some(1 << 32));
    assert_eq!((track.width, track.height, track.id), (640.0, 360.5, 7));
    let old = source.events.track();
    assert_eq!((track.matrix, &track.language), (old.matrix, &old.language));
    let movie = events.movie();
    // In milliseconds, rounded up.
    let milliseconds = 7_158_278_827u64;
    assert_eq!(movie.duration, Some(milliseconds));
    let tkhd = contents(&head, Code::TKHD);
    assert_eq!(
        (tkhd[0], &tkhd[28..36]),
        (1, &milliseconds.to_be_bytes()[..])
    );
    assert_eq!(movie.matrix, source.events.movie().matrix);
}

/// Headers come in two layouts, and the times in them are kept in either.
#[test]
fn headers_with_long_times() {
    for (created, version) in [(5u64, 0), (1 << 33, 1)] {
        let long = |middle: &[u32], rest: Bytes| {
            let times = bytes![created.to_be_bytes(), 6u64.to_be_bytes()];
            bytes![
                [1, 0, 0, 3],
                times,
                words(middle),
                77u64.to_be_bytes(),
                rest
            ]
        };
        let size = words(&[640 << 16, 360 << 16]);
        let trak = Trak {
            tkhd: atom(
                Code::TKHD,
                long(&[7, 0], bytes![[0; 16], words(&MATRIX), size]),
            ),
            mdhd: atom(Code::MDHD, long(&[600], bytes![[0x55, 0xC4, 0, 0]])),
            ..Trak::default()
        };
        // Six times that QuickTime programs use, and the next ID.
        let rest = bytes![
            [0; 16],
            words(&MATRIX),
            words(&[1, 2, 3, 4, 5, u32::MAX, 9])
        ];
        let mvhd = atom(Code::MVHD, long(&[1000], rest));
        let moov = atom(Code::MOOV, bytes![mvhd, trak.with_tables(four()).bytes()]);
        let mut source = Source::new(with_data(&bytes![ftyp(), moov]));
        // A length that needs another clock.
        source.tracks[0].timing.edits = vec![play(0, span(1, 3000))];
        let head = source.plan().unwrap().bytes;
        for code in [Code::MVHD, Code::TKHD, Code::MDHD] {
            let new = contents(&head, code);
            assert_eq!(new[..4], [version, 0, 0, 3], "{code}");
            let times = if version == 1 {
                bytes![created.to_be_bytes(), 6u64.to_be_bytes()]
            } else {
                words(&[5, 6])
            };
            assert_eq!(new[4..4 + times.len()], times, "{code}");
        }
        let mvhd = contents(&head, Code::MVHD);
        assert_eq!(mvhd[mvhd.len() - 28..], words(&[3, 6, 9, 12, 15, 0, 8]));
        let events = read(&bytes![head, [0; 10]]);
        assert_eq!(
            (events.movie().duration, events.track().duration),
            (Some(1), Some(60))
        );
    }
}

/// Things this crate does not read may still matter to others.
#[test]
fn other_atoms_are_kept() {
    let udta = |text: &str| atom(Code::UDTA, text);
    let mut trak = Trak::default().with_tables(four());
    trak.edts = udta("in trak");
    trak.hdlr = bytes![trak.hdlr, udta("in mdia")];
    let source = Source::new(with_data(&file(bytes![
        atom(Code::UUID, [7; 20]),
        trak.bytes(),
        udta("in moov")
    ])));
    let plan = source.plan().unwrap();
    assert_eq!(codes(&plan.left_out), []);
    let moov = contents(&plan.bytes, Code::MOOV);
    for kept in [
        udta("in trak"),
        udta("in mdia"),
        udta("in moov"),
        atom(Code::UUID, [7; 20]),
        trak.hdlr.clone(),
        atom(Code::DINF, &trak.dref),
        trak.stsd.clone(),
    ] {
        let count = moov.windows(kept.len()).filter(|part| **part == kept);
        assert_eq!(count.count(), 1);
    }
}

/// Something done to the packets of a file.
type Change = fn(&mut Vec<(u32, Packet)>);

/// Some atoms count samples, so they are right only as long as the samples are the same.
#[test]
fn atoms_about_samples() {
    let extra = bytes![
        atom(code("sdtp"), [0, 0, 0, 0, 1, 2, 3, 4]),
        atom(Code::SAIZ, [0; 9]),
        atom(Code::SAIO, [0; 8]),
    ];
    let source = || Source::tables(bytes![four(), extra]);
    let whole = source().plan().unwrap();
    assert!(has(&whole.bytes, code("sdtp")));
    assert_eq!(codes(&whole.left_out), [Code::SAIZ, Code::SAIO]);
    assert!(!has(&whole.bytes, Code::SAIZ));

    // One fewer at the end, one fewer at the start, two that differ, one more.
    let changes: [Change; 6] = [
        |packets| packets.truncate(3),
        |packets| *packets = packets.split_off(1),
        |packets| packets[1].1.key = false,
        |packets| packets[2].1.payload = Payload::contiguous(1003, 3).unwrap(),
        // It starts where the third does, and has as many bytes.
        |packets| {
            let payload = Payload::of_pieces([2000..2001, 2500..2502]);
            packets[2].1.payload = payload.unwrap();
        },
        |packets| {
            let mut next = packets[3].1.clone();
            next.dts = Some(60);
            next.pts = Some(60);
            packets.push((0, next));
        },
    ];
    for (number, change) in changes.into_iter().enumerate() {
        let mut source = source();
        change(&mut source.packets);
        let plan = source.plan().unwrap();
        let expected = [code("sdtp"), Code::SAIZ, Code::SAIO];
        assert_eq!(codes(&plan.left_out), expected, "change {number}");
        assert_eq!(plan.left_out[0].at, find(&source.file, code("sdtp")));
        assert!(!has(&plan.bytes, code("sdtp")));
    }
}

/// A track may name others that are not copied.
#[test]
fn references_to_tracks() {
    let tref = |children: &[Bytes]| atom(Code::TREF, children.concat());
    let list = |name: &str, ids: &[u32]| numbers(code(name), ids);
    let with = |id, references: Bytes| Trak {
        tkhd: Trak::tkhd(id),
        edts: references,
        ..Trak::default()
    };
    let chapters = tref(&[
        list("chap", &[8]),
        list("tmcd", &[8, 9]),
        list("cdsc", &[9]),
    ]);
    let traks = [
        with(7, chapters),
        with(8, tref(&[list("sync", &[8])])),
        with(9, Bytes::new()),
    ];
    let traks: Bytes = traks.iter().flat_map(Trak::bytes).collect();
    let mut source = Source::new(file(traks));
    assert_eq!(codes(&source.plan().unwrap().left_out), []);

    source.tracks.remove(1);
    let plan = source.plan().unwrap();
    assert_eq!(codes(&plan.left_out), [code("chap"), code("tmcd")]);
    let left = [list("tmcd", &[9]), list("cdsc", &[9])].concat();
    assert_eq!(contents(&plan.bytes, Code::TREF), left);

    source.tracks = source.events.tracks()[1..2]
        .iter()
        .map(|&track| track.clone())
        .collect();
    source.tracks[0].index = 1;
    assert_eq!(codes(&source.plan().unwrap().left_out), []);
    source.tracks = source.events.tracks()[..1]
        .iter()
        .map(|&track| track.clone())
        .collect();
    let plan = source.plan().unwrap();
    assert!(!has(&plan.bytes, Code::TREF));
    assert_eq!(plan.left_out.len(), 3);
}

/// A run of samples from tick `start` on, in a fragment whose data is at byte `at`.
fn fragment(start: u32, at: u32, count: u32) -> Bytes {
    moof(traf(bytes![
        numbers(Code::TFHD, &[1, 7, 0, 0]),
        numbers(Code::TFDT, &[0, start]),
        numbers(Code::TRUN, &[1, count, at]),
    ]))
}

/// The track says once where it starts, so a file that starts late needs an edit to say so.
#[test]
fn fragments_become_plain() {
    let brands = atom(Code::FTYP, b"dash\0\0\0\x01iso6avc1cmfcmp41");
    let file = fragmented(bytes![fragment(60, 3000, 2), fragment(80, 4000, 1)]);
    let source = Source::new(with_data(&bytes![brands, file[ftyp().len()..]]));
    let copy = source.copy();
    let brands = atom(Code::FTYP, b"iso6\0\0\0\x01iso6avc1mp41");
    assert_eq!(copy[..brands.len()], brands);
    assert!(!has(&copy, Code::MVEX) && !has(&copy, Code::MOOF));
    let events = read(&copy);
    let frames = copy.len() as u64 - 15;
    let expected = [
        (0, 0, 10, frames, 5, false),
        (10, 10, 10, frames + 5, 5, false),
        (20, 20, 10, frames + 10, 5, false),
    ];
    assert_eq!(events.rows(), expected);
    let milliseconds = |ticks| Span::new(ticks, Clock::per_second(1000));
    let edits = [
        Edit::Empty(milliseconds(100)),
        Edit::Play {
            start: 0,
            length: Some(milliseconds(50)),
        },
    ];
    assert_eq!(events.track().timing.edits, edits);
    assert_eq!(events.movie().duration, Some(150));
    assert_eq!(contents(&copy, Code::TKHD)[20..24], words(&[150]));
    assert_eq!(events.track().duration, Some(30));
}

/// Samples of 10 ticks from tick `start` on, that are presented this much later than they decode.
fn shifted_fragment(start: u32, shifts: &[i32]) -> Bytes {
    let count = u32::try_from(shifts.len()).unwrap();
    let shifts: Bytes = shifts.iter().flat_map(|by| by.to_be_bytes()).collect();
    moof(traf(bytes![
        numbers(Code::TFHD, &[0, 7]),
        numbers(Code::TFDT, &[0, start]),
        atom(Code::TRUN, bytes![[1, 0, 8, 0], words(&[count]), shifts]),
    ]))
}

/// Brands of fragments go, and what the new file is follows from what is left.
#[test]
fn brands_without_fragments() {
    let cases: [(&[u8], &[u8], u8); 4] = [
        // With none left, the one that every reader knows.
        (b"msdh\0\0\0\0msdhmsix", b"isom\0\0\0\0isom", 1),
        (b"3gp6\0\0\0\x023gp6dash", b"3gp6\0\0\0\x023gp6", 1),
        (b"cmfc\0\0\0\0cmfcM4V mp42", b"M4V \0\0\0\0M4V mp42", 1),
        (b"cmfc\0\0\0\0cmfcqt  ", b"qt  \0\0\0\0qt  ", 0),
    ];
    for (old, new, version) in cases {
        let file = fragmented(shifted_fragment(0, &[-5]));
        let file = bytes![atom(Code::FTYP, old), file[ftyp().len()..]];
        let source = Source::new(with_data(&file));
        let copy = source.copy();
        assert_eq!(copy[..8 + new.len()], atom(Code::FTYP, new));
        assert_eq!(contents(&copy, Code::CTTS)[0], version);
        assert_eq!(read(&copy).rows()[0].0, -5);
    }
}

/// Pictures may be shown before the first one decodes, and then those are what the file starts with.
#[test]
fn shown_before_the_first_decodes() {
    let copy = |start: u32, shifts: [i32; 4]| {
        let source = Source::new(fragmented(shifted_fragment(start, &shifts)));
        let events = read(&source.copy());
        let times: Vec<_> = events.rows().iter().map(|row| (row.0, row.1)).collect();
        (times, events.track().timing.edits.clone())
    };
    // The first thing shown is at 50 of 600, or 250 of 3000.
    let times = vec![(10, 0), (0, 10), (30, 20), (40, 30)];
    let edits = vec![Edit::Empty(span(250, 3000)), play(0, span(250, 3000))];
    assert_eq!(copy(60, [0, -20, 0, 0]), (times, edits));
    // What is before 0 was not shown, and still is not.
    let times = vec![(-5, 0), (5, 10), (20, 20), (30, 30)];
    assert_eq!(copy(5, [-10, -10, -5, -5]), (times.clone(), vec![]));
    assert_eq!(copy(0, [-5, -5, 0, 0]), (times, vec![]));
}

/// Four samples of 10 ticks, of which the first decodes at tick `start`, with these edits.
fn edited(start: i64, edits: &[Edit]) -> Result<(u32, Vec<Edit>), WriteError> {
    let mut source = Source::tables(bytes![
        table(Code::STTS, &[[4, 10]]),
        table(Code::STSC, &[[1, 4, 1]]),
        alike(2, 4),
        table(Code::STCO, &[[1000]]),
    ]);
    for (_, packet) in &mut source.packets {
        packet.dts = packet.dts.map(|dts| dts + start);
        packet.pts = packet.pts.map(|pts| pts + start);
    }
    source.tracks[0].timing.edits = edits.to_vec();
    let copy = source.assemble(&source.plan()?);
    let events = read(&copy);
    let dts: Vec<_> = events.rows().iter().map(|row| row.1).collect();
    assert_eq!(dts, [0, 10, 20, 30]);
    let clock = events.movie().clock.ticks_per_second();
    Ok((clock, events.track().timing.edits.clone()))
}

fn play(start: i64, length: impl Into<Option<Span>>) -> Edit {
    let length = length.into();
    Edit::Play { start, length }
}

/// `ticks` of a clock with `rate`.
const fn span(ticks: u64, rate: u32) -> Span {
    Span::new(ticks, Clock::per_second(rate))
}

#[test]
fn edits_move_with_the_packets() {
    // The track has 600 ticks a second and the movie 1000, so 3 ticks are 5.
    let long = |ticks| span(ticks, 1000);
    let held = |at| Edit::Hold {
        at,
        length: long(8),
    };
    let cases: [(i64, &[Edit], u32, &[Edit]); 15] = [
        (0, &[], 1000, &[]),
        // Two halves of the track that swap places.
        (
            0,
            &[play(20, long(20)), play(0, long(20))],
            1000,
            &[play(20, long(20)), play(0, long(20))],
        ),
        // A cut: packets from tick 600 on, shown from 610 on.
        (600, &[play(612, long(30))], 1000, &[play(12, long(30))]),
        // Times below zero are not shown even if nothing says so. The length is what is left.
        (-6, &[], 3000, &[play(6, span(170, 3000))]),
        // An edit that starts before the first packet waits for it.
        (
            30,
            &[play(0, long(80))],
            1000,
            &[Edit::Empty(long(50)), play(0, long(30))],
        ),
        (30, &[play(0, long(50))], 1000, &[Edit::Empty(long(50))]),
        (30, &[play(0, long(5))], 1000, &[Edit::Empty(long(5))]),
        // One that holds what is on before the first packet shows nothing.
        (30, &[held(29)], 1000, &[Edit::Empty(long(8))]),
        (30, &[held(30)], 1000, &[held(0)]),
        // Without a length it goes on to the last thing shown, which 1000 ticks can't tell exactly.
        (0, &[play(10, None)], 1000, &[play(10, long(50))]),
        (0, &[play(9, None)], 3000, &[play(9, span(155, 3000))]),
        (0, &[play(50, None)], 1000, &[play(50, long(0))]),
        // Below zero only what an edit starts at is shown.
        (-20, &[play(-20, long(40))], 1000, &[play(0, long(40))]),
        (-20, &[play(-14, long(40))], 1000, &[play(6, long(40))]),
        (
            5,
            &[
                Edit::Empty(long(7)),
                held(15),
                Edit::Scaled {
                    start: 5,
                    length: Some(long(9)),
                    rate: -0x8000,
                },
            ],
            1000,
            &[
                Edit::Empty(long(7)),
                held(10),
                Edit::Scaled {
                    start: 0,
                    length: Some(long(9)),
                    rate: -0x8000,
                },
            ],
        ),
    ];
    for (start, edits, clock, expected) in cases {
        let found = edited(start, edits);
        assert_eq!(
            found,
            Ok((clock, expected.to_vec())),
            "{edits:?} at {start}"
        );
    }
}

#[test]
fn edits_that_can_not_be_stated() {
    let length = span(5, 1000);
    let scaled = |length| Edit::Scaled {
        start: 0,
        length,
        rate: 0x2_0000,
    };
    assert_eq!(edited(30, &[scaled(Some(length))]), Err(WriteError::Edit));
    assert_eq!(edited(0, &[scaled(None)]), Err(WriteError::Edit));
    // Two large primes have no small common multiple, and ffmpeg takes clocks for signed numbers.
    let primes = [2_147_483_647, 2_147_483_629];
    let lengths = primes.map(|prime| play(0, span(1, prime)));
    assert_eq!(edited(0, &lengths), Err(WriteError::Clock));
    let large = play(0, span(1, 4_294_967_291));
    assert_eq!(edited(0, &[large]), Err(WriteError::Clock));
    // One alone does without the clock of the source.
    assert_eq!(
        edited(0, &lengths[..1]),
        Ok((primes[0], lengths[..1].to_vec()))
    );
}

/// Long edits take the longer layout, and so does `tkhd`.
#[test]
fn long_edits() {
    let long = span(1 << 33, 1000);
    for edit in [
        play(0, long),
        Edit::Empty(long),
        play(1 << 33, span(1, 1000)),
    ] {
        assert_eq!(edited(0, &[edit]), Ok((1000, vec![edit])));
    }
}

/// A file without fragments has one time where a track starts, so what is between packets has to go to
/// the one before.
#[test]
fn gaps() {
    let run = |starts: [u32; 3]| {
        let parts = starts.map(|start| fragment(start, 3000, 2));
        Source::new(with_data(&fragmented(parts.concat())))
    };
    let source = run([0, 25, 40]);
    let plan = source.plan().unwrap();
    let gap = |at, ticks| Gap {
        track: 0,
        at,
        ticks,
    };
    assert_eq!(plan.gaps, [gap(20, 5), gap(45, -5)]);
    let copy = source.assemble(&plan);
    let rows: Vec<_> = read(&copy)
        .rows()
        .iter()
        .map(|row| (row.1, row.2))
        .collect();
    let expected = [(0, 10), (10, 15), (25, 10), (35, 5), (40, 10), (50, 10)];
    assert_eq!(rows, expected);

    assert_eq!(run([0, 9, 40]).plan(), Err(WriteError::Backwards));
    let mut text = run([0, 25, 40]);
    let kind = place(find(&text.file, Code::HDLR)) + 16;
    text.file[kind..kind + 4].copy_from_slice(b"text");
    let events = Read::with(&text.file, Driver::Mapped).events;
    let text = Source::read(text.file, events);
    assert_eq!(text.plan(), Err(WriteError::Gap));
    // Not even where a fragment ends.
    assert_eq!(text.plan_in_fragments(&[2]), Err(WriteError::Gap));
}

/// `count` stereo frames of 16 bits, each lasting a tick, after `entry`.
fn uncompressed(count: u32, stsz: &Bytes) -> Source {
    let trak = Trak::sound(sound(code("sowt"), 2, 16, "")).with_tables(bytes![
        table(Code::STTS, &[[count, 1]]),
        table(Code::STSC, &[[1, count, 1]]),
        stsz,
        table(Code::STCO, &[[1000]]),
    ]);
    Source::new(with_data(&single(&trak)))
}

#[test]
fn uncompressed_sound() {
    for stated in [1, 4] {
        let mut source = uncompressed(1100, &alike(stated, 1100));
        assert_eq!(source.packets.len(), 2);
        let copy = source.copy();
        assert_eq!(contents(&copy, Code::STSZ), words(&[0, 4, 1100]));
        assert_eq!(contents(&copy, Code::STTS), words(&[0, 1, 1100, 1]));
        assert_eq!(read(&copy).samples()[0].sample_count(), 1100);

        // Only the last sample before a gap lasts longer.
        source.packets[1].1.dts = Some(1029);
        source.packets[1].1.pts = Some(1029);
        let rows = read(&source.copy()).rows();
        let rows: Vec<_> = rows.iter().map(|row| (row.1, row.2, row.4)).collect();
        assert_eq!(rows, [(0, 1023, 4092), (1023, 6, 4), (1029, 76, 304)]);

        let (_, packet) = &mut source.packets[0];
        packet.duration = Some(1023);
        assert_eq!(source.plan(), Err(WriteError::UnevenSound));
        let (_, packet) = &mut source.packets[0];
        packet.duration = Some(2048);
        let good = packet.clone();
        packet.payload = Payload::contiguous(1000, 4095).unwrap();
        assert_eq!(source.plan(), Err(WriteError::UnevenSound));
        let mut index = source.index().unwrap();
        assert!(index.add(0, &source.packets[0].1).is_err());
        index.add(0, &good).unwrap();
        source.packets = vec![(0, good)];
        assert_eq!(index.finish(), source.plan());
    }
    // Where each has a size of its own, a reader takes them one by one, and still does.
    let source = uncompressed(3, &sizes(&[4, 4, 4]));
    let copy = source.copy();
    assert_eq!(contents(&copy, Code::STSZ), words(&[0, 0, 3, 4, 4, 4]));
    assert_eq!(read(&copy).rows().len(), 3);
}

/// Sound in fragments, with these as the size and duration of each sample.
fn sound_fragment(entry: Bytes, rows: &[[u32; 2]]) -> Source {
    let trak = Trak {
        mdhd: Trak::mdhd(48_000),
        ..Trak::sound(entry)
    };
    let rows: Vec<_> = rows.iter().map(|&[size, ticks]| [ticks, size]).collect();
    let count = u32::try_from(rows.len()).unwrap();
    let run = bytes![words(&[0x301, count, 2000]), words(rows.as_flattened())];
    let run = traf(bytes![
        numbers(Code::TFHD, &[0x2_0000, 7]),
        numbers(Code::TFDT, &[0, 0]),
        atom(Code::TRUN, run),
    ]);
    let head = file(bytes![trak.bytes(), atom(Code::MVEX, trex())]);
    Source::new(with_data(&bytes![head, moof(run)]))
}

/// Time, duration and size of each packet.
fn lasting(rows: &[Row]) -> Vec<(i64, u64, u64)> {
    rows.iter().map(|row| (row.1, row.2, row.4)).collect()
}

/// There a packet can last longer than its sound, which must not become slower.
#[test]
fn uncompressed_sound_in_fragments() {
    let entry = sound(code("sowt"), 2, 16, "");
    let source = sound_fragment(entry, &[[400, 100], [400, 250], [400, 99], [400, 0]]);
    let plan = source.plan().unwrap();
    let gap = |at, ticks| Gap {
        track: 0,
        at,
        ticks,
    };
    assert_eq!(plan.gaps, [gap(200, 150), gap(450, -1)]);
    let copy = source.assemble(&plan);
    let rows = [(0, 199, 796), (199, 151, 4), (350, 99, 396), (449, 0, 404)];
    assert_eq!(lasting(&read(&copy).rows()), rows);
}

/// If samples in a fragment say how large they are, they need no other explanation.
#[test]
fn other_sound_in_fragments() {
    let layout = words(&[64, 34, 68, 2]);
    let grouped = longer_sound(code("ima4"), 1, [2, 16], 0, layout);
    let unclear = sound(code("raw "), 1, 0, "");
    for entry in [grouped, unclear] {
        let source = sound_fragment(entry, &[[68, 64], [136, 128], [68, 64]]);
        let plan = source.plan().unwrap();
        assert_eq!(plan.gaps, []);
        let copy = source.assemble(&plan);
        assert_eq!(lasting(&read(&copy).rows()), lasting(&source.events.rows()));
    }
}

/// A few bytes can stand for gigabytes of tables.
#[test]
fn tables_have_a_limit() {
    let entry = sound(code("sowt"), 2, 16, "");
    let many = 1 << 28;
    let mut source = sound_fragment(entry, &[[4 * many, many], [4 * many, many], [4, 1]]);
    source.packets[1].1.key = true;
    let mut index = source.index().unwrap();
    index.add(0, &source.packets[0].1).unwrap();
    index.add(0, &source.packets[1].1).unwrap();
    let full = WriteError::TooLarge(Code::MOOV);
    assert_eq!(index.add(0, &source.packets[2].1), Err(full.clone()));
    assert_eq!(index.finish(), Err(full));
}

/// `QuickTime` files have none.
#[test]
fn no_fragments_in_quicktime() {
    let mut file = single(&Trak::default().with_tables(four()));
    file[8..12].copy_from_slice(&Code::QT.0);
    let source = Source::new(with_data(&file));
    assert!(source.plan().is_ok());
    let refused = WriteError::Unstorable(Code::MVEX);
    assert_eq!(source.plan_in_fragments(&[]), Err(refused));
}

/// A [`Reader`](media_isobmff::Reader) lists only so many atoms. A parsed
/// `mehd` no longer needs a slot among the atoms it skips.
#[test]
fn room_for_what_is_listed_in_fragments() {
    let source = |count: usize| {
        let unknown: Bytes = atom(code("abcd"), []).repeat(count);
        let trak = Trak::default().with_tables(four()).bytes();
        Source::new(bytes![
            file(bytes![trak, unknown]),
            atom(Code::MDAT, vec![7; 3000])
        ])
    };
    let mut fits = source(65_533);
    let plan = fits.plan_in_fragments(&[]).unwrap();
    read(&fits.assemble(&plan));
    read(&fits.copy());

    // One additional edit crosses the limit for either layout.
    fits.tracks[0].timing.edits = vec![play(0, span(1, 3000))];
    let full = Err(WriteError::TooMany(Code::ELST));
    assert_eq!(fits.plan_in_fragments(&[]), full);
    assert_eq!(fits.plan(), full);
}

/// What `stbl` says of samples by their number is kept if it is the same for all of them.
#[test]
fn groups_of_samples_in_fragments() {
    let sgpd = numbers(
        code("sgpd"),
        &[1 << 24, u32::from_be_bytes(*b"roll"), 2, 1, 0xFFFE_0000],
    );
    let sbgp = |rows: &[u32]| {
        let count = u32::try_from(rows.len() / 2).unwrap();
        let head = [0, u32::from_be_bytes(*b"roll"), count];
        numbers(code("sbgp"), &[&head, rows].concat())
    };
    let left_out = |tables: Bytes| {
        let source = Source::tables(bytes![four(), tables]);
        let plan = source.plan_in_fragments(&[1]).unwrap();
        let copy = source.assemble(&plan);
        read(&copy);
        let places = (0..copy.len()).filter(|&at| copy[at..].starts_with(b"sbgp"));
        let groups = places.map(|at| copy[at + 8..at + 24].to_vec());
        (
            codes(&plan.left_out),
            has(&copy, code("sgpd")),
            groups.collect::<Vec<_>>(),
        )
    };
    let row = |count| [&b"roll"[..], &words(&[1, count, 1])].concat();
    let all = left_out(bytes![sgpd, sbgp(&[4, 1])]);
    assert_eq!(all, (vec![], true, vec![row(1), row(3)]));
    let [sgpd_code, sbgp_code] = ["sgpd", "sbgp"].map(code);
    for rows in [&[3, 1][..], &[4, 0], &[2, 1, 2, 1], &[4, 0x1_0001]] {
        let some = left_out(bytes![sgpd, sbgp(rows)]);
        assert_eq!(
            some,
            (vec![sgpd_code, sbgp_code], false, vec![]),
            "{rows:?}"
        );
    }
}

/// Sound that a size of 1 has another meaning for.
#[test]
fn sound_in_groups() {
    let layout = words(&[64, 34, 68, 2]);
    let entry = longer_sound(code("ima4"), 1, [2, 16], 0, layout);
    let trak = Trak::sound(entry).with_tables(bytes![
        table(Code::STTS, &[[128, 1]]),
        table(Code::STSC, &[[1, 128, 1]]),
        alike(1, 128),
        table(Code::STCO, &[[1000]]),
    ]);
    let source = Source::new(with_data(&single(&trak)));
    assert_eq!(source.plan(), Err(WriteError::Grouped));

    // For anything else it is a size like others.
    let source = Source::tables(bytes![
        table(Code::STTS, &[[4, 10]]),
        table(Code::STSC, &[[1, 4, 1]]),
        alike(1, 4),
        table(Code::STCO, &[[1000]]),
    ]);
    assert_eq!(contents(&source.copy(), Code::STSZ), words(&[0, 1, 4]));
}

/// A refused packet leaves no trace.
#[test]
fn packets_that_can_not_be_stored() {
    let source = Source::tables(four());
    let good = &source.packets[1].1;
    let change = |change: fn(&mut Packet)| {
        let mut packet = good.clone();
        change(&mut packet);
        packet
    };
    let cases = [
        (
            change(|packet| packet.setup = 1),
            WriteError::UnknownSetup(1),
        ),
        (change(|packet| packet.dts = None), WriteError::Untimed),
        (change(|packet| packet.pts = None), WriteError::Untimed),
        (change(|packet| packet.duration = None), WriteError::Untimed),
        (
            change(|packet| packet.discard = Discard { start: 0, end: 1 }),
            WriteError::Discard,
        ),
        (
            change(|packet| packet.dts = Some(-1)),
            WriteError::Backwards,
        ),
        (
            change(|packet| packet.pts = Some(1 << 40)),
            WriteError::TimeRange,
        ),
        (
            change(|packet| packet.duration = Some(1 << 32)),
            WriteError::TimeRange,
        ),
        (
            change(|packet| packet.duration = Some(u64::MAX)),
            WriteError::TimeRange,
        ),
        (
            change(|packet| {
                packet.dts = Some(1 << 33);
                packet.pts = packet.dts;
            }),
            WriteError::TimeRange,
        ),
        (
            change(|packet| packet.payload = Payload::contiguous(0, 1 << 32).unwrap()),
            WriteError::TooLarge(Code::STSZ),
        ),
    ];
    let mut index = source.index().unwrap();
    for (number, (track, packet)) in source.packets.iter().enumerate() {
        if number == 1 {
            for (bad, error) in &cases {
                assert_eq!(index.add(0, bad), Err(error.clone()), "{bad:?}");
            }
            assert_eq!(index.add(1, good), Err(WriteError::UnknownTrack(1)));
        }
        index.add(*track, packet).unwrap();
    }
    assert_eq!(index.finish(), source.plan());
}

#[test]
fn tracks_that_can_not_be_copied() {
    let trak = Trak::default().with_tables(four());
    let encrypted = Trak {
        stsd: Trak::stsd(picture(Code::ENCV, "")),
        ..trak.clone()
    };
    let source = Source::new(with_data(&single(&encrypted)));
    assert_eq!(source.plan(), Err(WriteError::Packed));

    let elsewhere = Trak {
        dref: Trak::dref(&[1, 0]),
        stsd: Trak::stsd(bytes![picture(code("avc1"), ""), {
            let mut entry = picture(code("avc1"), "");
            entry[15] = 2;
            entry
        }]),
        ..trak.clone()
    };
    let mut source = Source::new(with_data(&single(&elsewhere)));
    assert!(source.plan().is_ok());

    // Even an unused external setup has no place in an HLS initialization section.
    let (_, tracks) = source.prefaces().unwrap();
    let mut stream = Index::fragmented(Preface::new(Code::ISOM, &[Code::ISOM]), tracks).unwrap();
    stream.add(0, &source.packets[0].1).unwrap();
    assert_eq!(stream.finish_streaming(), Err(WriteError::External));
    source.packets[0].1.setup = 1;
    assert_eq!(source.plan(), Err(WriteError::External));

    let mut source = Source::tables(four());
    source.tracks.push(source.tracks[0].clone());
    assert_eq!(source.plan(), Err(WriteError::DuplicateTrack(7)));
    source.tracks = vec![source.tracks[0].clone(); 4097];
    assert_eq!(source.plan(), Err(WriteError::TooMany(Code::TRAK)));
    source.tracks.clear();
    assert_eq!(source.plan(), Err(WriteError::Missing(Code::TRAK)));
}

/// The bytes have to be those that were read.
#[test]
fn other_bytes_than_were_read() {
    let source = Source::tables(four());
    let (movie, moov) = (source.events.movie(), source.moov());
    let track = source.events.track();
    let not_this = |code| Err(WriteError::NotThis(code));
    let copied = |bytes: &[u8]| Preface::copied(None, movie, bytes).map(|_| ());
    assert_eq!(copied(moov), Ok(()));
    assert_eq!(copied(&moov[..moov.len() - 1]), not_this(Code::MOOV));
    assert_eq!(copied(&source.file), not_this(Code::MOOV));
    assert_eq!(copied(b""), not_this(Code::MOOV));

    let copied = |track: &Track| TrackPreface::copied(track, movie, moov).map(|_| ());
    assert_eq!(copied(track), Ok(()));
    let mut other = track.clone();
    other.atom.at += 8;
    assert_eq!(copied(&other), not_this(Code::TRAK));
    other.atom = movie.atom.clone();
    assert!(copied(&other).is_err());
}

/// A plain and a fragmented track of video, and uncompressed sound, to damage.
fn varied() -> Bytes {
    let edits = table(Code::ELST, &[[500, u32::MAX, 0x1_0000], [0, 5, 0x1_0000]]);
    let video = Trak {
        edts: bytes![
            atom(Code::EDTS, edits),
            atom(Code::TREF, numbers(code("chap"), &[8, 9]))
        ],
        ..Trak::default()
    };
    let video = video.with_tables(bytes![
        four(),
        table(Code::STSS, &[[1], [3]]),
        table(Code::CTTS, &[[1, 20], [3, 10]]),
        atom(code("sdtp"), [0, 0, 0, 0, 1, 2, 3, 4]),
    ]);
    let audio = Trak {
        tkhd: Trak::tkhd(8),
        ..Trak::sound(sound(code("sowt"), 1, 16, ""))
    };
    let audio = audio.with_tables(bytes![
        table(Code::STTS, &[[20, 1], [12, 2]]),
        table(Code::STSC, &[[1, 16, 1]]),
        alike(1, 32),
        table(Code::STCO, &[[3000], [3100]]),
    ]);
    let mvex = bytes![trex(), numbers(Code::TREX, &[0, 8, 1, 1, 1, 0])];
    let head = file(bytes![video.bytes(), audio.bytes(), atom(Code::MVEX, mvex)]);
    let first = traf(bytes![
        numbers(Code::TFHD, &[0x2_0000, 7]),
        numbers(Code::TFDT, &[0, 90]),
        numbers(Code::TRUN, &[0xF05, 2, 9, 0, 1, 2, 3, 4, 5, 6, 7, 8]),
    ]);
    let second = traf(bytes![
        numbers(Code::TFHD, &[0x18, 8, 1, 1]),
        numbers(Code::TRUN, &[0, 24]),
    ]);
    bytes![head, moof(bytes![first, second])]
}

/// Everything about a track's packets but where they are, with times counted from the first. Sound of
/// the entries that `sound` names may be divided into packets in another way, so there those that
/// go on in the same way are one.
fn told(packets: impl Iterator<Item = Packet>, sound: &[bool]) -> Vec<(Row, u32)> {
    let mut all: Vec<(Row, u32)> = Vec::new();
    let mut base = None;
    for packet in packets {
        let (pts, dts, duration, _, size, key) = row(&packet);
        let base = *base.get_or_insert(dts);
        let new = (pts - base, dts - base, duration, 0, size, key);
        match all.last_mut() {
            Some((last, setup))
                if sound[packet.setup as usize]
                    && (*setup, last.5) == (packet.setup, key)
                    && last.1.checked_add_unsigned(last.2) == Some(new.1)
                    && u128::from(last.2) * u128::from(size)
                        == u128::from(duration) * u128::from(last.4) =>
            {
                last.2 += duration;
                last.4 += size;
            }
            _ => all.push((new, packet.setup)),
        }
    }
    all
}

proptest! {
    /// Whatever is wrong with a file, a copy either has the same packets or is refused. And nothing is
    /// wrong with the copy.
    #[test]
    fn copies_of_damaged_files(
        changes in vec((any::<prop::sample::Index>(), any::<u8>()), 0..4),
        breaks in option::of(vec(0..40_usize, 0..5)),
    ) {
        let mut file = varied();
        for (at, byte) in changes {
            let at = at.index(file.len());
            file[at] = byte;
        }
        let events = Read::with(&file, Driver::Mapped).events;
        let movie = events.iter().any(|event| matches!(event, Event::Movie(_)));
        let samples = events.samples();
        let count: u64 = samples.iter().map(|samples| samples.sample_count()).sum();
        if !movie || count > 10_000 {
            return Ok(());
        }
        let source = Source::read(file, events);
        let plan = breaks.map_or_else(|| source.plan(), |breaks| source.plan_in_fragments(&breaks));
        let Ok(plan) = plan else {
            return Ok(());
        };
        let size: u64 = plan.pieces.iter().map(|piece| piece.range.end - piece.range.start).sum();
        if size > 1 << 24 {
            return Ok(());
        }
        // The frames may be anywhere, so these are others.
        let new = Read::with(&assembled(&plan), Driver::Mapped).events;
        prop_assert!(plan.bytes.len() < 100_000);
        let mut old = source.events.fault_kinds();
        for fault in new.fault_kinds() {
            let place = old.iter().position(|own| *own == fault);
            prop_assert!(place.is_some(), "{:?}", fault);
            old.remove(place.unwrap());
        }
        for (index, track) in (0..).zip(&source.tracks) {
            let sound = track.entries.iter().map(|entry| entry.codec == code("sowt"));
            let sound: Vec<_> = sound.collect();
            let copied = new.tracks()[index as usize];
            prop_assert_eq!(copied.entries.len(), track.entries.len());
            for (own, new) in track.entries.iter().zip(&copied.entries) {
                prop_assert_eq!((own.codec, &own.bytes), (new.codec, &new.bytes));
                prop_assert_eq!((&own.video, &own.audio), (&new.video, &new.audio));
            }
            let own = source.packets.iter().filter(|(track, _)| *track == index);
            let start = own.clone().next().and_then(|(_, packet)| packet.dts);
            let mut own = told(own.map(|(_, packet)| packet.clone()), &sound);
            let new = new.samples();
            let new = new.iter().filter(|samples| samples.track == index);
            let new = told(new.flat_map(|samples| samples.packets()), &sound);
            // What was shown before the first packet decoded is now shown from 0 on.
            if let (Some((first, _)), Some((copied, _))) = (own.first(), new.first()) {
                let moved = copied.0 - first.0;
                prop_assert!((0..=start.unwrap_or(0).max(0)).contains(&moved));
                for (row, _) in &mut own {
 row.0 += moved;
 }
            }
            let gaps = plan.gaps.iter().filter(|gap| gap.track == index).count();
            if gaps > 0 && sound.contains(&true) {
                // The sample that lasts longer is now apart from the others.
                let size = |rows: &[(Row, u32)]| rows.iter().map(|(row, _)| row.4).sum::<u64>();
                prop_assert_eq!(size(&own), size(&new));
                continue;
            }
            prop_assert_eq!(own.len(), new.len());
            let differ = own.iter().zip(&new).filter(|(own, new)| own != new);
            let differ = differ.collect::<Vec<_>>();
            prop_assert!(differ.len() <= gaps, "{:?}", differ);
        }
    }
}

/// So that damaging it starts from something that works.
#[test]
fn the_varied_file_is_copied() {
    let source = Source::new(varied());
    let plan = source.plan().unwrap();
    assert_eq!(codes(&plan.left_out), [code("sdtp"), code("chap")]);
    assert_eq!(plan.gaps.len(), 1);
}
