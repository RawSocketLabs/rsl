//! New files with fragments.

use media_isobmff::{
    Code, Event, Gap, Index, NewEntry, NewTrack, Plan, Preface, TrackPreface, WriteError,
};
use media_types::{Clock, Edit, Packet, Span};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;

use crate::build::*;
use crate::made::{assembled, contents, id, packet, read};
use crate::read::Pick;

const HZ: u32 = 48_000;

fn picture(track: u32, clock: u32) -> NewTrack {
    let entry = NewEntry::picture(code("avc1"), 640, 360);
    NewTrack::new(id(track), Clock::per_second(clock), entry)
}

fn sound(track: u32) -> NewTrack {
    let entry = NewEntry::sound(code("mp4a"), 2, HZ);
    NewTrack::new(id(track), Clock::per_second(HZ), entry)
}

/// Four bytes for each tick.
fn uncompressed(track: u32) -> NewTrack {
    let entry = NewEntry::sound(code("sowt"), 2, HZ);
    NewTrack::new(id(track), Clock::per_second(HZ), entry)
}

fn index(tracks: &[NewTrack]) -> Result<Index, WriteError> {
    let tracks = tracks.iter().map(TrackPreface::new);
    let preface = Preface::new(Code::ISOM, &[Code::ISOM]);
    Index::fragmented(preface, tracks.collect::<Result<_, _>>()?)
}

/// A file in which a fragment starts before each of the packets that `breaks` counts, from 0 on.
fn plan(tracks: &[NewTrack], packets: &[Packet], breaks: &[usize]) -> Result<Plan, WriteError> {
    let mut index = index(tracks)?;
    for (nth, packet) in packets.iter().enumerate() {
        if breaks.contains(&nth) {
            index.start_fragment();
        }
        index.add(packet.track, packet)?;
    }
    index.finish()
}

fn play(start: i64, length: Option<Span>) -> Edit {
    Edit::Play { start, length }
}

fn milliseconds(ticks: u64) -> Span {
    Span::new(ticks, Clock::per_second(1000))
}

/// The numbers that an atom's contents are, from what [`contents`] gives.
fn numbers_in(digits: &str) -> Vec<u32> {
    let starts = (0..digits.len()).step_by(8);
    let words = starts.map(|at| u32::from_str_radix(&digits[at..at + 8], 16));
    words.collect::<Result<_, _>>().expect("hexadecimal")
}

/// A reader of our own would not notice if we misread the format the same way both times.
///
/// Those expected are from a file that ffmpeg 9.0.3 made on 2026-12-28 of its `testsrc` and `sine`, in
/// MPEG-4 and AAC, with `-g 3 -bf 1 -movflags +frag_keyframe+empty_moov+default_base_moof`. Only these
/// differ: `tfhd` names the entry, and says less of samples that are no key frames. That takes four bytes less
/// in one place, by which the data comes earlier. There is one `sidx`, which starts with what is shown
/// first. And there is `mehd`.
#[test]
fn every_byte_is_as_ffmpeg_writes_it() {
    let mut packets = [
        packet(0, [256, 0, 256], 0, 1513),
        packet(0, [768, 256, 256], 1513, 243),
        packet(0, [512, 512, 256], 1756, 43),
        packet(1, [0, 0, 1024], 1799, 130),
        packet(1, [1024, 1024, 1024], 1929, 224),
        packet(1, [2048, 2048, 1024], 2153, 118),
        packet(0, [1280, 768, 256], 2271, 1827),
        packet(0, [1024, 1024, 256], 4098, 18),
        packet(0, [1536, 1280, 256], 4116, 57),
        packet(1, [3072, 3072, 1024], 4173, 121),
        packet(1, [4096, 4096, 1024], 4294, 144),
        packet(1, [5120, 5120, 704], 4438, 159),
    ];
    for other in [1, 2, 7, 8] {
        packets[other].key = false;
    }
    let tracks = [picture(1, 12_800), sound(2)];
    let file = assembled(&plan(&tracks, &packets, &[0, 6]).unwrap());
    let expected: [(&str, &[&str]); 7] = [
        ("mehd", &["000000000000008c"]),
        (
            "trex",
            &[
                "000000000000000100000001000000000000000000000000",
                "000000000000000200000001000000000000000000000000",
            ],
        ),
        ("mfhd", &["0000000000000001", "0000000000000002"]),
        (
            "tfhd",
            &[
                "0002002a00000001000000010000010000010000",
                "0002002a00000002000000010000040002000000",
                "0002002a00000001000000010000010000010000",
                "00020022000000020000000102000000",
            ],
        ),
        (
            "tfdt",
            &[
                "010000000000000000000000",
                "010000000000000000000000",
                "010000000000000000000300",
                "010000000000000000000c00",
            ],
        ),
        (
            "trun",
            &[
                "00000a0500000003000000e002000000000005e900000100000000f3000002000000002b00000000",
                "0000020100000003000007e700000082000000e000000076",
                "00000a0500000003000000e802000000000007230000020000000012000000000000003900000100",
                "00000301000000030000085600000400000000790000040000000090000002c00000009f",
            ],
        ),
        (
            "sidx",
            &[
                "010000000000000100003200000000000000010000000000000000000000000200\
               0009bf0000030090000000000009fe0000030080000000",
            ],
        ),
    ];
    for (code, expected) in expected {
        assert_eq!(contents(&file, code), expected, "{code}");
    }
    let brands = [Code::ISOM, code("iso5"), code("iso6")].map(|brand| brand.0);
    assert_eq!(file[8..12], brands[0]);
    assert_eq!(file[16..28], *brands.as_flattened());
}

/// A packet to be, by how it follows the one before it.
#[derive(Clone, Copy, Debug)]
struct Next {
    /// Chooses the track.
    track: u32,

    duration: u32,

    /// How long after decoding it is shown.
    shift: i32,

