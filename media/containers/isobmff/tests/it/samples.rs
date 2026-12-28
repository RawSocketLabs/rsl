//! What the tables in `moov` say of samples.

use media_isobmff::{Code, ErrorKind, Stretch};

use crate::build::*;
use crate::read::{Pick, Read, Row, find};

/// The packets of a video track with these tables, and what was wrong with them.
fn read(tables: impl AsRef<[u8]>) -> (Vec<Row>, Vec<ErrorKind>) {
    let events = Read::all(&single(&Trak::default().with_tables(tables)));
    (events.rows(), events.fault_kinds())
}

/// [`four`] with some tables put in place of its own, or added.
fn changed(tables: &[Bytes]) -> Bytes {
    let of = |table: &[u8]| table[4..8].to_vec();
    let own = [
        table(Code::STTS, &[[2, 10], [2, 20]]),
        table(Code::STSC, &[[1, 2, 1]]),
        sizes(&[1, 2, 3, 4]),
        table(Code::STCO, &[[1000], [2000]]),
    ];
    let kept = own
        .into_iter()
        .filter(|own| tables.iter().all(|table| of(table) != of(own)));
    kept.chain(tables.iter().cloned()).flatten().collect()
}

fn samples(table: Code, from: u64) -> ErrorKind {
    ErrorKind::Samples { table, from }
}

/// The stretches of all samples, as their count, decode time, duration and shift.
pub(crate) fn stretches(file: &[u8]) -> Vec<(u64, i64, u32, Option<i32>)> {
    let events = Read::all(file);
    let samples = events.samples().into_iter();
    let facts = |stretch: Stretch| {
        (
            stretch.samples,
            stretch.dts,
            stretch.duration,
            stretch.shift,
        )
    };
    samples
        .flat_map(|samples| samples.stretches().map(facts).collect::<Vec<_>>())
        .collect()
}

const FOUR: [Row; 4] = [
    (0, 0, 10, 1000, 1, true),
    (10, 10, 10, 1001, 2, true),
    (20, 20, 20, 2000, 3, true),
    (40, 40, 20, 2003, 4, true),
];

#[test]
fn times_places_and_sizes() {
    assert_eq!(read(four()), (FOUR.to_vec(), vec![]));
    let events = Read::all(&single(&Trak::default().with_tables(four())));
    let samples = events.samples()[0];
    assert_eq!((samples.track, samples.sample_count()), (0, 4));
    assert_eq!(samples.data_end(), Some(2007));
    assert_eq!(samples.atom.code, Code::STBL);
    let kept: Vec<_> = samples.clone().into_packets().collect();
    assert_eq!(kept, samples.packets().collect::<Vec<_>>());
}

#[test]
fn stretches_end_where_either_table_changes() {
    let of = |tables: Bytes| stretches(&single(&Trak::default().with_tables(tables)));
    assert_eq!(of(four()), [(2, 0, 10, Some(0)), (2, 20, 20, Some(0))]);
    // The row for no samples changes nothing, and nothing says when the last is presented.
    let shifts = table(Code::CTTS, &[[1, 5], [0, 9], [2, 7]]);
    let expected = [
        (1, 0, 10, Some(5)),
        (1, 10, 10, Some(7)),
        (1, 20, 20, Some(7)),
        (1, 40, 20, None),
    ];
    assert_eq!(of(changed(&[shifts])), expected);
}

/// Walking through its packets would take minutes.
#[test]
fn a_few_bytes_can_stand_for_billions_of_samples() {
    let most = u32::MAX;
    let tables = changed(&[
        table(Code::STTS, &[[most, 3]]),
        table(Code::STSC, &[[1, most, 1]]),
        alike(1, most),
        table(Code::STCO, &[[1000]]),
    ]);
    let file = single(&Trak::default().with_tables(tables));
    assert_eq!(stretches(&file), [(most.into(), 0, 3, Some(0))]);
}

