//! Input made to break the reader.

use media_isobmff::{Code, ErrorKind, Event, Reader, Samples, Step};
use proptest::collection::vec;
use proptest::prelude::*;

use crate::build::*;
use crate::read::{Driver, Pick, Read};

fn kind(file: &[u8]) -> Option<ErrorKind> {
    Read::with(file, Driver::Mapped)
        .error
        .map(|error| error.kind)
}

/// A size is only a claim, so no memory is set aside for it.
#[test]
fn huge_sizes() {
    for code in [Code::FTYP, Code::MOOV, Code::MOOF] {
        let start = if code == Code::MOOF {
            file("")
        } else {
            Bytes::new()
        };
        let file = bytes![start, long(code, 1 << 40, "")];
        let read = Read::with(&file, Driver::Pipe(9));
        let kind = read.error.map(|error| error.kind);
        assert_eq!(kind, Some(ErrorKind::TooLarge(code)));
    }
}

/// Neither is a count, and packets are made as they are asked for.
#[test]
fn huge_counts() {
    let most = u32::MAX;
    let tables = bytes![
        table(Code::STTS, &[[most, 1]]),
        table(Code::STSC, &[[1, most, 1]]),
        alike(most, most),
        table(Code::STCO, &[[0]]),
    ];
    let events = Read::all(&single(&Trak::default().with_tables(tables)));
    // As many as end before the last byte there can be.
    let count = i64::MAX.cast_unsigned() / u64::from(most);
    let samples = events.samples()[0];
    assert_eq!(samples.sample_count(), count);
    assert_eq!(samples.packets().take(3).count(), 3);
    assert_eq!(samples.data_end(), Some(count * u64::from(most)));

    let run = traf(bytes![
        numbers(Code::TFHD, &[0x2_0000, 7]),
        numbers(Code::TRUN, &[1, most, 0]),
    ]);
    let events = Read::all(&fragmented(moof(run)));
    assert_eq!(events.samples()[0].sample_count(), most.into());
    let claimed = claimed::<2>(Code::STTS, most, &[]);
    let events = Read::all(&single(
        &Trak::default().with_tables(bytes![alike(1, 1), claimed]),
    ));
    assert_eq!(events.samples().len(), 0);
}

#[test]
fn too_many_tracks() {
    let list = |count| {
        let entries: Vec<_> = (1..=count)
            .map(|id| {
                Trak {
                    tkhd: Trak::tkhd(id),
                    ..Trak::default()
                }
                .bytes()
            })
            .collect();
        file(entries.concat())
    };
    assert_eq!(kind(&list(4096)), None);
    let read = Read::with(&list(4097), Driver::Mapped);
    let fault = read.error.map(|error| error.kind);
    assert_eq!(fault, Some(ErrorKind::TooManyTracks));
    // What came before it is still given.
    assert_eq!(read.events.movie().duration, Some(5000));
    assert_eq!(read.events.tracks().len(), 4096);
    // `mvhd` need not come first.
    let late = atom(
        Code::MOOV,
        bytes![Trak::default().bytes().repeat(4097), mvhd()],
    );
    assert_eq!(kind(&bytes![ftyp(), late]), Some(ErrorKind::TooManyTracks));
}

