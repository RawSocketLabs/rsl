//! Damage to the file as a whole: what ends the read, and what is stepped over.

use media_isobmff::{Code, ErrorKind, Reader, Step};

use crate::build::*;
use crate::read::{Driver, Pick, Read, find};

#[test]
fn not_mp4() {
    let mkv = b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm";
    assert_eq!(Read::error(mkv).kind, ErrorKind::NotMp4);
    assert_eq!(Read::error(b"RIFF\0\0\0\0WAVE").kind, ErrorKind::NotMp4);
    assert_eq!(Read::error(b"\0\0\0\x04ftyp").kind, ErrorKind::NotMp4);
    assert_eq!(Read::error(b"").kind, ErrorKind::Truncated);
    assert_eq!(Read::error(b"\0\0\0\x18fty").kind, ErrorKind::Truncated);
}

#[test]
fn faults_that_are_final() {
    let kind = |file: Bytes| Read::error(&file).kind;
    let end = |tail: Bytes| kind(bytes![file(""), tail]);
    let missing = ErrorKind::Missing;
    assert_eq!(kind(ftyp()), missing(Code::MOOV));
    let early = bytes![ftyp(), moof(""), moov("")];
    assert_eq!(kind(early), missing(Code::MOOV));
    let headless = bytes![ftyp(), atom(Code::MOOV, "")];
    assert_eq!(kind(headless), missing(Code::MVHD));
    let clockless = numbers(Code::MVHD, &[0; 27]);
    let bad = ErrorKind::BadValue(Code::MVHD);
    assert_eq!(kind(atom(Code::MOOV, clockless)), bad);
    let short = numbers(Code::MVHD, &[0; 5]);
    assert_eq!(kind(atom(Code::MOOV, short)), bad);
    assert_eq!(end(bytes![[0, 0, 0, 7], "free"]), ErrorKind::BadAtom);
    let wraps = long(Code::FREE, u64::MAX, "");
    assert_eq!(end(wraps), ErrorKind::BadAtom);
    assert_eq!(end(sized(Code::FREE, 99, "")), ErrorKind::Truncated);
    assert_eq!(end(sized(Code::MOOF, 99, "")), ErrorKind::Truncated);
}

/// What was read before `mvhd` turned out to be missing is still given.
#[test]
fn a_movie_without_a_header() {
    let moov = atom(Code::MOOV, atom(Code::UDTA, ""));
    let read = Read::with(&bytes![ftyp(), moov], Driver::Mapped);
    assert_eq!(read.events.atoms(), [Code::UDTA]);
    assert!(read.error.is_some());
}

#[test]
fn an_error_says_where() {
    let file = bytes![file(""), sized(Code::FREE, 99, "")];
    let error = Read::error(&file);
    assert_eq!(error.at, file.len() as u64 - 8);
    let text = format!("byte {}: the input ends inside an atom", error.at);
    assert_eq!(error.to_string(), text);
}

#[test]
fn faults_that_are_stepped_over() {
    let faults = |file: Bytes| Read::all(&file).fault_kinds();
    let again = bytes![file(""), moov("")];
    assert_eq!(faults(again), [ErrorKind::Duplicate(Code::MOOV)]);
    assert_eq!(faults(file(mvhd())), [ErrorKind::Duplicate(Code::MVHD)]);
    let short_type = bytes![atom(Code::FTYP, "isom"), moov("")];
    assert_eq!(faults(short_type), [ErrorKind::BadValue(Code::FTYP)]);
    let overrun = sized(Code::UDTA, 99, "");
    assert_eq!(faults(file(overrun)), [ErrorKind::Overrun(Code::UDTA)]);
    let open = sized(Code::UDTA, 0, "");
    assert_eq!(faults(file(open)), [ErrorKind::OpenSize(Code::UDTA)]);
    assert_eq!(faults(file([1; 5])), [ErrorKind::BadAtom]);
    let repeated = Trak {
        mdhd: bytes![Trak::mdhd(600), Trak::mdhd(700)],
        ..Trak::default()
    };
    assert_eq!(
        faults(single(&repeated)),
        [ErrorKind::Duplicate(Code::MDHD)]
    );
}

/// The end of the input counts, whatever the caller's buffer has after it.
#[test]
fn bytes_past_the_end_are_not_read() {
    let file = bytes![ftyp(), sized(Code::MOOV, 0, mvhd())];
    let start = ftyp().len() as u64;
    for left in 1..8 {
        let mut reader = Reader::new();
        reader.set_len(start + left);
        assert!(matches!(reader.read(0, &file), Ok(Step::Event(_))));
        let error = reader.read(0, &file).unwrap_err();
        assert_eq!((error.at, error.kind), (start, ErrorKind::Truncated));
    }
}

/// Tracks before the damage are kept.
#[test]
fn damage_between_tracks() {
    let trak = Trak::default().bytes();
    let broken = bytes![trak, sized(Code::TRAK, 5, ""), trak];
    let file = file(broken);
    let events = Read::all(&file);
    assert_eq!(events.track().id, 7);
    let fault = events.faults()[0];
    let at = find(&file, Code::TRAK) + trak.len() as u64;
    assert_eq!((fault.at, &fault.kind), (at, &ErrorKind::BadAtom));
}

/// A download that stopped inside the frames still has all its tables.
#[test]
fn a_file_cut_short() {
    let trak = Trak::default().with_tables(four()).bytes();
    let file = bytes![file(trak), sized(Code::MDAT, 5000, [0; 100])];
    for driver in [Driver::Mapped, Driver::Exact, Driver::Pipe(9)] {
        let read = Read::with(&file, driver);
        assert_eq!(read.events.rows().len(), 4, "{driver:?}");
        let error = read.error.expect("a fault");
        assert_eq!(error.kind, ErrorKind::Truncated, "{driver:?}");
    }
}