#[test]
fn chunks_that_differ_in_length_and_setup() {
    let both = bytes![picture(code("avc1"), ""), picture(code("hvc1"), "")];
    let mut trak = Trak::default().with_tables(changed(&[
        table(Code::STSC, &[[1, 1, 1], [3, 0, 1], [4, 2, 2]]),
        table(Code::STCO, &[[100], [200], [300], [400]]),
    ]));
    trak.stsd = Trak::stsd(both);
    let events = Read::all(&single(&trak));
    let packets = events.samples()[0].packets();
    let places: Vec<_> = packets
        .map(|packet| {
            let range = packet.payload.ranges().next().unwrap();
            (packet.setup, range.start)
        })
        .collect();
    assert_eq!(places, [(0, 100), (0, 200), (1, 400), (1, 403)]);
    assert_eq!(events.fault_kinds(), []);
}

/// Version 0 calls them unsigned, but encoders write negative ones there too.
#[test]
fn presentation_may_be_before_or_after_decoding() {
    for version in [0, 1 << 24] {
        let shifts = words(&[version, 3, 1, 30, 2, 0, 1, (-5i32).cast_unsigned()]);
        let (rows, faults) = read(changed(&[atom(Code::CTTS, shifts)]));
        let pts: Vec<_> = rows.iter().map(|row| row.0).collect();
        assert_eq!((pts, faults), (vec![30, 10, 20, 35], vec![]));
    }
}

#[test]
fn places_to_start() {
    let keys = |stss: Bytes| {
        let (rows, faults) = read(changed(&[stss]));
        let keys: Vec<_> = rows.iter().map(|row| row.5).collect();
        (keys, faults)
    };
    let sound = keys(table(Code::STSS, &[[1], [3]]));
    assert_eq!(sound, (vec![true, false, true, false], vec![]));
    // Present but empty: none.
    let none = keys(table::<1>(Code::STSS, &[]));
    assert_eq!(none, (vec![false; 4], vec![]));
    // Zero, a repeat, one that goes back and one past the end are left out.
    let bad = ErrorKind::BadValue(Code::STSS);
    let odd = keys(table(Code::STSS, &[[0], [2], [2], [1], [4], [5]]));
    assert_eq!(odd, (vec![false, true, false, true], vec![bad.clone()]));
    let cut = keys(claimed(Code::STSS, 2, &[[2]]));
    assert_eq!(cut, (vec![false, true, false, false], vec![bad.clone()]));
    let empty = keys(atom(Code::STSS, [0; 7]));
    assert_eq!(empty, (vec![false; 4], vec![bad]));
}

/// Without `stss` every sample is a place to start, and without `ctts` each is shown as it is
/// decoded. That is not so if they are there and can't be read.
#[test]
fn a_table_that_is_lost_is_not_a_table_that_is_absent() {
    let read = |tables: Bytes| {
        let events = Read::all(&single(&Trak::default().with_tables(tables)));
        let packets: Vec<_> = events.samples()[0].packets().collect();
        let dts: Vec<_> = packets.iter().map(|packet| packet.dts).collect();
        assert_eq!(dts, [Some(0), Some(10), Some(20), Some(40)]);
        let has_pts = packets.iter().all(|packet| packet.pts.is_some());
        let no_pts = packets.iter().all(|packet| packet.pts.is_none());
        assert!(has_pts || no_pts);
        let keys = packets.iter().filter(|packet| packet.key).count();
        (has_pts, keys, events.fault_kinds())
    };
    assert_eq!(read(four()), (true, 4, vec![]));
    let bad = |code| vec![ErrorKind::BadValue(code)];
    let shifts = changed(&[atom(Code::CTTS, [0; 7])]);
    assert_eq!(read(shifts), (false, 4, bad(Code::CTTS)));
    let sync = changed(&[atom(Code::STSS, [0; 7])]);
    assert_eq!(read(sync), (true, 0, bad(Code::STSS)));
    // They may have come after the damage.
    let overrun = |code| vec![ErrorKind::Overrun(code)];
    let broken = bytes![four(), sized(Code::STSS, 99, "")];
    assert_eq!(read(broken), (false, 0, overrun(Code::STSS)));
    let known = bytes![
        table(Code::STSS, &[[1]]),
        table(Code::CTTS, &[[4, 0]]),
        four(),
        sized(Code::FREE, 99, "")
    ];
    assert_eq!(read(known), (true, 1, overrun(Code::FREE)));
}

