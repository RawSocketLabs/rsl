//! Samples described in fragments.

use media_isobmff::{Code, ErrorKind};

use crate::build::*;
use crate::read::{Pick, Read, Row, find};
use crate::samples::stretches;

/// Offsets count from the start of `moof`.
const FROM_MOOF: u32 = 0x2_0000;

/// `tfhd` for track 7 with only these flags.
fn tfhd(flags: u32) -> Bytes {
    numbers(Code::TFHD, &[flags, 7])
}

fn tfdt(time: u32) -> Bytes {
    numbers(Code::TFDT, &[0, time])
}

/// `trun` of `count` samples that says only where they are.
fn trun(count: u32, offset: u32) -> Bytes {
    numbers(Code::TRUN, &[1, count, offset])
}

/// The packets in fragments of video track 7, with places counted from the first `moof`, and what was
/// wrong.
fn read(fragments: impl AsRef<[u8]>) -> (Vec<Row>, Vec<ErrorKind>) {
    let file = fragmented(fragments);
    let events = Read::all(&file);
    assert!(events.movie().fragmented);
    let start = find(&file, Code::MOOF);
    let mut rows = events.rows();
    for row in &mut rows {
        row.3 -= start;
    }
    (rows, events.fault_kinds())
}

fn samples(table: Code, from: u64) -> ErrorKind {
    ErrorKind::Samples { table, from }
}

#[test]
fn values_come_from_the_track_the_fragment_or_the_run() {
    let from_track = traf(bytes![tfhd(FROM_MOOF), tfdt(100), trun(2, 500)]);
    let rows = vec![(100, 100, 10, 500, 5, false), (110, 110, 10, 505, 5, false)];
    assert_eq!(read(moof(from_track)), (rows, vec![]));

    // Entry, duration, size and flags.
    let header = numbers(Code::TFHD, &[FROM_MOOF | 0x3A, 7, 1, 20, 6, 0]);
    let from_fragment = traf(bytes![header, tfdt(100), trun(2, 500)]);
    let rows = vec![(100, 100, 20, 500, 6, true), (120, 120, 20, 506, 6, true)];
    assert_eq!(read(moof(from_fragment)), (rows, vec![]));

    // Offset, then duration, size, flags and shift of each.
    let minus = (-3i32).cast_unsigned();
    let list = [0x100_0F01, 2, 500, 30, 7, 0, 9, 40, 8, 0x1_0000, minus];
    let from_run = traf(bytes![
        tfhd(FROM_MOOF),
        tfdt(100),
        numbers(Code::TRUN, &list)
    ]);
    let rows = vec![(109, 100, 30, 500, 7, true), (127, 130, 40, 507, 8, false)];
    assert_eq!(read(moof(from_run)), (rows, vec![]));
}

/// Often all but the first are the same, so that one gets its own flags.
#[test]
fn flags_for_the_first_sample() {
    for (flags, sizes) in [(0x5, &[][..]), (0x205, &[5, 5, 5])] {
        let list = [&[flags, 3, 0, 0][..], sizes].concat();
        let (rows, faults) = read(moof(traf(bytes![
            tfhd(FROM_MOOF),
            tfdt(0),
            numbers(Code::TRUN, &list)
        ])));
        let keys: Vec<_> = rows.iter().map(|row| row.5).collect();
        assert_eq!((keys, faults), (vec![true, false, false], vec![]));
    }
}