    /// How long after the packet before it ends it is decoded.
    gap: i32,

    key: bool,

    /// Whether a fragment starts here.
    breaks: bool,
}

fn next() -> impl Strategy<Value = Next> {
    let gap = prop_oneof![8 => Just(0), 1 => 1..500, 1 => -500..0];
    let shift = prop_oneof![2 => Just(0), 3 => 0..4000, 1 => -300..0];
    let flags = (any::<bool>(), prop::bool::weighted(0.2));
    let whole = (0..3u32, 1..1500u32, shift, gap, flags);
    whole.prop_map(|(track, duration, shift, gap, (key, breaks))| Next {
        track,
        duration,
        shift,
        gap,
        key,
        breaks,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Picture,

    /// With a packet for each sample.
    Sound,

    Uncompressed,
}

/// A track to be made.
#[derive(Clone, Debug)]
struct Old {
    track: NewTrack,

    kind: Kind,

    /// When its first packet decodes.
    first: i64,
}

fn track() -> impl Strategy<Value = Old> {
    let clock = select(vec![600, 1000, HZ, 90_000]);
    let start = prop_oneof![3 => Just(0), 1 => -3000..6000i64];
    let length =
        prop_oneof![6 => Just(None), 2 => (0..40_000u64).prop_map(Some), 1 => Just(Some(0))];
    let edits = (0..3, start, length, 1..3000u64);
    let edits = edits.prop_map(|(kind, start, length, wait)| {
        let play = play(start, length.map(milliseconds));
        match kind {
            0 => Vec::new(),
            1 => vec![play],
            _ => vec![Edit::Empty(milliseconds(wait)), play],
        }
    });
    let first = prop_oneof![2 => Just(0), 1 => -6000..6000i64];
    (
        select(vec![Kind::Picture, Kind::Sound, Kind::Uncompressed]),
        clock,
        edits,
        first,
    )
        .prop_map(|(kind, clock, edits, first)| {
            let mut track = match kind {
                Kind::Picture => picture(1, clock),
                Kind::Sound => sound(1),
                Kind::Uncompressed => uncompressed(1),
            };
            track.edits = edits;
            Old { track, kind, first }
        })
}

/// The packets that `all` describes, and which of them start a fragment.
fn packets(tracks: &[Old], all: &[Next]) -> (Vec<Packet>, Vec<usize>) {
    let mut ends: Vec<_> = tracks.iter().map(|track| track.first).collect();
    let mut at = 0;
    let count = u32::try_from(tracks.len()).expect("few");
    let packets = all.iter().map(|next| {
        let track = next.track % count;
        let nth = track as usize;
        let kind = tracks[nth].kind;
        let (mut shift, mut gap, mut size) = (next.shift, next.gap, 1 + next.duration / 9);
        if kind != Kind::Picture {
            shift = 0;
        }
        if kind == Kind::Uncompressed {
            (gap, size) = (gap.max(0), next.duration * 4);
        }
        let mut packet = packet(track, [0, 0, next.duration], at, size.into());
        at += u64::from(size);
        let dts = ends[nth] + i64::from(gap);
        ends[nth] = dts + i64::from(next.duration);
        (packet.dts, packet.pts) = (Some(dts), Some(dts + i64::from(shift)));
        packet.key = next.key || kind != Kind::Picture;
        packet
    });
    let breaks = all.iter().enumerate().filter(|(_, next)| next.breaks);
    (packets.collect(), breaks.map(|(nth, _)| nth).collect())
}

/// A sample: when it decodes, when it is shown, how long, its size, and whether decoding can start there.
type Sample = (i64, i64, i64, u64, bool);

/// The samples of a track's packets. In uncompressed sound there is one for each tick.
fn samples<'a>(packets: impl Iterator<Item = &'a Packet>, is_plain: bool) -> Vec<Sample> {
    let mut all = Vec::new();
    for packet in packets {
        let (dts, pts) = (packet.dts.unwrap(), packet.pts.unwrap());
        let duration = packet.duration.unwrap().cast_signed();
        let size = packet.payload.stored_len();
        let count = if is_plain { size.cast_signed() / 4 } else { 1 };
        for nth in 0..count {
            // The last one may last longer.
            let each = if nth < count - 1 { 1 } else { duration - nth };
            all.push((
                dts + nth,
                pts + nth,
                each,
                size / count.unsigned_abs(),
                packet.key,
            ));
        }
    }
    all
}

/// Ticks of a clock that all others here divide.
const FINEST: u32 = 720_000;

/// The edits of a track and its clock, to work out when something is shown.
struct Shown<'a>(&'a [Edit], Clock);

impl Shown<'_> {
    /// So many ticks of `clock` in those of [`FINEST`].
    fn fine(ticks: i64, clock: Clock) -> i64 {
        let rate = clock.ticks_per_second();
        assert_eq!(FINEST % rate, 0);
        ticks * i64::from(FINEST / rate)
    }

    fn length(span: Span) -> i64 {
        Self::fine(span.ticks.cast_signed(), span.clock)
    }

    /// From when until when a sample is shown, or `None` if it is hidden.
    fn of(&self, (_, pts, duration, ..): Sample) -> Option<(i64, i64)> {
        let (wait, start, length) = match *self.0 {
            [] => (0, 0, None),
            [Edit::Play { start, length }] => (0, start, length),
            [Edit::Empty(wait), Edit::Play { start, length }] => {
                (Self::length(wait), start, length)
            }
            _ => panic!("{:?}", self.0),
        };
        let length = length.map_or(i64::MAX, Self::length);
        let place = |time: i64| Self::fine(time - start, self.1).clamp(0, length);
        let (from, until) = (place(pts), place(pts + duration));
        (from < until).then_some((wait + from, wait + until))
    }
}

