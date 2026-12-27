//! Input made to break the reader.

use media_matroska::{ErrorKind, Id, Reader, Step};
use media_types::Packing;
use proptest::collection::vec;
use proptest::prelude::*;

use crate::build::*;
use crate::read::{Driver, Pick, Read};

/// A size is only a claim, so no memory is set aside for it.
#[test]
fn huge_sizes() {
    let huge = (1 << 56) - 2;
    let tracks = bytes![ebml(), open(Id::SEGMENT, sized(Id::TRACKS, huge, ""))];
    let kind = Read::with(&tracks, Driver::Pipe(9))
        .error
        .map(|error| error.kind);
    assert_eq!(kind, Some(ErrorKind::TooLarge(Id::TRACKS)));
    let header = sized(Id::EBML, huge, "");
    let kind = Read::with(&header, Driver::Pipe(9))
        .error
        .map(|error| error.kind);
    assert_eq!(kind, Some(ErrorKind::TooLarge(Id::EBML)));
}

#[test]
fn too_many_tracks() {
    let list = |count| {
        let entries: Vec<_> = (1..=count).map(|n| el(Id::TRACK_ENTRY, track(n))).collect();
        file(bytes![info(), el(Id::TRACKS, entries.concat())])
    };
    assert_eq!(Read::with(&list(4096), Driver::Mapped).error, None);
    let error = Read::with(&list(4097), Driver::Mapped)
        .error
        .expect("a limit");
    assert_eq!(error.kind, ErrorKind::TooManyTracks);
}

/// Each of these takes two bytes of the file and many more once read.
#[test]
fn too_many_small_elements() {
    let empty = |count| el(Id::VOID, "").repeat(count);
    let kind = |file: Bytes| {
        Read::with(&file, Driver::Mapped)
            .error
            .map(|error| error.kind)
    };
    let limit = 1 << 16;
    assert_eq!(kind(file(el(Id::INFO, empty(limit - 1)))), None);
    assert_eq!(
        kind(file(el(Id::INFO, empty(limit)))),
        Some(ErrorKind::TooLarge(Id::INFO))
    );
    // The limit covers all of Tracks, however they are spread.
    let entry = bytes![track(5), empty(limit / 2)];
    let list = bytes![el(Id::TRACK_ENTRY, entry), empty(limit / 2)];
    let spread = file(bytes![info(), el(Id::TRACKS, list)]);
    assert_eq!(kind(spread), Some(ErrorKind::TooLarge(Id::TRACKS)));
    let group = |count| {
        blocks(el(
            Id::BLOCK_GROUP,
            bytes![el(Id::BLOCK, block(5, 0, 0, "x")), empty(count)],
        ))
    };
    let read = |count| {
        let events = Read::all(&group(count));
        let faults: Vec<_> = events.faults().into_iter().cloned().collect();
        (events.blocks().len(), faults)
    };
    assert_eq!(read(1024), (1, vec![]));
    let (blocks, faults) = read(1025);
    let kinds: Vec<_> = faults.into_iter().map(|fault| fault.kind).collect();
    assert_eq!(
        (blocks, kinds),
        (0, vec![ErrorKind::TooLarge(Id::BLOCK_GROUP)])
    );
}

/// It is only a hint, so being unable to hold it is no reason to stop.
#[test]
fn a_huge_seek_head_is_stepped_over() {
    let head = el(Id::SEEK_HEAD, vec![0; (4 << 20) + 1]);
    let read = Read::with(&file(bytes![head, info()]), Driver::Mapped);
    assert_eq!((read.error, read.events.len()), (None, 4));
}

/// A pipe holds everything from `retain_from` on, so that has to move even if nothing is reported.
#[test]
fn empty_clusters_do_not_pile_up() {
    let clusters = el(Id::CLUSTER, "").repeat(100);
    let file = file(bytes![info(), tracks(track(5)), clusters]);
    let mut reader = Reader::new();
    let mut have = 0..0;
    loop {
        match reader.read(have.start as u64, &file[have.clone()]) {
            Ok(Step::Need(range)) if range.end > file.len() as u64 => break,
            Ok(Step::Need(range)) => {
                let end = usize::try_from(range.end).unwrap();
                have = usize::try_from(reader.retain_from()).unwrap()..end;
                assert!(have.len() < 100, "still holding {have:?}");
            }
            Ok(Step::Event(_)) => {}
            other => panic!("{other:?}"),
        }
    }
}