#[test]
fn times_of_64_bits() {
    let late = numbers(Code::TFDT, &[1 << 24, 1, 0]);
    let (rows, _) = read(moof(traf(bytes![tfhd(FROM_MOOF), late, trun(1, 0)])));
    assert_eq!(rows[0].1, 1 << 32);
    let too_late = numbers(Code::TFDT, &[1 << 24, u32::MAX, 0]);
    let (rows, faults) = read(moof(traf(bytes![tfhd(FROM_MOOF), too_late, trun(1, 0)])));
    let bad = ErrorKind::BadValue(Code::TFDT);
    assert_eq!((rows, faults), (vec![], vec![bad]));
    // The last time there can be, and a run that would go past it.
    let last = i64::MAX.cast_unsigned() - (1 << 32);
    let [high, low] = [last >> 32, last & 0xFFFF_FFFF].map(|half| u32::try_from(half).unwrap());
    let edge = numbers(Code::TFDT, &[1 << 24, high, low]);
    let (rows, faults) = read(moof(traf(bytes![tfhd(FROM_MOOF), edge, trun(1, 0)])));
    assert_eq!((rows, faults), (vec![], vec![samples(Code::TRUN, 0)]));
}

/// Without `tfdt`, a fragment goes on from the one before.
#[test]
fn fragments_without_a_time() {
    let next = || moof(traf(bytes![tfhd(FROM_MOOF), trun(2, 0)]));
    let times = |fragments: Bytes| {
        let (rows, faults) = read(fragments);
        (rows.iter().map(|row| row.1).collect::<Vec<_>>(), faults)
    };
    assert_eq!(times(next()), (vec![0, 10], vec![]));
    let both = bytes![next(), next()];
    assert_eq!(times(both), (vec![0, 10, 20, 30], vec![]));
    // This fragment says only that there is nothing for a while.
    let gap = moof(traf(numbers(Code::TFHD, &[FROM_MOOF | 0x1_0008, 7, 500])));
    let around = bytes![next(), gap, next()];
    assert_eq!(times(around), (vec![0, 10, 520, 530], vec![]));
    // After damage nobody knows, until the next that says.
    let broken = moof(traf(bytes![tfhd(FROM_MOOF), numbers(Code::TRUN, &[0])]));
    let known = moof(traf(bytes![tfhd(FROM_MOOF), tfdt(90), trun(1, 0)]));
    let missing = ErrorKind::Missing(Code::TFDT);
    assert_eq!(
        times(bytes![next(), broken, next(), known, next()]),
        (
            vec![0, 10, 90, 100, 110],
            vec![samples(Code::TRUN, 0), missing]
        )
    );
}

/// Damage may hide samples, and then the time after them is not known either.
#[test]
fn damage_that_may_hide_samples() {
    let sound = || traf(bytes![tfhd(FROM_MOOF), trun(1, 0)]);
    let missing = |code| ErrorKind::Missing(code);
    for (damaged, rows, fault) in [
        // An atom after the run can't be read.
        (
            traf(bytes![
                tfhd(FROM_MOOF),
                trun(1, 0),
                sized(Code::TRUN, 99, "")
            ]),
            2,
            ErrorKind::Overrun(Code::TRUN),
        ),
        // Whose samples these are can't be told.
        (traf(trun(1, 0)), 1, missing(Code::TFHD)),
        (
            traf(bytes![numbers(Code::TFHD, &[0]), trun(1, 0)]),
            1,
            ErrorKind::BadValue(Code::TFHD),
        ),
        (sized(Code::TRAF, 99, ""), 1, ErrorKind::Overrun(Code::TRAF)),
    ] {
        let read = read(bytes![moof(sound()), moof(damaged), moof(sound())]);
        assert_eq!(
            (read.0.len(), read.1),
            (rows, vec![fault, missing(Code::TFDT)])
        );
    }
}

/// How long a gap is may be left to `trex`, which may be absent.
#[test]
fn a_gap_of_unknown_length() {
    let head = file(bytes![Trak::default().bytes(), atom(Code::MVEX, "")]);
    let gap = moof(traf(numbers(Code::TFHD, &[FROM_MOOF | 0x1_0000, 7])));
    let header = numbers(Code::TFHD, &[FROM_MOOF | 0x3A, 7, 1, 20, 6, 0]);
    let next = moof(traf(bytes![header, trun(1, 0)]));
    let events = Read::all(&bytes![head, gap, next]);
    assert_eq!(events.rows(), []);
    let faults = events.fault_kinds();
    assert_eq!(
        faults,
        [samples(Code::TREX, 0), ErrorKind::Missing(Code::TFDT)]
    );
}