/// Each of these takes eight bytes of the file and many more once read.
#[test]
fn too_many_small_atoms() {
    let limit = 1 << 16;
    let empty = |count| atom(Code::FREE, "").repeat(count);
    let too_large = |code| Some(ErrorKind::TooLarge(code));
    assert_eq!(kind(&file(empty(limit - 1))), None);
    assert_eq!(kind(&file(empty(limit))), too_large(Code::MOOV));
    // The limit covers all of `moov`, wherever they are.
    let entry = picture(code("avc1"), empty(limit / 2));
    let trak = Trak {
        stsd: Trak::stsd(entry),
        ..Trak::default()
    };
    let spread = file(bytes![trak.bytes(), empty(limit / 2)]);
    assert_eq!(kind(&spread), too_large(Code::MOOV));
    let entries = Trak {
        stsd: Trak::stsd(empty(limit)),
        ..Trak::default()
    };
    assert_eq!(kind(&single(&entries)), too_large(Code::MOOV));
    let mvex = file(atom(Code::MVEX, empty(limit)));
    assert_eq!(kind(&mvex), too_large(Code::MOOV));

    let header = numbers(Code::TFHD, &[0x2_0000, 7]);
    for inside in [empty(limit), atom(Code::TRUN, "").repeat(limit)] {
        let fragment = moof(traf(bytes![header, inside]));
        assert_eq!(kind(&fragmented(fragment)), too_large(Code::MOOF));
    }
    // Even those that describe no samples.
    let fragment = moof(traf(header).repeat(limit));
    assert_eq!(kind(&fragmented(fragment)), too_large(Code::MOOF));
    assert_eq!(kind(&fragmented(moof(empty(limit)))), too_large(Code::MOOF));
}

/// Rows of a table can take several times as much memory as they do in the file.
#[test]
fn too_many_edits() {
    let edits = |count| {
        let list = table(Code::ELST, &vec![[1, 0, 0x1_0000]; count]);
        let trak = Trak {
            edts: atom(Code::EDTS, list),
            ..Trak::default()
        };
        let read = Read::with(&single(&trak), Driver::Mapped);
        assert_eq!(read.error, None);
        let edits = read.events.track().timing.edits.len();
        (edits, read.events.fault_kinds())
    };
    assert_eq!(edits(60_000), (60_000, vec![]));
    let too_large = ErrorKind::TooLarge(Code::ELST);
    assert_eq!(edits(1 << 16), (0, vec![too_large]));
}

/// Each run used to add up all those before it.
#[test]
fn many_runs_take_no_longer_each() {
    let header = numbers(Code::TFHD, &[0x2_0000, 7]);
    let count = 65_000;
    let runs = numbers(Code::TRUN, &[0, 1]).repeat(count);
    let read = Read::with(
        &fragmented(moof(traf(bytes![header, runs]))),
        Driver::Mapped,
    );
    assert_eq!(read.events.samples()[0].sample_count(), count as u64);
}

/// A pipe holds everything from `retain_from` on, so that has to move even if nothing is described.
#[test]
fn empty_fragments_do_not_pile_up() {
    let file = fragmented(moof("").repeat(100));
    let start = fragmented("").len();
    let mut reader = Reader::new();
    let mut have = 0..0;
    loop {
        match reader.read(have.start as u64, &file[have.clone()]) {
            Ok(Step::Need(range)) if range.end > file.len() as u64 => break,
            Ok(Step::Need(range)) => {
                let end = usize::try_from(range.end).unwrap();
                have = usize::try_from(reader.retain_from()).unwrap()..end;
                assert!(have.len() < start + 9, "still holding {have:?}");
                assert!(
                    end <= start + 8 || have.len() < 20,
                    "still holding {have:?}"
                );
            }
            Ok(Step::Event(_)) => {}
            other => panic!("{other:?}"),
        }
    }
}

/// Offsets stop at `u64::MAX`, so there must be an end to what is asked for.
#[test]
fn nothing_is_wanted_past_the_last_offset() {
    let file = file("");
    for short in 0..24u64 {
        let left = u64::MAX - file.len() as u64 - short;
        let mut reader = Reader::new();
        let skip = long(Code::FREE, left, "");
        let bytes = bytes![file, skip];
        let last = loop {
            match reader.read(0, &bytes) {
                Ok(Step::Event(_)) => {}
                last => break last,
            }
        };
        match last {
            Ok(Step::Need(range)) => assert!(range.start < range.end, "{range:?}"),
            other => {
                let kind = other.map_err(|error| error.kind);
                assert_eq!(kind, Err(ErrorKind::Truncated), "{short}");
            }
        }
    }
}

