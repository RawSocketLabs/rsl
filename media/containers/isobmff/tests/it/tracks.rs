//! What a file says of itself and its tracks.

use media_isobmff::{Code, ErrorKind, Event, Language};
use media_types::{Clock, Edit, Span};

use crate::build::*;
use crate::read::{Pick, Read};

const IDENTITY: [i32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];

#[test]
fn a_movie_and_its_track() {
    let events = Read::all(&single(&Trak::default()));
    let Event::FileType(kind) = &events[0] else {
        panic!("{events:?}")
    };
    assert_eq!((kind.major, kind.minor), (code("isom"), 512));
    assert_eq!(kind.compatible, [code("isom"), code("mp41")]);
    let movie = events.movie();
    assert_eq!(
        (movie.clock, movie.duration),
        (Clock::per_second(1000), Some(5000))
    );
    assert_eq!((movie.matrix, movie.fragmented), (IDENTITY, false));
    let track = events.track();
    assert_eq!((track.index, track.id, track.enabled), (0, 7, true));
    assert_eq!(
        (track.handler, track.handler_name.as_str()),
        (Code::VIDE, "Video")
    );
    assert_eq!((track.width, track.height), (640.0, 360.5));
    assert_eq!((track.matrix, track.duration), (IDENTITY, Some(3000)));
    assert_eq!(track.presentation_duration, Some(5000));
    assert_eq!(track.timing.clock, Clock::per_second(600));
    assert_eq!((track.other.len(), events.faults().len()), (0, 0));
}

#[test]
fn the_track_header_distinguishes_zero_presentation_time_from_unknown() {
    for (stored, expected) in [(0_u32, Some(0)), (u32::MAX, None)] {
        let mut trak = Trak::default();
        trak.tkhd[28..32].copy_from_slice(&stored.to_be_bytes());
        let events = Read::all(&single(&trak));
        assert_eq!(events.track().presentation_duration, expected);
        assert_eq!(events.track().duration, Some(3000));
    }
}

/// Version 1 of these has 64-bit times. All bits set means that the duration is unknown.
#[test]
fn headers_of_64_bits() {
    let long = 1 << 24;
    let start =
        |rate, duration: u64| bytes![words(&[long, 0, 0, 0, 0, rate]), duration.to_be_bytes()];
    let mvhd = bytes![start(1000, 1 << 33), [0; 16], words(&MATRIX), [0; 28]];
    let tkhd = bytes![
        words(&[long + 1, 0, 0, 0, 0, 7, 0, 1, 25]),
        [0; 16],
        words(&MATRIX),
        words(&[2 << 16, 1 << 16])
    ];
    let trak = Trak {
        tkhd: atom(Code::TKHD, tkhd),
        mdhd: atom(
            Code::MDHD,
            bytes![start(90_000, u64::MAX), [0x15, 0xC7, 0, 0]],
        ),
        ..Trak::default()
    };
    let moov = bytes![atom(Code::MVHD, mvhd), trak.bytes()];
    let events = Read::all(&bytes![ftyp(), atom(Code::MOOV, moov)]);
    assert_eq!(events.movie().duration, Some(1 << 33));
    let read = events.track();
    assert_eq!((read.id, read.width, read.height), (7, 2.0, 1.0));
    assert_eq!(read.presentation_duration, Some((1 << 32) + 25));
    assert_eq!(
        (read.timing.clock, read.duration),
        (Clock::per_second(90_000), None)
    );
    assert_eq!(read.language, Language::Iso639("eng".into()));
}

#[test]
fn a_track_that_is_off() {
    let mut trak = Trak::default();
    trak.tkhd[11] = 0;
    assert!(!Read::all(&single(&trak)).track().enabled);
}