/// It also goes on from samples in `moov`, if all of those are known.
#[test]
fn fragments_after_samples_in_moov() {
    let times = |tables: Bytes| {
        let trak = Trak::default().with_tables(tables).bytes();
        let head = file(bytes![trak, atom(Code::MVEX, trex())]);
        let more = moof(traf(bytes![tfhd(FROM_MOOF), trun(1, 0)]));
        let events = Read::all(&bytes![head, more]);
        let times: Vec<_> = events.rows().iter().map(|row| row.1).collect();
        (times, events.fault_kinds())
    };
    assert_eq!(times(four()), (vec![0, 10, 20, 40, 60], vec![]));
    let missing = ErrorKind::Missing(Code::TFDT);
    let short = bytes![
        table(Code::STTS, &[[3, 10]]),
        table(Code::STSC, &[[1, 4, 1]]),
        alike(1, 4),
        table(Code::STCO, &[[0]]),
    ];
    let faults = vec![samples(Code::STTS, 3), missing.clone()];
    assert_eq!(times(short), (vec![0, 10, 20], faults));
    let faults = vec![ErrorKind::Missing(Code::STTS), missing];
    assert_eq!(times(alike(1, 4)), (vec![], faults));
}

/// Where data is, without an offset or a base to count from.
#[test]
fn data_follows_on() {
    let tracks = bytes![
        Trak::default().bytes(),
        Trak {
            tkhd: Trak::tkhd(8),
            ..Trak::default()
        }
        .bytes(),
        atom(
            Code::MVEX,
            bytes![trex(), numbers(Code::TREX, &[0, 8, 1, 10, 3, 0])]
        ),
    ];
    let head = file(tracks);
    let start = head.len() as u64;
    let at = |fragment: Bytes| {
        let events = Read::all(&bytes![head, moof(fragment)]);
        let rows = events.rows();
        let at: Vec<_> = rows.iter().map(|row| row.3 - start).collect();
        (at, events.fault_kinds())
    };
    let follows = |count| numbers(Code::TRUN, &[0, count]);
    let first = |truns: Bytes| traf(bytes![tfhd(0), tfdt(0), truns]);
    let second = |flags| {
        traf(bytes![
            numbers(Code::TFHD, &[flags, 8]),
            tfdt(0),
            follows(1)
        ])
    };
    // A run starts where the last ended, and so does the second track's data.
    let runs = bytes![trun(1, 300), follows(2)];
    assert_eq!(
        at(bytes![first(runs.clone()), second(0)]),
        (vec![300, 305, 310, 315], vec![])
    );
    // Unless it counts from `moof`.
    assert_eq!(
        at(bytes![first(runs), second(FROM_MOOF)]),
        (vec![300, 305, 310, 0], vec![])
    );
    // A run without samples can still say where the next one's are.
    assert_eq!(
        at(bytes![first(bytes![trun(0, 700), follows(1)])]),
        (vec![700], vec![])
    );
    // If the first is damaged, the second's place is unknown.
    let broken = first(bytes![trun(1, 300), numbers(Code::TRUN, &[0])]);
    assert_eq!(
        at(bytes![broken, second(0)]),
        (
            vec![300],
            vec![samples(Code::TRUN, 1), samples(Code::TFHD, 0)]
        )
    );
    assert_eq!(
        at(bytes![broken_header(), second(FROM_MOOF)]),
        (vec![0], vec![ErrorKind::Missing(Code::TFHD)])
    );
}

fn broken_header() -> Bytes {
    traf(tfdt(0))
}

