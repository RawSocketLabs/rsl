//! Files that are damaged, or not media at all.

use std::error::Error as _;

use media::media_isobmff::{self, Code};
use media::{Coverage, ErrorKind, Fault, Note};

use crate::clip::{Clip, atom, entry, matroska, words};

/// The atoms or elements that hold the tracks end here.
const TRACKS_END: [(&str, usize); 5] = [
    ("talk.mp4", 13_782),
    ("talk.frag.mp4", 1278),
    ("talk.mkv", 509),
    ("tone.mp3.mp4", 5066),
    // Its first page.
    ("talk.opus", 47),
];

#[test]
fn a_file_cut_at_any_byte_opens_if_its_tracks_are_there() {
    for (name, tracks_end) in TRACKS_END {
        let clip = Clip::load(name);
        let whole = clip.open().expect("it opens").tracks().len();
        for len in (0..clip.0.len()).step_by(13) {
            let opened = Clip(clip.0[..len].to_vec()).open();
            if len >= tracks_end {
                let source =
                    opened.unwrap_or_else(|error| panic!("{name} cut to {len}: {error:?}"));
                assert_eq!(source.tracks().len(), whole, "{name} cut to {len}");
                continue;
            }
            let error = opened.expect_err("no tracks").kind;
            let expected = match error {
                ErrorKind::Empty => len == 0,
                ErrorKind::UnknownFormat => (1..8).contains(&len),
                ErrorKind::NoTrackList(_) => len >= 4,
                _ => false,
            };
            assert!(expected, "{name} cut to {len}: {error:?}");
        }
    }
}

#[test]
fn a_file_without_an_end_says_where_it_was_cut() {
    // Within the frames of the second fragment, whose atom starts at 4671.
    let mut clip = Clip::load("talk.frag.mp4");
    clip.0.truncate(6000);
    let source = clip.open().expect("it opens");
    let Coverage::Stopped(Fault::Mp4(fault)) = source.coverage() else {
        panic!("{source}");
    };
    assert_eq!(
        (fault.at, &fault.kind),
        (4671, &media_isobmff::ErrorKind::Truncated)
    );
    let text = source.to_string();
    assert!(text.contains("\nreading stopped at byte 4671: "), "{text}");

    // Too short to be another atom.
    clip.0.truncate(4671 + 7);
    let source = clip.open().expect("it opens");
    assert_eq!(source.coverage(), &Coverage::Whole);
    assert!(
        source.notes().contains(&Note::Trailing { at: 4671 }),
        "{source}"
    );
    let text = source.to_string();
    assert!(
        text.contains("\nnot read: everything from byte 4671, "),
        "{text}"
    );

    let mut clip = Clip::load("talk.mkv");
    let missing = clip.0.len() as u64 / 4;
    clip.0.truncate(clip.0.len() - clip.0.len() / 4);
    let source = clip.open().expect("it opens");
    assert!(
        source.notes().contains(&Note::CutShort { missing }),
        "{source}"
    );
}

#[test]
fn a_file_without_a_track_that_can_be_read() {
    let error = |clip: &Clip| clip.open().expect_err("no tracks").kind;
    let renamed = |name: &str, old: &[u8; 4]| {
        let mut clip = Clip::load(name);
        let is_there = |at: &usize| clip.0[*at..].starts_with(old);
        let places: Vec<_> = (0..clip.0.len()).filter(is_there).collect();
        assert_eq!(places.len(), 2, "{old:?}");
        for at in places {
            clip.0[at..][..4].copy_from_slice(b"none");
        }
        clip
    };
    let mut damaged = renamed("talk.frag.mp4", b"tkhd");
    let first = |kind: &ErrorKind| {
        let missing = media_isobmff::ErrorKind::Missing(Code::TKHD);
        matches!(kind, ErrorKind::NoTracks(Some(Fault::Mp4(fault))) if fault.kind == missing)
    };
    let kind = error(&damaged);
    assert!(first(&kind), "{kind:?}");
    // What is wrong with its tracks matters more than where it was cut.
    damaged.0.truncate(6000);
    let kind = error(&damaged);
    assert!(first(&kind), "{kind:?}");

    for clip in [renamed("talk.mp4", b"trak"), matroska(&[])] {
        let kind = error(&clip);
        assert!(matches!(kind, ErrorKind::NoTracks(None)), "{kind:?}");
    }
    let kind = error(&matroska(&[entry(0, "A_OPUS")]));
    assert!(matches!(kind, ErrorKind::NoTracks(Some(_))), "{kind:?}");
}