/// Checks that `sidx` names fragments one after another up to the end of the file, and says when each starts to
/// show its track, whose samples in every `traf` these are. The last thing is shown until `end`, even if an edit
/// says to stop before.
fn check_index(file: &[u8], samples: &[(u64, Vec<Sample>)], shown: &Shown, end: Option<i64>) {
    let index = contents(file, "sidx");
    let [index] = &index[..] else {
        panic!("{} of them", index.len());
    };
    let index = numbers_in(index);
    let [_, _, rate, 0, start, 0, 0, count, rows @ ..] = &index[..] else {
        panic!("{index:?}")
    };
    let clock = Clock::per_second(*rate);
    // It counts in whole ticks, which a wait need not be.
    let tick = Shown::fine(1, clock);
    let mut time = Shown::fine((*start).into(), clock);
    let place = file.windows(4).position(|four| four == b"sidx");
    let size = 8 + 4 * index.len();
    let mut at = (place.expect("it is there") - 4 + size) as u64;
    assert_eq!(rows.len(), 3 * *count as usize);
    for &[size, length, access] in rows.as_chunks::<3>().0 {
        let end = at + u64::from(size);
        let own = samples.iter().filter(|(traf, _)| (at..end).contains(traf));
        let own: Vec<_> = own.flat_map(|(_, samples)| samples).collect();
        let first = own.iter().filter_map(|&&sample| shown.of(sample));
        if let Some(first) = first.map(|(from, _)| from).min() {
            // What is hidden counts as shown at the start, where the rest may be too.
            let is_hidden = own.iter().any(|&&sample| shown.of(sample).is_none());
            let late = first - time;
            assert!(late >= 0 && (late < tick || is_hidden), "{first} {time}");
        }
        assert_eq!(access >> 31 == 1, own[0].4);
        time += Shown::fine(length.into(), clock);
        at = end;
    }
    assert_eq!(at, file.len() as u64);
    if let Some(end) = end {
        assert!((0..tick).contains(&(end - time)), "{end} {time}");
    }
}

proptest! {
    /// Samples go in with their times, and come out shown at the same ones.
    #[test]
    fn times_are_kept(
        mut tracks in vec(track(), 1..4),
        all in vec(next(), 1..40),
    ) {
        for (number, old) in (1..).zip(&mut tracks) {
            old.track.id = id(number);
        }
        let (packets, breaks) = packets(&tracks, &all);
        let new: Vec<_> = tracks.iter().map(|old| old.track.clone()).collect();
        let made = plan(&new, &packets, &breaks);
        let plain = crate::made::plan_or_error(&new, &packets);

        // What has to come out, from what the fragments are.
        let mut expected = vec![Vec::<Packet>::new(); tracks.len()];
        let mut opened = vec![0; tracks.len()];
        let mut firsts = vec![None; tracks.len()];
        let mut gaps = Vec::new();
        let mut is_backwards = false;
        // Whether something is hidden before the start, but only found out about once a fragment has ended.
        let mut is_early = false;
        // Whether a track is to show nothing, and has no wait in its samples' times that would say it.
        let mut is_unsaid = false;
        let mut fragment = 0;
        for (nth, packet) in packets.iter().enumerate() {
            fragment += usize::from(breaks.contains(&nth));
            let track = packet.track as usize;
            if let [Edit::Empty(_), Edit::Play { start, .. }] = tracks[track].track.edits[..] {
                let first = *firsts[track].get_or_insert(fragment);
                is_early |= packet.pts.unwrap() < start && first < fragment;
            }
            let mut packet = packet.clone();
            if let Some(last) = expected[track].last_mut() {
                let lasting = last.duration.unwrap().cast_signed();
                let end = last.dts.unwrap() + lasting;
                let ticks = packet.dts.unwrap() - end;
                if ticks != 0 {
                    gaps.push(Gap { track: packet.track, at: end, ticks });
                }
                let changed = if opened[track] == fragment {
                    last
                } else if ticks < 0 {
                    packet.dts = Some(end);
                    &mut packet
                } else {
                    // The later start says it.
                    opened[track] = fragment;
                    expected[track].push(packet);
                    continue;
                };
                let lasting = changed.duration.unwrap().cast_signed() + ticks;
                is_backwards |= lasting < 0;
                changed.duration = Some(lasting.max(0).cast_unsigned());
            }
            opened[track] = fragment;
            expected[track].push(packet);
        }
        for (nth, old) in tracks.iter().enumerate() {
            let (wait, start) = match old.track.edits[..] {
                [Edit::Play { start, length: Some(Span { ticks: 0, .. }) }] => (0, start),
                [Edit::Empty(wait), Edit::Play { start, length: Some(Span { ticks: 0, .. }) }] => {
                    (wait.ticks, start)
                }
                _ => continue,
            };
            let is_a_tick = wait * u64::from(old.track.clock.ticks_per_second()) >= 1000;
            let own = &expected[nth];
            let is_hidden = own.iter().any(|packet| packet.pts.unwrap() < start);
            is_unsaid |= !is_a_tick || is_hidden || own.is_empty();
        }

        let made = match made {
            Err(WriteError::Backwards) if is_backwards => return Ok(()),
            Err(WriteError::Edit) if is_early || is_unsaid => return Ok(()),
            made => made.unwrap(),
        };
        prop_assert!(!is_backwards && !is_unsaid);
        prop_assert_eq!(&made.gaps, &gaps);
        if let Ok(plain) = plain {
            prop_assert_eq!(plain.gaps, gaps);
        }

        let file = assembled(&made);
        let events = read(&made);
        let read = events.tracks();
        for (nth, (old, expected)) in tracks.iter().zip(&expected).enumerate() {
            let is_plain = old.kind == Kind::Uncompressed;
            let fragments = events.samples();
            let fragments = fragments.iter().filter(|samples| samples.track as usize == nth);
            let fragments = fragments.map(|own| {
                let packets: Vec<_> = own.packets().collect();
                (own.atom.at, samples(packets.iter(), is_plain))
            });
            let fragments: Vec<_> = fragments.collect();
            let new: Vec<_> = fragments.iter().flat_map(|(_, samples)| samples).collect();
            let expected = samples(expected.iter(), is_plain);
            prop_assert_eq!(new.len(), expected.len());
            let clock = old.track.clock;
            let before = Shown(&old.track.edits, clock);
            let after = Shown(&read[nth].timing.edits, clock);
            let moved = new.first().map_or(0, |new| new.0 - expected[0].0);
            for (&&new, &expected) in new.iter().zip(&expected) {
                let (dts, pts, duration, size, key) = expected;
                prop_assert_eq!(new, (dts + moved, pts + moved, duration, size, key));
                prop_assert_eq!(before.of(expected), after.of(new));
            }
            let main = new_main(&tracks);
            if nth == main && !new.is_empty() {
                let mut edits = old.track.edits.clone();
                if let Some(Edit::Play { length, .. }) = edits.last_mut() {
                    *length = None;
                }
                let open = Shown(&edits, clock);
                let own = packets.iter().filter(|packet| packet.track as usize == nth);
                let ends = samples(own, false).into_iter();
                let ends = ends.filter_map(|sample| Some(open.of(sample)?.1));
                check_index(&file, &fragments, &after, ends.max());
            }
        }
    }
}