/// Offsets stop at `u64::MAX`, so there must be an end to what is asked for.
#[test]
fn nothing_is_wanted_past_the_last_offset() {
    let start = (ebml().len() + 5) as u64;
    for short in 0..12 {
        let position = u64::MAX - start - short;
        let seek = bytes![
            el(Id::SEEK_ID, Id::TRACKS.get().to_be_bytes()),
            uint(Id::SEEK_POSITION, position)
        ];
        let head = el(Id::SEEK_HEAD, el(Id::SEEK, seek));
        let segment = bytes![head, info(), el(Id::CLUSTER, "")];
        let file = bytes![ebml(), open(Id::SEGMENT, segment)];
        let mut reader = Reader::new();
        let mut events = 0;
        let last = loop {
            match reader.read(0, &file) {
                Ok(Step::Event(_)) => events += 1,
                last => break last,
            }
        };
        assert_eq!(events, 4, "{last:?}");
        match last {
            Ok(Step::Need(range)) => assert!(range.start < range.end, "{range:?}"),
            other => {
                let kind = other.map_err(|error| error.kind);
                assert_eq!(kind, Err(ErrorKind::Missing(Id::TRACKS)));
            }
        }
    }
    // The same when the input really does end there.
    let file = bytes![ebml(), [0x18, 0x53]];
    let at = u64::MAX - file.len() as u64;
    let mut reader = Reader::starting_at(at);
    reader.set_len(u64::MAX);
    assert!(matches!(reader.read(at, &file), Ok(Step::Event(_))));
    let error = reader.read(at, &file).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Truncated);
}

/// A sound file that has most kinds of element in it, to damage.
pub(crate) fn varied() -> Bytes {
    let group = bytes![
        el(Id::BLOCK, block(6, 3, 0b0010, [2, 1, 1, 7, 8, 9])),
        uint(Id::BLOCK_DURATION, 4),
        el(Id::REFERENCE_BLOCK, [0xFE]),
    ];
    let cluster = bytes![
        simple(5, 0, 0b0110, [2, 0x82, 0xBF, 1, 2, 3, 4, 5]),
        el(Id::BLOCK_GROUP, group),
        el(Id::VOID, [0; 3]),
        simple(6, 5, 0b0100, [1, 7, 7]),
    ];
    blocks(cluster)
}

/// Another, whose Tracks comes last and says how frames are packed.
pub(crate) fn detoured() -> Bytes {
    let cluster = bytes![uint(Id::TIMESTAMP, 9), simple(5, 0, 0, "abc")];
    let cluster = el(Id::CLUSTER, cluster);
    let seek = |position| {
        let id = el(Id::SEEK_ID, Id::TRACKS.get().to_be_bytes());
        let seek = el(Id::SEEK, bytes![id, uint(Id::SEEK_POSITION, position)]);
        el(Id::SEEK_HEAD, seek)
    };
    let before = seek(0).len() + info().len() + cluster.len();
    let settings = el(Id::CONTENT_COMP_SETTINGS, "z");
    let algorithm = uint(Id::CONTENT_COMP_ALGO, 3);
    let step = bytes![
        uint(Id::CONTENT_ENCODING_SCOPE, 1),
        el(Id::CONTENT_COMPRESSION, bytes![algorithm, settings]),
    ];
    let packing = el(Id::CONTENT_ENCODINGS, el(Id::CONTENT_ENCODING, step));
    let late = tracks(bytes![track(5), packing]);
    file(bytes![seek(before as u64), info(), cluster, late])
}

/// So that damaging it starts from something that works.
#[test]
fn the_detour_is_taken() {
    let events = Read::all(&detoured());
    assert_eq!((events.blocks().len(), events.faults().len()), (1, 0));
    let packing = &events.tracks()[0].timing.packing;
    assert_eq!(packing, &Packing::Stripped(b"z".into()));
}

proptest! {
    /// The driver checks that requests are bounded, new and inside the file, and that it ends.
    #[test]
    fn damaged_files_end_the_same_however_they_arrive(
        detour in any::<bool>(),
        changes in vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
    ) {
        let mut file = if detour { detoured() } else { varied() };
        for (at, byte) in changes {
            let at = at.index(file.len());
            file[at] = byte;
        }
        let mapped = Read::with(&file, Driver::Mapped);
        prop_assert_eq!(&Read::with(&file, Driver::Exact), &mapped);
        let piped = Read::with(&file, Driver::Pipe(5));
        let truncated = |read: &Read| {
            read.error.as_ref().is_some_and(|error| error.kind == ErrorKind::Truncated)
        };
        // Where a pipe can't yet tell that the input is too short, it may get further.
        if !truncated(&mapped) && !truncated(&piped) {
            prop_assert_eq!(&piped, &mapped);
        } else {
            prop_assert!(piped.events.starts_with(&mapped.events));
        }
    }

    #[test]
    fn noise_after_a_sound_start(noise in vec(any::<u8>(), 0..200)) {
        let start = bytes![info(), tracks(track(5)), open(Id::CLUSTER, uint(Id::TIMESTAMP, 1))];
        let file = bytes![ebml(), open(Id::SEGMENT, bytes![start, noise])];
        prop_assert_eq!(Read::with(&file, Driver::Exact), Read::with(&file, Driver::Mapped));
    }
}