/// A sound file that has most kinds of atom in it, to damage.
fn varied() -> Bytes {
    let edits = table(Code::ELST, &[[500, u32::MAX, 0x1_0000], [0, 5, 0x1_0000]]);
    let setup = bytes![
        atom(Code::AVCC, [1; 5]),
        atom(Code::SINF, atom(Code::FRMA, "avc1"))
    ];
    let tables = bytes![
        four(),
        table(Code::STSS, &[[1], [3]]),
        table(Code::CTTS, &[[1, 20], [3, 10]]),
    ];
    let video = Trak {
        edts: atom(Code::EDTS, edits),
        stsd: Trak::stsd(picture(Code::ENCV, setup)),
        ..Trak::default()
    };
    let wave = atom(Code::WAVE, atom(Code::ESDS, [2; 3]));
    let layout = bytes![words(&[8, 2, 4, 2]), wave];
    let audio = Trak {
        tkhd: Trak::tkhd(8),
        ..Trak::sound(longer_sound(code("ima4"), 1, [2, 16], 0, layout))
    };
    let audio = audio.with_tables(bytes![
        table(Code::STTS, &[[32, 1]]),
        table(Code::STSC, &[[1, 16, 1]]),
        alike(1, 32),
        atom(Code::CO64, words(&[0, 2, 0, 50, 0, 90])),
    ]);
    let mvex = bytes![trex(), numbers(Code::TREX, &[0, 8, 1, 1, 1, 0])];
    let head = file(bytes![
        video.with_tables(tables).bytes(),
        audio.bytes(),
        atom(Code::MVEX, mvex)
    ]);
    let first = traf(bytes![
        numbers(Code::TFHD, &[0x2_0000, 7]),
        numbers(Code::TFDT, &[0, 90]),
        numbers(Code::TRUN, &[0xF05, 2, 9, 0, 1, 2, 3, 4, 5, 6, 7, 8]),
    ]);
    let second = traf(bytes![
        numbers(Code::TFHD, &[0x18, 8, 1, 1]),
        numbers(Code::TRUN, &[0, 24]),
    ]);
    let fragment = moof(bytes![first, second]);
    bytes![head, fragment, atom(Code::MDAT, [0; 9]), fragment]
}

/// So that damaging it starts from something that works.
#[test]
fn the_varied_file_is_sound() {
    let events = Read::all(&varied());
    assert_eq!(events.fault_kinds(), []);
    assert_eq!((events.tracks().len(), events.samples().len()), (2, 6));
    assert!(events.rows().len() > 12);
    check_stretches(&events, &varied());
}

/// Reads the packets, up to a point, since a few bytes can describe billions.
fn read_some(events: &Vec<Event>) {
    for samples in events.samples() {
        for packet in samples.packets().take(1000) {
            assert_eq!(packet.payload.ranges().count(), 1);
        }
    }
}

/// The last byte is that of some packet, and none is after it.
fn check_end(samples: &Samples) {
    let ends = samples
        .packets()
        .take(1000)
        .filter_map(|packet| packet.payload.ranges().last());
    let last = ends.map(|range| range.end).max();
    if samples.sample_count() <= 1000 {
        assert_eq!(samples.data_end(), last);
    } else {
        assert!(samples.data_end() >= last);
    }
}