/// The track that `sidx` has to be about: the first with pictures, or else the first.
fn new_main(tracks: &[Old]) -> usize {
    let mut tracks = tracks.iter();
    let picture = tracks.position(|old| old.kind == Kind::Picture);
    picture.unwrap_or(0)
}

fn starts(events: &Vec<Event>) -> Vec<Option<i64>> {
    let samples = events.samples();
    let first = samples.iter().map(|samples| samples.packets().next());
    first.map(|packet| packet?.dts).collect()
}

/// Browsers go by the times in fragments and don't look at an empty edit, so a wait is in those times. But what
/// is hidden can't be put there: it would be shown.
#[test]
fn a_track_that_starts_later() {
    let wait = |ticks| Edit::Empty(milliseconds(ticks));
    let edits = |edits: Vec<Edit>, first: [u32; 3], second: [u32; 3]| {
        let mut track = sound(1);
        track.edits = edits;
        let packets = [packet(0, first, 0, 5), packet(0, second, 5, 5)];
        let events = read(&plan(&[track], &packets, &[1]).unwrap());
        (events.track().timing.edits.clone(), starts(&events))
    };
    let sound = |first| [first, first + 1024].map(|at| [at, at, 1024]);
    let [first, second] = sound(0);
    // 500 ms are 24,000 ticks.
    let late = edits(vec![wait(500), play(0, None)], first, second);
    assert_eq!(late, (vec![], vec![Some(24_000), Some(25_024)]));
    // An edit that ends says when, and no more than one is needed for that.
    let short = Span::new(1500, Clock::per_second(HZ));
    let until = Span::new(25_500, Clock::per_second(HZ));
    let late = edits(vec![wait(500), play(0, Some(short))], first, second);
    let (new, times) = late;
    assert_eq!(times, [Some(24_000), Some(25_024)]);
    let [
        Edit::Play {
            start: 0,
            length: Some(length),
        },
    ] = new[..]
    else {
        panic!("{new:?}")
    };
    assert_eq!(
        length.ticks * u64::from(HZ),
        until.ticks * u64::from(length.clock.ticks_per_second())
    );
    // What is left of a wait that is no whole number of ticks.
    let third = Edit::Empty(Span::new(1, Clock::per_second(HZ * 3)));
    let late = edits(vec![third, play(0, None)], first, second);
    assert_eq!(
        late,
        (vec![third, play(0, None)], vec![Some(0), Some(1024)])
    );
    // The first packet only fills the decoder.
    let hidden = vec![wait(500), play(1024, None)];
    let late = edits(hidden.clone(), first, second);
    assert_eq!(late, (hidden, vec![Some(0), Some(1024)]));
}

/// Where a wait goes is only decided once a fragment ends. If pictures from before the start come after that, it is
/// too late.
#[test]
fn hidden_pictures_that_come_later() {
    let mut track = picture(1, 1000);
    track.edits = vec![Edit::Empty(milliseconds(500)), play(200, None)];
    let packets = [
        packet(0, [200, 0, 100], 0, 5),
        packet(0, [100, 100, 100], 5, 5),
    ];
    let events = read(&plan(&[track.clone()], &packets, &[]).unwrap());
    assert_eq!(events.track().timing.edits, track.edits);
    assert_eq!(starts(&events), [Some(0)]);
    assert_eq!(plan(&[track], &packets, &[1]), Err(WriteError::Edit));
}

/// The sample before a gap lasts longer, or if it is in another fragment, the next one says that it is later. If they
/// overlap, one of the two gets shorter.
#[test]
fn gaps_between_fragments() {
    let gapped = |second: u32, breaks: &[usize]| {
        let packets = [
            packet(0, [0, 0, 100], 0, 5),
            packet(0, [second, second, 100], 5, 5),
        ];
        let plan = plan(&[picture(1, 1000)], &packets, breaks)?;
        let events = read(&plan);
        let samples = events.samples().into_iter().flat_map(|samples| {
            let rows = samples.packets().map(|packet| {
                [
                    packet.dts,
                    packet.pts,
                    packet.duration.map(u64::cast_signed),
                ]
                .map(Option::unwrap)
            });
            rows.collect::<Vec<_>>()
        });
        let samples = samples.collect::<Vec<_>>();
        let [gap] = plan.gaps[..] else {
            panic!("{:?}", plan.gaps)
        };
        assert_eq!((gap.track, gap.at), (0, 100));
        Ok::<_, WriteError>((samples, gap.ticks))
    };
    assert_eq!(
        gapped(130, &[]),
        Ok((vec![[0, 0, 130], [130, 130, 100]], 30))
    );
    assert_eq!(
        gapped(130, &[1]),
        Ok((vec![[0, 0, 100], [130, 130, 100]], 30))
    );
    assert_eq!(gapped(70, &[]), Ok((vec![[0, 0, 70], [70, 70, 100]], -30)));
    assert_eq!(
        gapped(70, &[1]),
        Ok((vec![[0, 0, 100], [100, 70, 70]], -30))
    );

    // The third starts before the second one ends, by more than what is left of that.
    let thrice = [100, 102, 107].map(|at| packet(0, [at, at, 10], 0, 5));
    let made = |breaks| plan(&[picture(1, 1000)], &thrice, breaks).map(|plan| plan.gaps.len());
    assert_eq!(made(&[]), Ok(2));
    assert_eq!(made(&[1]), Err(WriteError::Backwards));

    // There is no way to say it of uncompressed sound, whose samples have no time of their own.
    let sound = [
        packet(0, [0, 0, 100], 0, 400),
        packet(0, [70, 70, 100], 400, 400),
    ];
    assert_eq!(
        plan(&[uncompressed(1)], &sound, &[1]),
        Err(WriteError::Backwards)
    );
}