/// Players fetch these apart from what comes before them, and people save them.
#[test]
fn one_piece_of_a_stream_has_no_tracks() {
    let whole = Clip::load("talk.frag.mp4").0;
    let piece = Clip(whole[1278..].to_vec());
    let error = piece.open().expect_err("no tracks").kind;
    assert!(matches!(error, ErrorKind::NoTrackList(_)), "{error:?}");
}

#[test]
fn what_is_not_read_is_listed_once_for_each_name() {
    let mut clip = Clip::load("talk.mp4");
    let end = clip.0.len() as u64;
    for _ in 0..3 {
        clip.0.extend(b"\0\0\0\x08abcd");
    }
    let source = clip.open().expect("it opens");
    let unknown = Note::NotRead {
        name: "abcd".into(),
        at: end,
        count: 3,
    };
    assert_eq!(source.notes().last(), Some(&unknown));
}

/// A file of a few megabytes can hold a million small atoms.
#[test]
fn notes_have_a_limit() {
    let mut clip = Clip::load("talk.frag.mp4");
    // Each of these fragments belongs to a track that is not there.
    let fragment = atom(*b"moof", &atom(*b"traf", &atom(*b"tfhd", &words(&[0, 9]))));
    clip.0.extend(fragment.repeat(1005));
    for number in 0..1010 {
        clip.0.extend(atom(
            format!("{number:04}").as_bytes().try_into().expect("four"),
            &[],
        ));
    }
    let source = clip.open().expect("it opens");
    let damaged = |note: &&Note| matches!(note, Note::Damaged(_));
    assert_eq!(source.notes().iter().filter(damaged).count(), 1000);
    // `udta` has a name too.
    assert_eq!(source.notes().last(), Some(&Note::More { count: 5 + 11 }));
    let text = source.to_string();
    let lines: Vec<_> = text.lines().skip(3).collect();
    let [damaged @ .., rest, not_read, more] = &lines[..] else {
        panic!("{text}");
    };
    assert_eq!((damaged.len(), *rest), (10, "damaged: 990 more"));
    assert!(
        damaged
            .iter()
            .all(|line| line.starts_with("damaged: byte ")),
        "{text}"
    );
    assert!(
        not_read.starts_with("not read: udta at byte 1189, 0000 at byte "),
        "{text}"
    );
    assert!(not_read.ends_with(", and 990 other names"), "{text}");
    assert_eq!(*more, "damaged or not read: 16 more");
}

#[test]
fn files_that_are_not_media() {
    let error = |bytes: &[u8]| Clip(bytes.to_vec()).open().expect_err("not media").kind;
    for bytes in [
        &b"Dear diary,\n"[..],
        &[0; 100],
        b"short",
        b"\x1A\x45",
        b"\x89PNG\r\n\n\0\0\0\rIHDR",
        b"\xFF\xD8",
        b"GIF89a\x01\0\x01\0\0\0\0;",
        b"RIFF\x20\0\0\0WEBPVP8L\x14\0\0\0\x2F\0\0\0",
    ] {
        let kind = error(bytes);
        assert!(
            matches!(kind, ErrorKind::UnknownFormat),
            "{bytes:?}: {kind:?}"
        );
    }
}

#[test]
fn an_error_names_the_file_and_the_reason() {
    let missing = media::open("no/such/file.mp4").expect_err("it is missing");
    assert_eq!(missing.to_string(), "can't open no/such/file.mp4");
    let ErrorKind::Io(reason) = &missing.kind else {
        panic!("{missing:?}");
    };
    assert_eq!(reason.kind(), std::io::ErrorKind::NotFound);
    let source = missing.source().expect("a reason").to_string();
    assert_eq!(source, reason.to_string());

    let hostile = media::open("no/\u{1B}[2J").expect_err("it is missing");
    assert_eq!(hostile.to_string(), r"can't open no/\u{1b}[2J");

    let folder = media::open(env!("CARGO_MANIFEST_DIR")).expect_err("it is a folder");
    assert!(matches!(folder.kind, ErrorKind::NotAFile));
}