/// Stretches say of the first samples what their packets do, and don't take longer than the file has rows.
fn check_stretches(events: &Vec<Event>, file: &[u8]) {
    for samples in events.samples() {
        let stretches: Vec<_> = samples.stretches().collect();
        assert!(stretches.len() <= file.len());
        assert!(stretches.iter().all(|stretch| stretch.samples > 0));
        let total: u64 = stretches.iter().map(|stretch| stretch.samples).sum();
        assert_eq!(total, samples.sample_count());
        check_end(samples);
        // A packet of sound can hold many samples.
        let entries = &events.tracks()[samples.track as usize].entries;
        if entries.iter().any(|entry| entry.audio.is_some()) {
            continue;
        }
        let each = stretches.iter().flat_map(|stretch| {
            (0..stretch.samples.min(1000)).map(|nth| {
                let dts = stretch.dts + (nth * u64::from(stretch.duration)).cast_signed();
                let pts = stretch.shift.map(|shift| dts + i64::from(shift));
                (Some(dts), pts, Some(stretch.duration.into()))
            })
        });
        let packets = samples.packets().take(1000);
        let packets = packets.map(|packet| (packet.dts, packet.pts, packet.duration));
        assert!(packets.eq(each.take(1000)));
    }
}

proptest! {
    /// The driver checks that requests are bounded, new and inside the file, and that it ends.
    #[test]
    fn damaged_files_end_the_same_however_they_arrive(
        changes in vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
    ) {
        let mut file = varied();
        for (at, byte) in changes {
            let at = at.index(file.len());
            file[at] = byte;
        }
        let mapped = Read::with(&file, Driver::Mapped);
        read_some(&mapped.events);
        check_stretches(&mapped.events, &file);
        prop_assert_eq!(&Read::with(&file, Driver::Exact), &mapped);
        prop_assert_eq!(&Read::with(&file, Driver::Roomy), &mapped);
        // A pipe can't tell where an atom of open size ends, or that the input is too short for
        // one, and may get further.
        let piped = Read::with(&file, Driver::Pipe(5));
        let told = |read: &Read| {
            let kind = read.error.as_ref().map(|error| &error.kind);
            let open = read.events.iter().any(|event| {
                matches!(event, Event::Atom(atom) if atom.body.end == u64::MAX)
            });
            !open && !matches!(kind, Some(ErrorKind::Truncated | ErrorKind::OpenSize(_)))
        };
        if told(&mapped) && told(&piped) {
            prop_assert_eq!(&piped, &mapped);
        }
    }

    /// Damage to one table's numbers, which changes nothing about where atoms are.
    #[test]
    fn any_numbers_in_tables(
        rows in vec(any::<[u32; 3]>(), 0..4),
        small in vec([0..5u32, 0..5, 0..3], 0..4),
        which in 0..7usize,
        odd in any::<bool>(),
    ) {
        let rows = if odd { rows } else { small };
        let code = [
            Code::STTS, Code::CTTS, Code::STSC, Code::STSZ, Code::STCO, Code::CO64, Code::STSS,
        ][which];
        let own = [Code::STTS, Code::STSC, Code::STSZ, Code::STCO];
        let mut tables = bytes![table(code, &rows)];
        let mut rest = &four()[..];
        while !rest.is_empty() {
            let size = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            if !own.contains(&code) || rest[4..8] != code.0 {
                tables.extend_from_slice(&rest[..size]);
            }
            rest = &rest[size..];
        }
        let events = Read::all(&single(&Trak::default().with_tables(tables)));
        prop_assert!(events.samples().iter().all(|samples| samples.sample_count() > 0));
        read_some(&events);
    }

    #[test]
    fn any_numbers_in_a_fragment(
        header in vec(any::<u32>(), 0..8),
        run in vec(any::<u32>(), 0..16),
        flags in any::<[u16; 2]>(),
        count in 0..4u32,
    ) {
        let header = [&[flags[0].into(), 7][..], &header].concat();
        let run = [&[flags[1].into(), count][..], &run].concat();
        let part = traf(bytes![numbers(Code::TFHD, &header), numbers(Code::TRUN, &run)]);
        let events = Read::all(&fragmented(bytes![moof(bytes![part, part]), moof(&part)]));
        read_some(&events);
    }

    #[test]
    fn noise_after_a_sound_start(noise in vec(any::<u8>(), 0..200)) {
        let file = fragmented(noise);
        prop_assert_eq!(Read::with(&file, Driver::Exact), Read::with(&file, Driver::Mapped));
    }
}