/// It makes no difference if one is asked for twice, or before there is anything.
#[test]
fn no_fragment_is_empty() {
    let packets = [packet(0, [0, 0, 10], 0, 5), packet(0, [10, 10, 10], 5, 5)];
    let mut index = index(&[picture(1, 1000)]).unwrap();
    for packet in &packets {
        index.start_fragment();
        index.start_fragment();
        index.add(0, packet).unwrap();
    }
    index.start_fragment();
    let made = index.finish().unwrap();
    assert_eq!(
        Ok(&made),
        plan(&[picture(1, 1000)], &packets, &[1]).as_ref()
    );
    assert_eq!(contents(&assembled(&made), "mfhd").len(), 2);

    // Without any packets it is still a file, and asking for a fragment does nothing in one that has none.
    let made = plan(&[picture(1, 1000)], &[], &[]).unwrap();
    assert_eq!(made.pieces, []);
    let events = read(&made);
    assert_eq!(events.movie().duration, Some(0));
    assert_eq!(contents(&made.bytes, "sidx"), [""; 0]);

    // The pictures are what `sidx` would be about.
    let only_sound = [packet(1, [0, 0, 1024], 0, 10)];
    let made = plan(&[picture(1, 1000), sound(2)], &only_sound, &[]).unwrap();
    assert_eq!(read(&made).samples().len(), 1);
    assert_eq!(contents(&made.bytes, "sidx"), [""; 0]);
    let track = TrackPreface::new(&picture(1, 1000)).unwrap();
    let mut index = Index::new(Preface::new(Code::ISOM, &[]), vec![track]).unwrap();
    for packet in &packets {
        index.add(0, packet).unwrap();
        index.start_fragment();
    }
    let events = read(&index.finish().unwrap());
    assert_eq!(events.rows().len(), 2);
}

/// Some edits are not for a track that comes piece by piece.
#[test]
fn edits_that_can_not_be_in_fragments() {
    let part = play(0, Some(milliseconds(10)));
    let wait = Edit::Empty(milliseconds(10));
    let hold = Edit::Hold {
        at: 0,
        length: milliseconds(10),
    };
    for edits in [
        vec![part, part],
        vec![hold],
        vec![wait],
        vec![part, wait],
        vec![wait, wait, part],
    ] {
        let mut track = picture(1, 1000);
        track.edits.clone_from(&edits);
        let error = index(&[track]).expect_err("there is no place for them");
        assert_eq!(error, WriteError::Edit, "{edits:?}");
    }

    // A length of 0 would stand for all that follows. With a wait before it there is another way to say it.
    let nothing = play(0, Some(milliseconds(0)));
    let one = [packet(0, [0, 0, 10], 0, 5)];
    let showing = |edits: Vec<Edit>| {
        let mut track = picture(1, 1000);
        track.edits = edits;
        plan(&[track], &one, &[])
    };
    assert_eq!(showing(vec![nothing]), Err(WriteError::Edit));
    let events = read(&showing(vec![wait, nothing]).unwrap());
    assert_eq!(events.track().timing.edits, [part]);
    assert_eq!(starts(&events), [Some(10)]);
}

/// Neither the start of an edit nor a packet's time can be so far off that the other can't be counted from it.
#[test]
fn times_that_are_too_far_apart() {
    let mut track = picture(1, 1000);
    track.edits = vec![play(i64::MAX, None)];
    let mut early = packet(0, [0, 0, 1], 0, 10);
    early.pts = Some(-5);
    let refused = Err(WriteError::TimeRange);
    assert_eq!(plan(&[track], &[early], &[]), refused);

    // Two frames of ten ticks each, said to last ten in all, up to the last tick there is.
    let entry = NewEntry::sound(code("sowt"), 2, HZ);
    let sound = NewTrack::new(id(1), Clock::per_second(10 * HZ), entry);
    let mut last = packet(0, [0, 0, 10], 0, 8);
    (last.dts, last.pts) = (Some(i64::MAX - 10), Some(i64::MAX - 10));
    let (track, last) = (&[sound], &[last]);
    assert_eq!(plan(track, last, &[]), refused);
    assert_eq!(crate::made::plan_or_error(track, last), refused);
}