#[test]
fn a_stored_base() {
    let header = |high, low| numbers(Code::TFHD, &[1, 7, high, low]);
    let file = |header: Bytes| fragmented(moof(traf(bytes![header, tfdt(0), trun(1, 4)])));
    let events = Read::all(&file(header(1, 6)));
    assert_eq!(events.rows()[0].3, (1 << 32) + 10);
    let events = Read::all(&file(header(u32::MAX, 0)));
    let bad = ErrorKind::BadValue(Code::TFHD);
    assert_eq!((events.rows(), events.fault_kinds()), (vec![], vec![bad]));
    // An offset may point back, but not to before the file.
    let back = |by: i32| {
        let run = numbers(Code::TRUN, &[1, 1, by.cast_unsigned()]);
        let file = fragmented(moof(traf(bytes![header(0, 100), tfdt(0), run])));
        let events = Read::all(&file);
        let at: Vec<_> = events.rows().iter().map(|row| row.3).collect();
        (at, events.fault_kinds())
    };
    assert_eq!(back(-100), (vec![0], vec![]));
    assert_eq!(back(-101), (vec![], vec![samples(Code::TRUN, 0)]));
}

/// Later samples would have the wrong times and places, so they go too. Earlier ones stay.
#[test]
fn a_damaged_run_ends_its_fragment() {
    let around = |bad: Bytes| {
        let runs = bytes![trun(1, 0), bad, trun(1, 0)];
        let (rows, faults) = read(moof(traf(bytes![tfhd(FROM_MOOF), tfdt(0), runs])));
        assert_eq!(rows.len(), 1);
        let [fault] = faults.try_into().expect("one fault");
        fault
    };
    // Too few rows, a header cut short, and data past the last byte there can be.
    let trun_at_1 = samples(Code::TRUN, 1);
    assert_eq!(around(numbers(Code::TRUN, &[0x101, 2, 0, 1])), trun_at_1);
    assert_eq!(around(numbers(Code::TRUN, &[1, 2])), trun_at_1);
    let edge = numbers(Code::TFHD, &[1, 7, u32::MAX >> 1, u32::MAX - 7]);
    let runs = bytes![trun(1, 0), trun(1, 3)];
    let (rows, faults) = read(moof(traf(bytes![edge, tfdt(0), runs])));
    assert_eq!((rows.len(), faults), (1, vec![trun_at_1]));
}

#[test]
fn an_entry_that_is_not_there() {
    let header = |entry| numbers(Code::TFHD, &[FROM_MOOF | 2, 7, entry]);
    for entry in [0, 2] {
        let (rows, faults) = read(moof(traf(bytes![header(entry), tfdt(0), trun(1, 0)])));
        assert_eq!((rows, faults), (vec![], vec![samples(Code::TFHD, 0)]));
    }
    // The number may have come from `trex`.
    let defaults = numbers(Code::TREX, &[0, 7, 2, 10, 5, 0]);
    let head = file(bytes![Trak::default().bytes(), atom(Code::MVEX, defaults)]);
    let fragment = moof(traf(bytes![tfhd(FROM_MOOF), tfdt(0), trun(1, 0)]));
    let events = Read::all(&bytes![head, fragment]);
    assert_eq!(events.fault_kinds(), [samples(Code::TREX, 0)]);
}

/// `trex` is required, but only matters for what fragments leave out.
#[test]
fn a_track_without_defaults() {
    let head = file(bytes![Trak::default().bytes(), atom(Code::MVEX, "")]);
    let faults = |header: &[u32], run: &[u32]| {
        let parts = bytes![
            numbers(Code::TFHD, header),
            tfdt(0),
            numbers(Code::TRUN, run)
        ];
        let events = Read::all(&bytes![head, moof(traf(parts))]);
        (events.rows().len(), events.fault_kinds())
    };
    let missing = (0, vec![samples(Code::TREX, 0)]);
    assert_eq!(faults(&[FROM_MOOF, 7], &[1, 1, 0]), missing);
    // Entry, duration and size, but no flags.
    let most = [FROM_MOOF | 0x1A, 7, 1, 20, 6];
    assert_eq!(faults(&most, &[1, 1, 0]), missing);
    assert_eq!(faults(&most, &[5, 1, 0, 0]), (1, vec![]));
    assert_eq!(faults(&most, &[5, 2, 0, 0]), missing);
    assert_eq!(faults(&most, &[0x401, 2, 0, 0, 0]), (2, vec![]));
}