/// Files should have one or the other.
#[test]
fn two_tables_for_the_same_thing() {
    let small = atom(Code::STZ2, bytes![[0; 7], [8], words(&[4]), [9; 4]]);
    let (rows, faults) = read(bytes![four(), small]);
    assert_eq!(
        (rows, faults),
        (FOUR.to_vec(), vec![ErrorKind::Duplicate(Code::STZ2)])
    );
}

#[test]
fn the_first_bad_place_to_start_is_the_one_reported() {
    let tables = changed(&[table(Code::STSS, &[[2], [2], [9]])]);
    let file = single(&Trak::default().with_tables(tables));
    let events = Read::all(&file);
    assert_eq!(events.faults()[0].at, find(&file, Code::STSS) + 16 + 4);
}

#[test]
fn sizes_in_4_8_and_16_bits() {
    let small = |bits: u8, stored: &[u8]| {
        let head = bytes![[0; 7], [bits], words(&[4])];
        let stz2 = atom(Code::STZ2, bytes![head, stored]);
        let tables = bytes![
            table(Code::STTS, &[[4, 1]]),
            table(Code::STSC, &[[1, 4, 1]]),
            table(Code::STCO, &[[0]]),
            stz2,
        ];
        let (rows, faults) = read(tables);
        let sizes: Vec<_> = rows.iter().map(|row| row.4).collect();
        (sizes, faults)
    };
    assert_eq!(small(4, &[0x1F, 0x30]), (vec![1, 15, 3, 0], vec![]));
    assert_eq!(small(8, &[1, 200, 3, 4]), (vec![1, 200, 3, 4], vec![]));
    assert_eq!(
        small(16, &[1, 0, 0, 2, 0, 3, 0, 4]),
        (vec![256, 2, 3, 4], vec![])
    );
    assert_eq!(
        small(16, &[1, 0, 0, 2, 0]),
        (vec![256, 2], vec![samples(Code::STZ2, 2)])
    );
    assert_eq!(
        small(5, &[0; 8]),
        (vec![], vec![ErrorKind::BadValue(Code::STZ2)])
    );
}

#[test]
fn chunk_offsets_of_64_bits() {
    let long = atom(
        Code::CO64,
        bytes![words(&[0, 2]), words(&[1, 0]), words(&[0, 9])],
    );
    // It is preferred to `stco`, if a file should have both.
    let (rows, faults) = read(changed(&[long]));
    let at: Vec<_> = rows.iter().map(|row| row.3).collect();
    let start = 1 << 32;
    let unused = ErrorKind::Duplicate(Code::STCO);
    assert_eq!((at, faults), (vec![start, start + 1, 9, 12], vec![unused]));

    let far = atom(
        Code::CO64,
        bytes![words(&[0, 2]), words(&[0, 9]), [0x80], [0; 7]],
    );
    let file = single(&Trak::default().with_tables(changed(&[far])));
    let events = Read::all(&file);
    assert_eq!(events.rows().len(), 2);
    let fault = events.faults()[1];
    let second = find(&file, Code::CO64) + 16 + 8;
    assert_eq!((fault.at, &fault.kind), (second, &samples(Code::CO64, 2)));
}

/// A table that falls short ends the samples there, and nothing after is guessed at.
#[test]
fn tables_that_describe_too_few() {
    let short = |table: Bytes, code, from: usize| {
        let (rows, faults) = read(changed(&[table]));
        assert_eq!(rows, FOUR[..from], "{code}");
        assert_eq!(faults, [samples(code, from as u64)]);
    };
    short(table(Code::STTS, &[[2, 10], [1, 20]]), Code::STTS, 3);
    short(claimed(Code::STTS, 2, &[[2, 10]]), Code::STTS, 2);
    short(table(Code::STCO, &[[1000]]), Code::STCO, 2);
    short(claimed(Code::STCO, 2, &[[1000]]), Code::STCO, 2);
    short(table::<3>(Code::STSC, &[]), Code::STSC, 0);
    // The first run must start at chunk 1.
    short(table(Code::STSC, &[[2, 2, 1]]), Code::STSC, 0);
    // No such entry.
    short(table(Code::STSC, &[[1, 2, 0]]), Code::STSC, 0);
    short(table(Code::STSC, &[[1, 2, 1], [2, 2, 2]]), Code::STSC, 2);
    // Runs that go back or stay put leave it open how long the one before is.
    short(table(Code::STSC, &[[1, 2, 1], [1, 2, 1]]), Code::STSC, 2);
    let sizes = atom(Code::STSZ, words(&[0, 0, 4, 1, 2, 3]));
    short(sizes, Code::STSZ, 3);
}