/// How many have a place of 31 bits each, so data has to stay below that. And a [`Reader`](media_isobmff::Reader)
/// takes only so much for one fragment.
#[test]
fn a_fragment_is_no_larger_than_it_can_be() {
    let count = |plan: &Plan| contents(&plan.bytes, "mfhd").len();
    let mebibyte = 1 << 20;
    let tracks = [picture(1, 1000)];
    let video = |sizes: &[u64]| {
        let mut at = 0;
        let packets = (0..).zip(sizes).map(|(nth, &size)| {
            at += size;
            packet(0, [nth * 10, nth * 10, 10], at - size, size)
        });
        plan(&tracks, &packets.collect::<Vec<_>>(), &[])
    };
    let full = video(&[512 * mebibyte, 512 * mebibyte]).unwrap();
    assert_eq!(full.pieces.len(), 1);
    let more = video(&[512 * mebibyte, 512 * mebibyte, 1]).unwrap();
    let pieces = more.pieces.iter().map(|piece| piece.range.clone());
    let limit = 1024 * mebibyte;
    assert_eq!(pieces.collect::<Vec<_>>(), [0..limit, limit..limit + 1]);
    assert_eq!(video(&[limit + 1]), Err(WriteError::TooLarge(Code::MDAT)));

    let most = 3 << 17;
    let tracks = [uncompressed(1)];
    let sound = |lengths: &[u32]| {
        let mut at = 0;
        let packets = lengths.iter().map(|&length| {
            at += length;
            let start = at - length;
            packet(
                0,
                [start, start, length],
                u64::from(start) * 4,
                u64::from(length) * 4,
            )
        });
        plan(&tracks, &packets.collect::<Vec<_>>(), &[])
    };
    assert_eq!(count(&sound(&[most]).unwrap()), 1);
    assert_eq!(sound(&[most + 1]), Err(WriteError::TooLarge(Code::MOOF)));
}

#[test]
fn fragment_capacity_can_be_checked_before_committing_a_picture() {
    let track = picture(1, 1000);
    let mut movie = index(std::slice::from_ref(&track)).unwrap();
    let full = packet(0, [0, 0, 10], 0, 1 << 30);
    let next = packet(0, [10, 10, 10], 1 << 30, 1);
    assert_eq!(
        movie.needs_fragment(1, &full),
        Err(WriteError::UnknownTrack(1))
    );
    assert!(!movie.needs_fragment(0, &full).unwrap());
    movie.add(0, &full).unwrap();
    assert!(movie.needs_fragment(0, &next).unwrap());
    assert!(movie.needs_fragment(0, &next).unwrap());
    movie.start_fragment();
    assert!(!movie.needs_fragment(0, &next).unwrap());
    movie.add(0, &next).unwrap();
    let mut changed = next.clone();
    changed.setup = 1;
    assert!(movie.needs_fragment(0, &changed).unwrap());
    let huge = packet(0, [20, 20, 10], 0, (1 << 30) + 1);
    assert_eq!(
        movie.needs_fragment(0, &huge),
        Err(WriteError::TooLarge(Code::MDAT))
    );
    // The payload is not materialized. Each piece begins with its own moof.
    let made = movie.finish().unwrap();
    assert_eq!(made.pieces.len(), 2);
    assert!(made.pieces.iter().all(|piece| piece.new > 0));

    let header = Preface::new(Code::ISOM, &[Code::ISOM]);
    let plain = Index::new(header, vec![TrackPreface::new(&track).unwrap()]).unwrap();
    assert!(!plain.needs_fragment(0, &huge).unwrap());
}

/// The number of samples in one is limited too, so that even if each of them is described on its own, it can
/// be read.
#[test]
fn a_fragment_with_as_many_samples_as_it_takes() {
    let mut at = 0;
    let packets = (0..=3 << 17).map(|nth| {
        let duration = 1 + nth % 2;
        at += duration;
        let size = u64::from(1 + nth % 3);
        let mut packet = packet(
            0,
            [at + nth % 5, at - duration, duration],
            u64::from(nth) * 3,
            size,
        );
        packet.key = nth % 2 == 0;
        packet
    });
    let packets: Vec<_> = packets.collect();
    let mut movie = index(&[picture(1, 1000)]).unwrap();
    for (i, picture) in packets.iter().enumerate() {
        assert_eq!(movie.needs_fragment(0, picture), Ok(i == 3 << 17));
        movie.add(0, picture).unwrap();
    }
    let made = movie.finish().unwrap();
    let file = assembled(&made);
    assert_eq!(contents(&file, "mfhd").len(), 2);
    // Twelve bytes for each, and eight before the next one.
    let first = contents(&file, "trun").remove(0);
    assert!(first.len() / 2 > 12 * (3 << 17), "{}", first.len());
    let events = read(&made);
    let samples = events.samples();
    let read = samples.iter().flat_map(|samples| samples.packets());
    assert_eq!(read.count(), packets.len());
}

/// `sidx` has 16 bits for how many there are, so then several share a place.
#[test]
fn more_fragments_than_sidx_has_room_for() {
    let count = (1 << 16) + 1;
    let packets = (0..count).map(|nth| packet(0, [nth, nth, 1], u64::from(nth), 1));
    let mut index = index(&[picture(1, 1000)]).unwrap();
    for packet in packets {
        index.start_fragment();
        index.add(0, &packet).unwrap();
    }
    let file = assembled(&index.finish().unwrap());
    let index = contents(&file, "sidx").remove(0);
    let index = numbers_in(&index);
    let rows = index[8..].as_chunks::<3>().0;
    assert_eq!(index[7], (1 << 15) + 1);
    assert_eq!(rows.len(), 1 + (1 << 15));
    let [pairs @ .., last] = rows else {
        panic!("none")
    };
    // Two fragments of a tick and a byte each, but for the last one.
    let [size, ..] = *last;
    let start = 0x9000_0000;
    assert_eq!(*last, [size, 1, start]);
    assert!(pairs.iter().all(|row| *row == [2 * size, 2, start]));
    let place = file.windows(4).position(|four| four == b"sidx");
    let first = place.unwrap() + 4 + 4 * index.len();
    assert_eq!(first + (size * count) as usize, file.len());
}

