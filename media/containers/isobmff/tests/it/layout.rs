//! How atoms are laid out in the file, and what a reader needs to hold.

use media_isobmff::{Code, ErrorKind, Event, Reader, Step};

use crate::build::*;
use crate::read::{Driver, Pick, Read, find};

fn track() -> Bytes {
    Trak::default().with_tables(four()).bytes()
}

#[test]
fn events_come_in_order() {
    let children = bytes![atom(Code::UDTA, ""), track(), atom(code("iods"), "")];
    let file = bytes![
        ftyp(),
        atom(Code::MDAT, [0; 30]),
        moov(children),
        atom(Code::FREE, "")
    ];
    let names: Vec<_> = Read::all(&file)
        .iter()
        .map(|event| match event {
            Event::FileType(_) => "type".into(),
            Event::Movie(_) => "movie".into(),
            Event::Track(_) => "track".into(),
            Event::Samples(_) => "samples".into(),
            Event::Atom(atom) => atom.code.to_string(),
            other => panic!("{other:?}"),
        })
        .collect();
    let expected = [
        "type", "mdat", "movie", "udta", "iods", "track", "samples", "free",
    ];
    assert_eq!(names, expected);
}

#[test]
fn an_atom_says_where_it_is() {
    let file = bytes![file(atom(Code::UDTA, "abc")), long(Code::MDAT, 20, [0; 4])];
    let events = Read::all(&file);
    let atoms: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Atom(atom) => Some(atom),
            _ => None,
        })
        .collect();
    let udta = find(&file, Code::UDTA);
    assert_eq!(
        (atoms[0].at, atoms[0].body.clone(), atoms[0].parent),
        (udta, udta + 8..udta + 11, Some(Code::MOOV))
    );
    let end = file.len() as u64;
    assert_eq!(
        (atoms[1].range(), atoms[1].body.clone(), atoms[1].parent),
        (end - 20..end, end - 4..end, None)
    );
}

/// Older cameras write the frames last and leave the size open.
#[test]
fn an_atom_that_lasts_until_the_end() {
    let file = bytes![file(track()), sized(Code::MDAT, 0, [0; 50])];
    let len = file.len() as u64;
    let end = |driver| {
        let read = Read::with(&file, driver);
        assert_eq!(read.error, None);
        match read.events.last() {
            Some(Event::Atom(atom)) => atom.body.end,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!((end(Driver::Mapped), end(Driver::Exact)), (len, len));
    // Nobody knows how much is still to come through a pipe.
    assert_eq!(end(Driver::Pipe(5)), u64::MAX);

    let open_moov = bytes![ftyp(), sized(Code::MOOV, 0, bytes![mvhd(), track()])];
    let read = Read::with(&open_moov, Driver::Exact);
    assert_eq!((read.error, read.events.samples().len()), (None, 1));
    let read = Read::with(&open_moov, Driver::Pipe(5));
    let error = read.error.expect("a fault");
    assert_eq!(error.kind, ErrorKind::OpenSize(Code::MOOV));
}

/// A caller that can seek reads none of the frames.
#[test]
fn frames_are_not_asked_for() {
    let head = bytes![ftyp(), atom(Code::MDAT, vec![0; 1 << 20])];
    let file = bytes![head, moov(track())];
    let mut reader = Reader::new();
    reader.set_len(file.len() as u64);
    let (mut have, mut asked) = (0..0, 0);
    loop {
        match reader.read(have.start as u64, &file[have.clone()]).unwrap() {
            Step::Need(range) => {
                have = usize::try_from(range.start).unwrap()..usize::try_from(range.end).unwrap();
                asked += have.len();
            }
            Step::Event(_) => {}
            Step::Done => break,
        }
    }
    assert!(asked < 2000, "{asked}");
}

/// What a pipe has to hold: everything from the first `mdat` until `moov` has said what is in it.
#[test]
fn data_is_kept_until_it_is_described() {
    let mdat = || atom(Code::MDAT, [0; 40]);
    let start = ftyp().len() as u64;
    let file = bytes![ftyp(), mdat(), mdat(), moov(track()), mdat(), mdat()];
    let mut reader = Reader::new();
    reader.set_len(file.len() as u64);
    let mut kept = Vec::new();
    while let Step::Event(event) = reader.read(0, &file).unwrap() {
        kept.push((event, reader.retain_from()));
    }
    let described = kept
        .iter()
        .position(|(event, _)| matches!(event, Event::Samples(_)))
        .unwrap();
    let before = kept[1..=described].iter();
    assert!(before.clone().count() > 3);
    for (event, kept) in before {
        assert_eq!(*kept, start, "{event:?}");
    }
    let ends: Vec<_> = kept[described + 1..]
        .iter()
        .map(|(_, kept)| *kept)
        .collect();
    let len = file.len() as u64;
    assert_eq!(ends, [len - 48, len]);
}

/// Once the caller comes back, it has what it wanted of an atom that was stepped over.
#[test]
fn a_pipe_does_not_hold_what_is_skipped() {
    let head = file(track());
    let start = head.len() as u64;
    let bytes = bytes![head, long(Code::FREE, 1 << 40, "")];
    let mut reader = Reader::new();
    let last = loop {
        match reader.read(0, &bytes).unwrap() {
            Step::Event(Event::Atom(_)) => assert_eq!(reader.retain_from(), start),
            Step::Event(_) => {}
            last => break last,
        }
    };
    let end = start + (1 << 40);
    assert_eq!(last, Step::Need(end..end + 8));
    assert_eq!(reader.retain_from(), end);
}

/// Offsets stored in a file count from its start, wherever that is.
#[test]
fn a_file_inside_another() {
    let inner = bytes![
        file(bytes![track(), atom(Code::MVEX, trex())]),
        moof(traf(bytes![
            numbers(Code::TFHD, &[1, 7, 0, 5000]),
            numbers(Code::TRUN, &[1, 1, 0]),
        ])),
    ];
    let outer = bytes![[0xFF; 100], inner];
    let mut reader = Reader::starting_at(100);
    reader.set_len(outer.len() as u64);
    let mut events = Vec::new();
    while let Step::Event(event) = reader.read(0, &outer).unwrap() {
        events.push(event);
    }
    let at: Vec<_> = events.rows().iter().map(|row| row.3).collect();
    assert_eq!(at, [1100, 1101, 2100, 2103, 5100]);
    assert_eq!(events.track().atom.at, 100 + find(&inner, Code::TRAK));
}

#[test]
fn something_after_the_file() {
    let sound = file(track());
    let len = sound.len() as u64;
    // Fewer bytes than an atom takes, and a second file.
    for tail in [bytes![[0; 7]], ftyp()] {
        let events = Read::all(&bytes![sound, tail]);
        assert_eq!(events.last(), Some(&Event::Trailing(len)));
    }
    let more = Read::with(&bytes![sound, [0xFF; 9]], Driver::Mapped);
    assert_eq!(more.error.map(|error| error.at), Some(len));
}

/// `QuickTime` files from before 2001 or so have no `ftyp`.
#[test]
fn files_that_start_with_something_else() {
    for first in [Code::WIDE, Code::FREE, Code::MDAT, Code::PNOT] {
        let events = Read::all(&bytes![atom(first, ""), moov(track())]);
        assert_eq!(events.rows().len(), 4, "{first}");
    }
    assert_eq!(Read::all(&moov(track())).rows().len(), 4);
    let late = Read::all(&bytes![moov(track()), ftyp()]);
    assert!(matches!(late.last(), Some(Event::Trailing(_))));
}