/// How long the last run that is left lasted is not known, only that it had one chunk.
#[test]
fn chunk_runs_that_are_cut_off() {
    let tables = |runs: Bytes| {
        bytes![
            table(Code::STTS, &[[6, 10]]),
            runs,
            sizes(&[1, 2, 3, 4, 5, 6]),
            table(Code::STCO, &[[1000], [2000], [3000], [4000]]),
        ]
    };
    let places = |runs| {
        let (rows, faults) = read(tables(runs));
        let places: Vec<_> = rows.iter().map(|row| row.3).collect();
        (places, faults)
    };
    let whole = table(Code::STSC, &[[1, 2, 1], [3, 1, 1]]);
    let expected = vec![1000, 1001, 2000, 2003, 3000, 4000];
    assert_eq!(places(whole), (expected, vec![]));
    let cut = claimed(Code::STSC, 2, &[[1, 2, 1]]);
    assert_eq!(
        places(cut),
        (vec![1000, 1001], vec![samples(Code::STSC, 2)])
    );
}

/// Two tables that both fail are each blamed for what they lack.
#[test]
fn chunk_runs_and_offsets_that_both_fail() {
    let runs = |rows| table(Code::STSC, rows);
    let (rows, faults) = read(changed(&[
        runs(&[[1, 1, 1], [3, 1, 2]]),
        claimed(Code::STCO, 4, &[[1000]]),
    ]));
    assert_eq!(rows.len(), 1);
    assert_eq!(faults, [samples(Code::STCO, 1), samples(Code::STSC, 2)]);
    let (rows, faults) = read(changed(&[
        runs(&[[1, 1, 1], [2, 1, 2]]),
        claimed(Code::STCO, 4, &[[1000]]),
    ]));
    assert_eq!(rows.len(), 1);
    let bad = ErrorKind::BadValue(Code::STCO);
    assert_eq!(faults, [bad, samples(Code::STSC, 1)]);
}

/// Each table that falls short is named, and the shortest counts.
#[test]
fn several_short_tables() {
    let (rows, faults) = read(changed(&[
        table(Code::STTS, &[[3, 10]]),
        table(Code::STCO, &[[1000]]),
    ]));
    assert_eq!(rows.len(), 2);
    assert_eq!(faults, [samples(Code::STTS, 3), samples(Code::STCO, 2)]);
}

/// Where a frame is and when it decodes are known without `ctts`, so no frame is lost for it.
#[test]
fn a_table_of_shifts_that_falls_short() {
    let shifted = |ctts: Bytes| {
        let trak = Trak::default().with_tables(changed(&[ctts]));
        let events = Read::all(&single(&trak));
        let packets = events.samples()[0].packets();
        let pts: Vec<_> = packets.map(|packet| packet.pts).collect();
        (pts, events.fault_kinds())
    };
    let bad = vec![ErrorKind::BadValue(Code::CTTS)];
    let cut = claimed(Code::CTTS, 2, &[[3, 5]]);
    let some = vec![Some(5), Some(15), Some(25), None];
    assert_eq!(shifted(cut), (some, bad.clone()));
    let short = table(Code::CTTS, &[[1, 0], [0, 7], [1, 1]]);
    let some = vec![Some(0), Some(11), None, None];
    assert_eq!(shifted(short), (some, bad.clone()));
    let none = claimed::<2>(Code::CTTS, 9, &[]);
    assert_eq!(shifted(none), (vec![None; 4], bad));
    // One that lists nothing on purpose shifts nothing.
    let empty = table::<2>(Code::CTTS, &[]);
    let all = vec![Some(0), Some(10), Some(20), Some(40)];
    assert_eq!(shifted(empty), (all, vec![]));
}