/// How much has to be decoded first is said once for the track, and in each fragment that its samples need it.
#[test]
fn preroll() {
    let mut track = sound(1);
    track.preroll = 2;
    let packets = [
        packet(0, [0, 0, 1024], 0, 5),
        packet(0, [1024, 1024, 1024], 5, 5),
        packet(0, [2048, 2048, 1024], 10, 5),
    ];
    let file = assembled(&plan(&[track], &packets, &[2]).unwrap());
    assert_eq!(
        contents(&file, "sgpd"),
        ["01000000726f6c6c0000000200000001fffe"]
    );
    // `stbl` has no samples.
    let expected = [
        "00000000726f6c6c00000000",
        "00000000726f6c6c000000010000000200000001",
        "00000000726f6c6c000000010000000100000001",
    ];
    assert_eq!(contents(&file, "sbgp"), expected);
}

#[test]
fn streaming_ranges_cover_every_fragment_and_the_audio_tail() {
    let mut video = picture(1, 1000);
    video.edits = vec![Edit::Empty(milliseconds(250)), play(0, None)];
    let mut movie = index(&[video, sound(2)]).unwrap();
    for sample in [
        packet(1, [0, 0, HZ], 0, 4),
        packet(0, [0, 0, 1000], 4, 5),
        packet(0, [1000, 1000, 1000], 9, 6),
        packet(1, [HZ, HZ, 4 * HZ], 15, 7),
    ] {
        movie.start_fragment();
        movie.add(sample.track, &sample).unwrap();
    }
    let (plan, layout) = movie.finish_streaming().unwrap();
    let file = assembled(&plan);
    let range = |r: &std::ops::Range<u64>| {
        &file[usize::try_from(r.start).unwrap()..usize::try_from(r.end).unwrap()]
    };
    let init = range(&layout.initialization);
    assert_eq!(layout.initialization.start, 0);
    assert_eq!(&init[4..8], b"ftyp");
    assert!(contents(init, "ftyp")[0].contains("69736f36"));
    assert_eq!(&contents(init, "mvhd")[0][32..40], "00000000");
    assert_eq!(contents(init, "tkhd").len(), 2);
    assert!(
        contents(init, "tkhd")
            .iter()
            .all(|s| &s[40..48] == "00000000")
    );
    assert_eq!(contents(init, "stsz"), ["0".repeat(24), "0".repeat(24)]);
    assert_eq!(contents(init, "trex").len(), 2);
    assert_eq!(contents(&file, "sidx"), Vec::<String>::new());
    assert_eq!(contents(&file, "tfdt").len(), 4);
    assert!(
        contents(&file, "tfhd")
            .iter()
            .all(|s| s.starts_with("0002"))
    );
    let [first, last] = layout.media.as_slice() else {
        panic!()
    };
    let clock = read(&plan).movie().clock;
    assert_eq!(clock, Clock::per_second(HZ));
    assert_eq!(first.end, Span::new(60_000, clock));
    assert_eq!(last.end, Span::new(240_000, clock));
    assert_eq!(contents(init, "mehd"), ["000000000003a980"]);
    assert_eq!(first.bytes.start, layout.initialization.end);
    assert_eq!(last.bytes.start, first.bytes.end);
    assert_eq!(last.bytes.end, file.len() as u64);
    for segment in [first, last] {
        let bytes = range(&segment.bytes);
        assert_eq!(&bytes[4..8], b"moof");
        assert_eq!(contents(bytes, "mfhd").len(), 2);
        let alone = crate::read::Read::all(&bytes![init, bytes]);
        assert_eq!(alone.fault_kinds(), []);
        assert_eq!(alone.rows().len(), 2);
    }
}

#[test]
fn streaming_joins_dependent_fragments_and_keeps_an_exact_video_clock() {
    let mut movie = index(&[picture(1, 30_000)]).unwrap();
    for (i, pts) in [0, 2, 1, 3].into_iter().enumerate() {
        let dts = u32::try_from(i).unwrap();
        let mut sample = packet(0, [pts * 1001, dts * 1001, 1001], i as u64, 1);
        sample.key = i == 0 || i == 3;
        movie.start_fragment();
        movie.add(0, &sample).unwrap();
    }
    let (plan, layout) = movie.finish_streaming().unwrap();
    let clock = Clock::per_second(30_000);
    let [first, second] = layout.media.as_slice() else {
        panic!()
    };
    assert_eq!(first.end, Span::new(3003, clock));
    assert_eq!(second.end, Span::new(4004, clock));
    let file = assembled(&plan);
    let split = usize::try_from(second.bytes.start).unwrap();
    assert_eq!(contents(&file[..split], "mfhd").len(), 3);
    assert_eq!(contents(&file[split..], "mfhd").len(), 1);
}

#[test]
fn streaming_restores_a_wait_shorter_than_one_track_tick() {
    let mut video = picture(1, 25);
    video.edits = vec![Edit::Empty(milliseconds(41)), play(0, None)];
    let mut movie = index(&[video]).unwrap();
    for n in 0..2 {
        movie.start_fragment();
        movie
            .add(0, &packet(0, [n, n, 1], u64::from(n), 1))
            .unwrap();
    }
    let (_, layout) = movie.finish_streaming().unwrap();
    assert_eq!(layout.media[0].end, milliseconds(81));
    assert_eq!(layout.media[1].end, milliseconds(121));
}

#[test]
fn streaming_requires_a_first_sync_sample_and_a_shared_clock() {
    let track = picture(1, 1000);
    let plain = Index::new(
        Preface::new(Code::ISOM, &[Code::ISOM]),
        vec![TrackPreface::new(&track).unwrap()],
    )
    .unwrap();
    assert_eq!(
        plain.finish_streaming(),
        Err(WriteError::Missing(Code::MVEX))
    );
    let mut movie = index(&[track]).unwrap();
    let mut sample = packet(0, [0, 0, 40], 0, 1);
    sample.key = false;
    movie.add(0, &sample).unwrap();
    assert_eq!(movie.finish_streaming(), Err(WriteError::NonSync));

    let mut movie = index(&[picture(1, 90_001), sound(2)]).unwrap();
    movie.add(0, &packet(0, [0, 0, 1], 0, 1)).unwrap();
    movie.add(1, &packet(1, [0, 0, 1], 1, 1)).unwrap();
    assert_eq!(movie.finish_streaming(), Err(WriteError::Clock));
}