#[test]
fn languages() {
    let read = |packed| {
        let mdhd = Trak::language(600, packed);
        let events = Read::all(&single(&Trak {
            mdhd,
            ..Trak::default()
        }));
        (events.track().language.clone(), events.fault_kinds())
    };
    let iso = |text: &str| Language::Iso639(text.into());
    assert_eq!(read(0x55C4), (iso("und"), vec![]));
    assert_eq!(read(0x15C7), (iso("eng"), vec![]));
    assert_eq!(read(0), (Language::Macintosh(0), vec![]));
    assert_eq!(read(0x3FF), (Language::Macintosh(0x3FF), vec![]));
    assert_eq!(read(0x7FFF), (Language::Unspecified, vec![]));
    let bad = ErrorKind::BadValue(Code::MDHD);
    assert_eq!(read(0x7C00), (Language::Unspecified, vec![bad]));

    // A tag says more than three letters can, so it goes first.
    let elng = atom(Code::ELNG, bytes![[0; 4], "pt-BR\0"]);
    let mdhd = bytes![Trak::language(600, 0x15C7), elng];
    let events = Read::all(&single(&Trak {
        mdhd,
        ..Trak::default()
    }));
    assert_eq!(events.track().language.as_str(), Some("pt-BR"));
    assert_eq!(Language::Macintosh(0).as_str(), None);
}

#[test]
fn handler_names() {
    let name = |component: &[u8; 4], name: &[u8]| {
        let hdlr = hdlr(*component, Code::VIDE, name);
        let events = Read::all(&single(&Trak {
            hdlr,
            ..Trak::default()
        }));
        events.track().handler_name.clone()
    };
    assert_eq!(name(&[0; 4], b"Camera\0junk"), "Camera");
    assert_eq!(name(&[0; 4], b"no end"), "no end");
    assert_eq!(name(&[0; 4], b""), "");
    assert_eq!(name(&[0; 4], b"\xFF\0"), "\u{FFFD}");
    assert_eq!(name(b"mhlr", b"\x03AppleX"), "App");
    // The count can't be right, so it is not one.
    assert_eq!(name(b"mhlr", b"Core Media\0"), "Core Media");
}

fn edits(elst: Bytes, extra: &[u8]) -> (Vec<Edit>, Vec<ErrorKind>) {
    let edts = atom(Code::EDTS, elst);
    let trak = Trak {
        edts,
        ..Trak::default()
    };
    let events = Read::all(&file(bytes![trak.bytes(), extra]));
    (events.track().timing.edits.clone(), events.fault_kinds())
}

#[test]
fn edits_of_every_kind() {
    let ms = |ticks| Span::new(ticks, Clock::per_second(1000));
    let short = table(
        Code::ELST,
        &[
            [500, u32::MAX, 0x1_0000],
            [2000, 30, 0x1_0000],
            [100, 40, 0],
            [900, 50, 0x8000],
            [900, 60, (-0x1_0000i32).cast_unsigned()],
        ],
    );
    let expected = vec![
        Edit::Empty(ms(500)),
        Edit::Play {
            start: 30,
            length: Some(ms(2000)),
        },
        Edit::Hold {
            at: 40,
            length: ms(100),
        },
        Edit::Scaled {
            start: 50,
            length: Some(ms(900)),
            rate: 0x8000,
        },
        Edit::Scaled {
            start: 60,
            length: Some(ms(900)),
            rate: -0x1_0000,
        },
    ];
    assert_eq!(edits(short, &[]), (expected, vec![]));

    let rows = [[1, 0, u32::MAX, u32::MAX, 0x1_0000], [0, 7, 2, 0, 0x1_0000]];
    let long = atom(
        Code::ELST,
        bytes![words(&[1 << 24, 2]), words(rows.as_flattened())],
    );
    let expected = vec![
        Edit::Empty(ms(1 << 32)),
        Edit::Play {
            start: 2 << 32,
            length: Some(ms(7)),
        },
    ];
    assert_eq!(edits(long, &[]), (expected, vec![]));
}

/// A fragmented file is often written before anyone knows how long it will be.
#[test]
fn an_edit_without_a_length() {
    let elst = || table(Code::ELST, &[[0, 30, 0x1_0000]]);
    let length = |extra: Bytes| {
        let (edits, faults) = edits(elst(), &extra);
        assert_eq!(faults, []);
        let [Edit::Play { start: 30, length }] = edits[..] else {
            panic!("{edits:?}")
        };
        length.map(|length| length.ticks)
    };
    assert_eq!(length(atom(Code::MVEX, trex())), None);
    assert_eq!(length(Bytes::new()), Some(0));
}