#[test]
fn a_count_of_no_samples_beside_tables_that_have_some() {
    let (rows, faults) = read(changed(&[sizes(&[])]));
    assert_eq!(
        (rows, faults),
        (vec![], vec![ErrorKind::Surplus(Code::STTS)])
    );
}

#[test]
fn tables_that_describe_too_many() {
    for (table, code) in [
        (table(Code::STTS, &[[2, 10], [9, 20]]), Code::STTS),
        (table(Code::CTTS, &[[9, 0]]), Code::CTTS),
        (table(Code::STSC, &[[1, 2, 1], [2, 3, 1]]), Code::STSC),
    ] {
        let (rows, faults) = read(changed(&[table]));
        assert_eq!(rows, FOUR, "{code}");
        assert_eq!(faults, [ErrorKind::Surplus(code)]);
    }
}

/// Rows past the last sample are no loss, but say that something is off.
#[test]
fn a_table_that_breaks_after_the_last_sample() {
    let bad = |table: Bytes, code| {
        let (rows, faults) = read(changed(&[table]));
        assert_eq!(rows, FOUR, "{code}");
        assert_eq!(faults, [ErrorKind::BadValue(code)]);
    };
    bad(claimed(Code::STTS, 3, &[[2, 10], [2, 20]]), Code::STTS);
    bad(claimed(Code::CTTS, 2, &[[4, 0]]), Code::CTTS);
    bad(claimed(Code::STCO, 3, &[[1000], [2000]]), Code::STCO);
    bad(table(Code::STSC, &[[1, 2, 1], [9, 2, 7]]), Code::STSC);
    // Nothing is wrong with `dref` if no sample needs it.
    let mut trak =
        Trak::default().with_tables(changed(&[table(Code::STSC, &[[1, 2, 1], [9, 2, 2]])]));
    let elsewhere = bytes![[0; 6], [0, 2], [0; 70]];
    trak.stsd = Trak::stsd(bytes![
        picture(code("avc1"), ""),
        atom(code("avc1"), elsewhere)
    ]);
    trak.dref = Trak::dref(&[1, 0]);
    let events = Read::all(&single(&trak));
    assert_eq!(events.rows(), FOUR);
    assert_eq!(events.fault_kinds(), [ErrorKind::BadValue(Code::STSC)]);
}

#[test]
fn a_missing_table_leaves_the_track_without_samples() {
    for code in [Code::STTS, Code::STSC, Code::STSZ, Code::STCO] {
        let all = four();
        let mut rest = &all[..];
        let mut kept = Vec::new();
        while !rest.is_empty() {
            let size = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            if rest[4..8] != code.0 {
                kept.extend_from_slice(&rest[..size]);
            }
            rest = &rest[size..];
        }
        let events = Read::all(&single(&Trak::default().with_tables(kept)));
        assert_eq!((events.track().id, events.samples().len()), (7, 0));
        assert_eq!(events.fault_kinds(), [ErrorKind::Missing(code)]);
    }
}

/// A clock that would run past the last tick this crate can give.
#[test]
fn times_that_do_not_fit() {
    let long = [u32::MAX, u32::MAX];
    let tables = bytes![
        table(Code::STTS, &[[2, 10], long]),
        table(Code::STSC, &[[1, u32::MAX, 1]]),
        alike(1, 4),
        table(Code::STCO, &[[0]]),
    ];
    let (rows, faults) = read(tables);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        faults,
        [samples(Code::STTS, 2), ErrorKind::Surplus(Code::STSC)]
    );
}

#[test]
fn samples_in_another_file() {
    let mut trak = Trak::default().with_tables(four());
    trak.dref = Trak::dref(&[0]);
    let events = Read::all(&single(&trak));
    assert!(events.track().entries[0].external);
    assert_eq!(events.samples().len(), 0);
    assert_eq!(events.fault_kinds(), [samples(Code::DREF, 0)]);
    assert!(
        events.faults()[0]
            .to_string()
            .ends_with("the samples after the first 0 are in another file")
    );
    // Not said, so taken to be here.
    trak.dref = Bytes::new();
    let events = Read::all(&single(&trak));
    assert_eq!(events.rows().len(), 4);
    assert_eq!(events.fault_kinds(), [ErrorKind::Missing(Code::DREF)]);
}