#[test]
fn defaults_for_a_track_that_is_not_there_or_twice() {
    let stray = numbers(Code::TREX, &[0, 9, 1, 10, 5, 0]);
    let cut = numbers(Code::TREX, &[0, 7]);
    let mvex = bytes![trex(), trex(), stray, cut, atom(code("mehd"), [0; 8])];
    let events = Read::all(&file(bytes![
        Trak::default().bytes(),
        atom(Code::MVEX, mvex)
    ]));
    assert_eq!(
        events.fault_kinds(),
        [
            ErrorKind::Duplicate(Code::TREX),
            ErrorKind::UnknownTrack(9),
            ErrorKind::BadValue(Code::TREX)
        ]
    );
    assert_eq!(events.movie().fragment_duration, Some(0));
    assert_eq!(events.atoms(), []);
}

#[test]
fn a_fragment_of_an_unknown_track() {
    let header = numbers(Code::TFHD, &[FROM_MOOF, 9]);
    let stray = traf(bytes![header, trun(1, 0), atom(code("senc"), "")]);
    // The track it does name is not this one, whose time is still known.
    let sound = traf(bytes![tfhd(FROM_MOOF), trun(1, 0)]);
    let events = Read::all(&fragmented(moof(bytes![stray, sound])));
    assert_eq!(events.rows().len(), 1);
    assert_eq!(events.fault_kinds(), [ErrorKind::UnknownTrack(9)]);
    assert_eq!(events.atoms(), [code("senc")]);
}

#[test]
fn atoms_inside_a_fragment() {
    let parts = bytes![
        tfhd(FROM_MOOF),
        tfhd(FROM_MOOF),
        tfdt(0),
        atom(code("senc"), [0; 9]),
        trun(1, 0)
    ];
    let mfhd = numbers(code("mfhd"), &[0, 1]);
    let events = Read::all(&fragmented(moof(bytes![mfhd, traf(parts)])));
    assert_eq!(events.atoms(), [code("mfhd")]);
    assert_eq!(events.fault_kinds(), [ErrorKind::Duplicate(Code::TFHD)]);
    let samples = events.samples()[0];
    assert_eq!((samples.track, samples.sample_count()), (0, 1));
    assert_eq!(samples.other[0].code, Code::SENC);
    assert!(samples.sample_encryption);
    assert!(!events.track().sample_encryption);
    assert_eq!(samples.atom.code, Code::TRAF);
}

/// Uncompressed sound is put together here too, unless the run treats samples one by one.
#[test]
fn uncompressed_sound() {
    let trak = Trak::sound(sound(code("ipcm"), 1, 16, "")).bytes();
    let trex = numbers(Code::TREX, &[0, 7, 1, 1, 2, 0]);
    let head = file(bytes![trak, atom(Code::MVEX, trex)]);
    let rows = |run: Bytes| {
        let parts = bytes![tfhd(FROM_MOOF), tfdt(0), run];
        let events = Read::all(&bytes![head, moof(traf(parts))]);
        assert_eq!(events.fault_kinds(), []);
        let rows = events.rows();
        let rows = rows.iter().map(|row| (row.1, row.2, row.4));
        rows.collect::<Vec<_>>()
    };
    assert_eq!(rows(trun(1500, 0)), [(0, 1024, 2048), (1024, 476, 952)]);
    let each = numbers(Code::TRUN, &[0x201, 2, 0, 2, 2]);
    assert_eq!(rows(each), [(0, 1, 2), (1, 1, 2)]);
}