/// Half of a list would put the rest in the wrong place.
#[test]
fn an_edit_list_is_kept_whole_or_not_at_all() {
    let bad = vec![ErrorKind::BadValue(Code::ELST)];
    let cut = claimed(Code::ELST, 2, &[[500, 0, 0x1_0000]]);
    assert_eq!(edits(cut, &[]), (vec![], bad.clone()));
    let minus_two = (-2i32).cast_unsigned();
    let before = table(Code::ELST, &[[500, 0, 0x1_0000], [5, minus_two, 0x1_0000]]);
    assert_eq!(edits(before, &[]), (vec![], bad.clone()));
    assert_eq!(edits(atom(Code::ELST, ""), &[]), (vec![], bad));
}

#[test]
fn atoms_inside_a_track_are_listed_with_it() {
    let load = numbers(code("load"), &[0; 4]);
    let trak = Trak {
        edts: load,
        tables: bytes![sizes(&[]), numbers(code("sgpd"), &[0])],
        ..Trak::default()
    };
    let events = Read::all(&single(&trak));
    let other: Vec<_> = events
        .track()
        .other
        .iter()
        .map(|atom| (atom.code, atom.parent))
        .collect();
    assert_eq!(
        other,
        [
            (code("load"), Some(Code::TRAK)),
            (code("sgpd"), Some(Code::STBL))
        ]
    );
}

/// One bad track is no reason to lose the others, and indexes count the ones that are left.
#[test]
fn a_track_that_can_not_be_used_is_left_out() {
    let without = |code: Code| {
        let mut trak = Trak::default().bytes();
        let at = trak.windows(4).position(|four| *four == code.0).unwrap();
        trak[at..at + 4].copy_from_slice(b"free");
        trak
    };
    let zero_id = Trak {
        tkhd: Trak::tkhd(0),
        ..Trak::default()
    };
    let no_clock = Trak {
        mdhd: Trak::mdhd(0),
        ..Trak::default()
    };
    let short = Trak {
        tkhd: numbers(Code::TKHD, &[0; 5]),
        ..Trak::default()
    };
    let cases = [
        (without(Code::TKHD), ErrorKind::Missing(Code::TKHD)),
        (without(Code::MDIA), ErrorKind::Missing(Code::MDIA)),
        (without(Code::MDHD), ErrorKind::Missing(Code::MDHD)),
        (without(Code::HDLR), ErrorKind::Missing(Code::HDLR)),
        (without(Code::MINF), ErrorKind::Missing(Code::MINF)),
        (without(Code::STBL), ErrorKind::Missing(Code::STBL)),
        (without(Code::STSD), ErrorKind::Missing(Code::STSD)),
        (zero_id.bytes(), ErrorKind::BadValue(Code::TKHD)),
        (no_clock.bytes(), ErrorKind::BadValue(Code::MDHD)),
        (short.bytes(), ErrorKind::BadValue(Code::TKHD)),
    ];
    for (bad, kind) in cases {
        let events = Read::all(&file(bytes![bad, Trak::default().bytes()]));
        assert_eq!(events.track().index, 0, "{kind:?}");
        assert_eq!(events.fault_kinds().last(), Some(&kind));
    }
}

#[test]
fn two_tracks_with_one_id() {
    let trak = Trak::default().bytes();
    let other = Trak {
        tkhd: Trak::tkhd(8),
        ..Trak::default()
    };
    let again = Trak {
        edts: atom(code("load"), ""),
        ..Trak::default()
    };
    let events = Read::all(&file(bytes![trak, again.bytes(), other.bytes()]));
    // The atoms in the one left out belong to no track.
    assert_eq!(events.atoms(), [code("load")]);
    let ids: Vec<_> = events
        .tracks()
        .iter()
        .map(|track| (track.index, track.id))
        .collect();
    assert_eq!(ids, [(0, 7), (1, 8)]);
    assert_eq!(events.fault_kinds(), [ErrorKind::Duplicate(Code::TKHD)]);
}