#[test]
fn streaming_checks_the_edits_even_of_an_empty_track() {
    let mut audio = sound(2);
    audio.edits = vec![play(0, Some(milliseconds(1 << 59)))];
    let mut movie = index(&[picture(1, 1000), audio]).unwrap();
    movie.add(0, &packet(0, [0, 0, 10], 0, 1)).unwrap();
    assert_eq!(movie.finish_streaming(), Err(WriteError::TimeRange));
}

#[test]
fn streaming_uses_the_sample_durations_written_in_trun() {
    for (first, second, split, expected) in [
        ([0, 0, 100], [50, 50, 10], false, 60),
        ([50, 0, 10], [20, 20, 10], false, 70),
        ([0, 0, 100], [120, 50, 60], true, 130),
    ] {
        let mut movie = index(&[picture(1, 1000)]).unwrap();
        movie.add(0, &packet(0, first, 0, 1)).unwrap();
        if split {
            movie.start_fragment();
        }
        movie.add(0, &packet(0, second, 1, 1)).unwrap();
        let (_, layout) = movie.finish_streaming().unwrap();
        assert_eq!(layout.media.last().unwrap().end, milliseconds(expected));
    }
}

#[test]
fn streaming_counts_a_long_empty_edit_without_losing_ticks() {
    let delay = i64::MAX.unsigned_abs() - 1;
    let mut video = picture(1, 1000);
    video.edits = vec![Edit::Empty(milliseconds(delay)), play(1, None)];
    let mut movie = index(&[video]).unwrap();
    movie.add(0, &packet(0, [0, 0, 3], 0, 1)).unwrap();
    movie.start_fragment();
    movie.add(0, &packet(0, [3, 3, 1], 1, 1)).unwrap();
    let (_, layout) = movie.finish_streaming().unwrap();
    assert_eq!(layout.media[0].end, milliseconds(delay + 2));
    assert_eq!(layout.media[1].end, milliseconds(delay + 3));
}

#[test]
fn streaming_keeps_sync_boundaries_beyond_the_sidx_limit() {
    let mut movie = index(&[picture(1, 1000)]).unwrap();
    for n in 0..=u32::from(u16::MAX) {
        let mut sample = packet(0, [n, n, 1], u64::from(n), 1);
        sample.key = n == 0 || n % 2 == 1;
        movie.start_fragment();
        movie.add(0, &sample).unwrap();
    }
    let (_, layout) = movie.finish_streaming().unwrap();
    assert_eq!(layout.media.len(), 32769);
    assert_eq!(layout.media.last().unwrap().end, milliseconds(65536));
}

#[test]
fn streaming_does_not_separate_a_keyframe_from_an_earlier_fragment_that_still_plays() {
    let mut movie = index(&[picture(1, 1000)]).unwrap();
    for (dts, pts) in [0, 3, 1, 2, 4].into_iter().enumerate() {
        if dts >= 2 {
            movie.start_fragment();
        }
        let mut sample = packet(0, [pts, u32::try_from(dts).unwrap(), 1], dts as u64, 1);
        sample.key = dts != 1;
        movie.add(0, &sample).unwrap();
    }
    let (plan, layout) = movie.finish_streaming().unwrap();
    let [before, after] = layout.media.as_slice() else {
        panic!()
    };
    assert_eq!(before.end, milliseconds(4));
    assert_eq!(after.end, milliseconds(5));
    let split = usize::try_from(after.bytes.start).unwrap();
    assert_eq!(contents(&assembled(&plan)[..split], "mfhd").len(), 3);
}

#[test]
fn streaming_merges_reordered_audio_across_multiple_fragment_breaks() {
    let mut movie = index(&[sound(1)]).unwrap();
    for (dts, pts) in [0, 2, 3, 1, 4].into_iter().enumerate() {
        if dts >= 2 {
            movie.start_fragment();
        }
        let sample = packet(0, [pts, u32::try_from(dts).unwrap(), 1], dts as u64, 1);
        movie.add(0, &sample).unwrap();
    }
    let (_, layout) = movie.finish_streaming().unwrap();
    let ends: Vec<_> = layout
        .media
        .iter()
        .map(|segment| segment.end.ticks)
        .collect();
    assert_eq!(ends, [4, 5]);
}

proptest! {
    #[test]
    fn streaming_every_sample_plays_inside_its_own_byte_range(
        audio in any::<bool>(), samples in vec((0u32..32, any::<bool>()), 1..32),
    ) {
        let track = if audio { sound(1) } else { picture(1, 1000) };
        let mut movie = index(&[track]).unwrap();
        for (i, &(pts, key)) in samples.iter().enumerate() {
            movie.start_fragment();
            let mut sample = packet(0, [pts, u32::try_from(i).unwrap(), 1], i as u64, 1);
            sample.key = i == 0 || key;
            movie.add(0, &sample).unwrap();
        }

        let (plan, layout) = movie.finish_streaming().unwrap();
        let file = assembled(&plan);
        let mut first = 0;
        let mut start = 0;
        for segment in layout.media {
            let bytes = segment.bytes;
            let bytes = &file[usize::try_from(bytes.start).unwrap()..usize::try_from(bytes.end).unwrap()];
            let count = contents(bytes, "mfhd").len();
            prop_assert!(count > 0);
            prop_assert!(audio || first == 0 || samples[first].1);
            for &(pts, _) in &samples[first..first + count] {
                prop_assert!((start..segment.end.ticks).contains(&u64::from(pts)));
            }
            first += count;
            start = segment.end.ticks;
        }
        prop_assert_eq!(first, samples.len());
    }
}