/// Tables for `count` samples of `size` bytes and one tick each, in chunks of `chunk`.
fn plain(size: u32, count: u32, chunk: u32) -> Bytes {
    let chunks: Vec<_> = (0..count.div_ceil(chunk))
        .map(|index| [index * 100_000])
        .collect();
    let last = u32::try_from(chunks.len()).unwrap();
    let left = count - (last - 1) * chunk;
    let runs = [[1, chunk, 1], [last, left, 1]];
    bytes![
        table(Code::STTS, &[[count, 1]]),
        table(Code::STSC, if last > 1 { &runs } else { &runs[..1] }),
        alike(size, count),
        table(Code::STCO, &chunks),
    ]
}

/// Time, duration, place and size of a packet.
type Pack = (i64, u64, u64, u64);

/// What there is of each packet of a sound track with the entry `entry`.
fn packed(entry: Bytes, tables: Bytes) -> (Vec<Pack>, Vec<ErrorKind>) {
    let events = Read::all(&single(&Trak::sound(entry).with_tables(tables)));
    let rows = events.rows();
    let rows = rows
        .iter()
        .map(|&(_, dts, duration, at, size, _)| (dts, duration, at, size));
    (rows.collect(), events.fault_kinds())
}

#[test]
fn uncompressed_sound_comes_1024_frames_at_a_time() {
    let entry = sound(code("sowt"), 2, 16, "");
    let expected = vec![
        (0, 1024, 0, 4096),
        (1024, 476, 4096, 1904),
        (1500, 100, 100_000, 400),
    ];
    let read = packed(entry.clone(), plain(4, 1600, 1500));
    assert_eq!(read, (expected.clone(), vec![]));
    // QuickTime may call the size 1 whatever it is.
    let read = packed(entry, plain(1, 1600, 1500));
    assert_eq!(read, (expected, vec![]));
    // For compressed sound a sample is a packet.
    let (rows, _) = packed(sound(code("mp4a"), 2, 16, ""), plain(4, 3, 2));
    assert_eq!(rows.len(), 3);
    // These say 16 bits, and mean the size before coding.
    let (rows, _) = packed(sound(code("ulaw"), 2, 16, ""), plain(2, 1024, 1024));
    assert_eq!(rows, [(0, 1024, 0, 2048)]);
}

/// A packet has one duration, so it can't be right if its samples differ.
#[test]
fn a_packet_ends_where_samples_last_longer() {
    let tables = |rows: &[[u32; 2]]| {
        bytes![
            table(Code::STTS, rows),
            table(Code::STSC, &[[1, 1500, 1]]),
            alike(4, 1500),
            table(Code::STCO, &[[0]]),
        ]
    };
    let stereo = || sound(code("sowt"), 2, 16, "");
    let rows = |list: &[[u32; 2]]| packed(stereo(), tables(list));
    let split = [
        (0, 100, 0, 400),
        (100, 2048, 400, 4096),
        (2148, 752, 4496, 1504),
    ];
    assert_eq!(rows(&[[100, 1], [1400, 2]]), (split.to_vec(), vec![]));
    // Rows that say the same are one.
    let whole = [(0, 1024, 0, 4096), (1024, 476, 4096, 1904)];
    let same = [[100, 1], [0, 7], [1300, 1], [100, 1]];
    assert_eq!(rows(&same), (whole.to_vec(), vec![]));
}

/// With compression ID 0, tables count uncompressed samples and the entry says how many make a
/// packet of how many bytes.
#[test]
fn quicktime_compressed_sound_counted_in_plain_samples() {
    let layout = |compression| {
        let packets = words(&[64, 34, 68, 2]);
        longer_sound(code("ima4"), 1, [2, 16], compression, packets)
    };
    let read = packed(layout(0), plain(1, 192, 128));
    let expected = vec![(0, 64, 0, 68), (64, 64, 68, 68), (128, 64, 100_000, 68)];
    assert_eq!(read, (expected, vec![]));
    // With −2 a sample is a packet, as in MP4.
    let read = packed(layout(-2), plain(68, 2, 2));
    assert_eq!(read, (vec![(0, 1, 0, 68), (1, 1, 68, 68)], vec![]));
    // A chunk can't hold half of a packet.
    let read = packed(layout(0), plain(1, 100, 100));
    assert_eq!(read, (vec![], vec![samples(Code::STSC, 0)]));
}