/// As in `moov`, sound may have its size given as 1, whether or not its run has rows.
#[test]
fn sound_whose_size_is_given_as_1() {
    let read = |codec, run: &[u32]| {
        let trak = Trak::sound(sound(code(codec), 2, 16, "")).bytes();
        let size_1 = numbers(Code::TREX, &[0, 7, 1, 10, 1, 0]);
        let head = file(bytes![trak, atom(Code::MVEX, size_1)]);
        let run = numbers(Code::TRUN, run);
        let events = Read::all(&bytes![head, moof(traf(bytes![tfhd(FROM_MOOF), run]))]);
        let sizes: Vec<_> = events.rows().iter().map(|row| row.4).collect();
        (sizes, events.fault_kinds())
    };
    assert_eq!(read("sowt", &[1, 2, 0]), (vec![8], vec![]));
    assert_eq!(read("sowt", &[0x101, 2, 0, 10, 10]), (vec![4, 4], vec![]));
    for run in [&[1, 2, 0][..], &[0x101, 2, 0, 10, 10]] {
        assert_eq!(read("ima4", run), (vec![], vec![samples(Code::STSD, 0)]));
    }
}

#[test]
fn stretches_of_fragments() {
    let rows = numbers(Code::TRUN, &[0x900, 2, 3, 0, 4, 1]);
    let first = traf(bytes![
        tfhd(FROM_MOOF),
        tfdt(100),
        trun(u32::MAX, 0),
        trun(0, 0)
    ]);
    let second = traf(bytes![tfhd(FROM_MOOF), tfdt(50), rows]);
    let file = fragmented(bytes![moof(first), moof(second)]);
    let expected = [
        (u32::MAX.into(), 100, 10, Some(0)),
        (1, 50, 3, Some(0)),
        (1, 53, 4, Some(1)),
    ];
    assert_eq!(stretches(&file), expected);
}

#[test]
fn fragment_duration_is_separate_from_the_movie_header() {
    let movie = |fields: &[u32]| {
        let mehd = numbers(Code::MEHD, fields);
        Read::all(&file(bytes![
            Trak::default().bytes(),
            atom(Code::MVEX, mehd)
        ]))
    };
    let original = Read::all(&file(Trak::default().bytes()));
    assert_eq!(original.movie().fragment_duration, None);
    for (fields, duration) in [
        (&[0, 1024][..], 1024),
        (&[1 << 24, 3, 9], (3_u64 << 32) + 9),
    ] {
        let events = movie(fields);
        assert_eq!(events.fault_kinds(), []);
        assert_eq!(events.movie().duration, original.movie().duration);
        assert_eq!(events.movie().fragment_duration, Some(duration));
    }
    for bad in [&[0][..], &[1 << 24, 42], &[2 << 24, 1, 2]] {
        let events = movie(bad);
        assert_eq!(events.movie().fragment_duration, None);
        assert_eq!(events.fault_kinds(), [ErrorKind::BadValue(Code::MEHD)]);
    }
    let mehd = numbers(Code::MEHD, &[0, 1234]);
    let repeated = atom(Code::MVEX, mehd.repeat(2));
    let events = Read::all(&file(bytes![Trak::default().bytes(), repeated]));
    assert_eq!(events.movie().fragment_duration, Some(1234));
    assert_eq!(events.fault_kinds(), [ErrorKind::Duplicate(Code::MEHD)]);
}

#[test]
fn encryption_groups_are_distinct_from_other_sample_groups() {
    for (code, group, encrypted) in [
        (Code::SGPD, b"seig", true),
        (Code::SBGP, b"seig", true),
        (Code::SGPD, b"roll", false),
        (Code::SBGP, b"prol", false),
        (Code::SENC, b"\0\0\0\0", true),
    ] {
        let signal = numbers(code, &[0, u32::from_be_bytes(*group), 0]);
        let tables = bytes![four(), signal];
        let events = Read::all(&single(&Trak::default().with_tables(tables)));
        assert_eq!(events.track().sample_encryption, encrypted);
        assert_eq!(events.samples()[0].sample_encryption, encrypted);

        let parts = bytes![tfhd(FROM_MOOF), tfdt(0), signal, trun(1, 0)];
        let events = Read::all(&fragmented(moof(traf(parts))));
        assert_eq!(events.samples()[0].sample_encryption, encrypted);
        assert!(!events.track().sample_encryption);
    }
}