#[test]
fn packed_sound_has_no_presentation_shifts() {
    let shifted = |shift| {
        let ctts = table(Code::CTTS, &[[1600, shift]]);
        let trak = Trak::sound(sound(code("sowt"), 2, 16, ""));
        let tables = bytes![plain(4, 1600, 1600), ctts];
        let events = Read::all(&single(&trak.with_tables(tables)));
        let packets: Vec<_> = events.samples()[0].packets().collect();
        assert_eq!(packets.len(), 2);
        (packets[1].pts, events.fault_kinds())
    };
    assert_eq!(shifted(0), (Some(1024), vec![]));
    let bad = ErrorKind::BadValue(Code::CTTS);
    assert_eq!(shifted(9), (None, vec![bad]));
}

/// `QuickTime` gives sound a size of 1 whatever it is. The entry says what it is, or the codec does.
#[test]
fn sound_whose_size_is_given_as_1() {
    let first = |entry: Bytes| {
        let (rows, faults) = packed(entry, plain(1, 100, 100));
        (rows.first().map(|row| row.3 / row.1), faults)
    };
    for (codec, bits, frame) in [
        ("raw ", 8, 2),
        ("twos", 16, 4),
        ("ulaw", 16, 2),
        ("alaw", 16, 2),
        ("in24", 16, 6),
        ("in32", 16, 8),
        ("fl32", 16, 8),
        ("fl64", 16, 16),
        ("lpcm", 24, 6),
    ] {
        let oldest = sound(code(codec), 2, bits, "");
        assert_eq!(first(oldest), (Some(frame), vec![]), "{codec}");
        // The next layout has fields for it, which may be left at 0.
        let unset = longer_sound(code(codec), 1, [2, bits], 0, [0; 16]);
        assert_eq!(first(unset), (Some(frame), vec![]), "{codec}");
    }
    // Nothing says how large a packet of these is.
    let unknown = (None, vec![samples(Code::STSD, 0)]);
    assert_eq!(first(sound(code("ima4"), 2, 16, "")), unknown);
    let unset = longer_sound(code("QDM2"), 1, [2, 16], 0, [0; 16]);
    assert_eq!(first(unset), unknown);
    assert_eq!(first(sound(code("NONE"), 2, 0, "")), unknown);
}

/// The entry may also say how large a packet is, which has to be possible for the codec.
#[test]
fn sound_whose_entry_gives_the_size() {
    let entry = |codec, version, rest: Bytes| longer_sound(code(codec), version, [2, 16], 0, rest);
    let unknown = (vec![], vec![samples(Code::STSD, 0)]);
    let packets = |samples, bytes| words(&[samples, bytes / 2, bytes, 2]);
    let whole = (vec![(0, 100, 0, 400)], vec![]);
    let read = packed(entry("twos", 1, packets(1, 4)), plain(1, 100, 100));
    assert_eq!(read, whole);
    let read = packed(entry("twos", 1, packets(1, 2)), plain(1, 100, 100));
    assert_eq!(read, unknown);
    // Sound that comes in larger packets stays in them.
    let read = packed(entry("ulaw", 1, packets(160, 320)), plain(1, 320, 320));
    let two = vec![(0, 160, 0, 320), (160, 160, 320, 320)];
    assert_eq!(read, (two, vec![]));

    // The last layout: 24 bits in 32, or packed, or less than they need.
    let latest = |bytes| {
        let rate = 48_000f64.to_bits().to_be_bytes();
        let rest = words(&[2, 0x7F00_0000, 24, 0x14, bytes, 1]);
        entry("lpcm", 2, bytes![words(&[72]), rate, rest])
    };
    for (stated, frame) in [(8, 8), (6, 6), (0, 6)] {
        let read = packed(latest(stated), plain(1, 100, 100));
        assert_eq!(read, (vec![(0, 100, 0, 100 * frame)], vec![]), "{stated}");
    }
    assert_eq!(packed(latest(4), plain(1, 100, 100)), unknown);
}
