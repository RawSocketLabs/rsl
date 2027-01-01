//! Cuts Matroska and `WebM` files to a range of time.

use std::collections::BTreeSet;
use std::time::Duration;

use media::media_matroska::WriteError;
use media::{Caveat, ErrorKind, Kind, Refusal};
use proptest::prelude::*;

use crate::clip::{Clip, element, entry, matroska_about, matroska_with};
use crate::plan::Folder;
use crate::remux::{frames, others, write};

/// A block of one frame. Times are in milliseconds.
#[derive(Clone, Copy, Debug)]
struct Put {
    track: u8,
    time: u16,
    lasts: Option<u16>,
    key: bool,
    name: u8,
}

impl Put {
    /// One that can be decoded on its own, or not.
    const fn new(track: u8, time: u16, name: u8, key: bool) -> Self {
        Self {
            track,
            time,
            lasts: None,
            key,
            name,
        }
    }

    const fn key(track: u8, time: u16, name: u8) -> Self {
        Self::new(track, time, name, true)
    }

    const fn other(track: u8, time: u16, name: u8) -> Self {
        Self::new(track, time, name, false)
    }

    const fn lasts(self, lasts: u16) -> Self {
        Self {
            lasts: Some(lasts),
            ..self
        }
    }

    fn stored(&self) -> Vec<u8> {
        let [high, low] = self.time.to_be_bytes();
        let flags = if self.key && self.lasts.is_none() {
            0x80
        } else {
            0
        };
        let block = [0x80 | self.track, high, low, flags, self.name];
        let Some(lasts) = self.lasts else {
            return element(&[0xA3], &block);
        };
        let mut group = element(&[0xA1], &block);
        group.extend(element(&[0x9B], &lasts.to_be_bytes()));
        if !self.key {
            group.extend(element(&[0xFB], &[0xFF]));
        }
        element(&[0xA0], &group)
    }
}

/// All of `puts` in a Cluster, in this order.
fn cluster(puts: &[Put]) -> Vec<u8> {
    let blocks: Vec<_> = puts.iter().flat_map(Put::stored).collect();
    let time = element(&[0xE7], &[0]);
    element(&[0x1F, 0x43, 0xB6, 0x75], &[time, blocks].concat())
}

fn video() -> Vec<u8> {
    entry(1, "V_VP9")
}

fn sound() -> Vec<u8> {
    entry(2, "A_OPUS")
}

fn subtitles() -> Vec<u8> {
    entry(17, "S_TEXT/UTF8")
}

/// What a cut has: when it starts and ends in the source, its frames, and what is said of it.
#[derive(Debug, PartialEq)]
struct Made {
    range: (u128, u128),

    /// The number of the track in the source, its time and duration, and its name.
    frames: Vec<(u64, i64, Option<u64>, u8)>,

    caveats: Vec<Caveat>,
}

/// Cuts a file from one time to another in milliseconds.
fn cut(clip: &Clip, from: u64, to: Option<u64>) -> Result<Made, ErrorKind> {
    let folder = Folder::with("source", clip);
    let source = folder.open("source");
    let [from, to] = [Some(from), to].map(|time| time.map(Duration::from_millis));
    let part = source.range(from.expect("given")..);
    let part = match to {
        Some(to) => part.range(..to),
        None => part,
    };
    let plan = part.plan(folder.path("new.mkv"));
    let plan = plan.map_err(|error| error.kind)?;
    let found = frames(&write(&plan)).into_iter();
    let found = found.map(|(uid, time, lasts, _, bytes)| {
        let time = time.expect("it has one") / 1_000_000;
        let lasts = lasts.map(|lasts| lasts / 1_000_000);
        (uid.expect("it has one"), time, lasts, bytes[0])
    });
    let range = plan.range().expect("it is cut");
    Ok(Made {
        range: (range.start.as_millis(), range.end.as_millis()),
        frames: found.collect(),
        caveats: plan.caveats().to_vec(),
    })
}

/// The same of one that can be had, made of these.
#[track_caller]
fn made(entries: &[Vec<u8>], puts: &[Put], from: u64, to: Option<u64>) -> Made {
    let clip = matroska_with("matroska", entries, &cluster(puts));
    cut(&clip, from, to).expect("planned")
}

const fn wider(before: u64, after: u64) -> Caveat {
    Caveat::Wider {
        before: Duration::from_millis(before),
        after: Duration::from_millis(after),
    }
}

/// Pictures and sound, 100 ms each. The pictures are in groups of four that start with a keyframe.
fn film() -> Vec<Put> {
    let puts = (0..12).flat_map(|n| {
        let name = u8::try_from(n).expect("few");
        let time = n * 100;
        [
            Put::new(1, time, name, n % 4 == 0),
            Put::key(2, time, 100 + name),
        ]
    });
    puts.collect()
}

fn names(made: &Made, track: u64) -> Vec<u8> {
    let frames = made.frames.iter().filter(|frame| frame.0 == track);
    frames.map(|frame| frame.3).collect()
}

/// Nothing in the file can say that pictures are not to be shown.
#[test]
fn it_starts_with_the_keyframe_before() {
    let made = made(&[video(), sound()], &film(), 600, Some(900));
    assert_eq!(made.range, (400, 900));
    assert_eq!(names(&made, 1), [4, 5, 6, 7, 8]);
    assert_eq!(names(&made, 2), [104, 105, 106, 107, 108]);
    assert_eq!(made.frames[0], (1, 0, None, 4));
    assert_eq!(made.frames[9], (2, 400, None, 108));
    assert_eq!(made.caveats, [wider(200, 0)]);
}

/// Times are often cut off after the third digit, or rounded up.
#[test]
fn a_picture_that_is_close_to_the_time_is_meant() {
    let folder = Folder::with_clip("talk.mkv");
    let source = folder.open("talk.mkv");
    let start = |micros| {
        let part = source.range(Duration::from_micros(micros)..);
        let plan = part.plan(folder.path("new.mkv")).expect("planned");
        let range = plan.range().expect("it is cut").clone();
        (range.start.as_millis(), plan.caveats().to_vec())
    };
    // ffprobe finds keyframes at 501, 1001 and 1502 ms.
    let statistics = Caveat::NotCopied {
        name: "statistics tags".into(),
        count: 2,
    };
    for exact in [1_000_001, 1_001_000, 1_001_500] {
        assert_eq!(start(exact), (1001, vec![statistics.clone()]), "{exact}");
    }
    assert_eq!(start(1_000_000).0, 501);
}

#[test]
fn a_picture_that_is_still_on_starts_with_the_cut() {
    // Slides, and sound that goes on.
    let slides = [
        Put::key(1, 0, 1).lasts(1000),
        Put::key(1, 1000, 2).lasts(9000),
    ];
    let mut puts = slides.to_vec();
    puts.extend((0..100).map(|n| Put::key(2, n * 100, 100)));
    let made = made(&[video(), sound()], &puts, 4000, Some(5000));
    assert_eq!(made.range, (4000, 5000));
    assert_eq!(made.frames[0], (1, 0, Some(1000), 2));
    assert_eq!(names(&made, 2).len(), 10);
    assert_eq!(made.caveats, []);
}

/// The first pictures of an open group need the one before, and are shown before its keyframe.
#[test]
fn pictures_that_need_the_group_before() {
    let puts = [
        Put::key(1, 0, 0),
        Put::other(1, 200, 2),
        Put::other(1, 100, 1),
        Put::key(1, 500, 5),
        Put::other(1, 300, 3),
        Put::other(1, 400, 4),
        Put::other(1, 600, 6),
    ];
    let from_key = made(&[video()], &puts, 500, None);
    assert_eq!(names(&from_key, 1), [5, 6]);
    assert_eq!(from_key.caveats, []);
    // They are decoded after that keyframe, and it is not what they start with.
    let before = made(&[video()], &puts, 400, Some(500));
    assert_eq!(names(&before, 1), [0, 2, 1, 5, 3, 4]);
    // The keyframe is on until the next picture.
    assert_eq!(before.range, (0, 600));
}

/// The last picture may say that it lasts no time. It is still what a cut from there on shows.
#[test]
fn a_last_picture_that_lasts_no_time() {
    let puts = [Put::key(1, 0, 0), Put::other(1, 100, 1).lasts(0)];
    let made = made(&[video()], &puts, 100, None);
    assert_eq!(names(&made, 1), [0, 1]);
    assert_eq!(made.range, (0, 100));
    assert_eq!(made.caveats, [wider(100, 0)]);
}

/// A picture may need any that is stored before it, and then all in between are taken too, so that none is
/// missing before the end.
#[test]
fn it_ends_after_pictures_that_others_need() {
    let puts = [
        Put::key(1, 0, 0),
        Put::other(1, 300, 3),
        Put::other(1, 100, 1),
        Put::other(1, 200, 2),
        Put::other(1, 400, 4),
        Put::key(2, 250, 100),
        Put::key(2, 350, 101),
        Put::key(2, 450, 102),
    ];
    let entries = [video(), sound()];
    let part = made(&entries, &puts, 0, Some(200));
    assert_eq!(names(&part, 1), [0, 3, 1, 2]);
    // What is heard with the last picture is there too.
    assert_eq!(names(&part, 2), [100, 101]);
    assert_eq!((part.range, part.caveats), ((0, 400), vec![wider(0, 200)]));

    let exact = made(&entries, &puts, 0, Some(400));
    assert_eq!(names(&exact, 1), [0, 3, 1, 2]);
    assert_eq!((exact.range, exact.caveats), ((0, 400), vec![]));
}

/// Sound that goes on long after the last picture is not taken because that picture is.
#[test]
fn it_ends_with_the_last_picture_at_most() {
    let mut puts = vec![
        Put::key(1, 0, 0),
        Put::other(1, 200, 2),
        Put::other(1, 100, 1).lasts(100),
    ];
    puts.extend((0..50).map(|n| Put::key(2, n * 100, 100)));
    let made = made(&[video(), sound()], &puts, 0, Some(150));
    assert_eq!(names(&made, 1), [0, 2, 1]);
    assert!(names(&made, 2).len() <= 3, "{made:?}");
}

/// Sound is taken in whole blocks, each in one of two cuts that meet.
#[test]
fn sound_that_is_on_at_the_start() {
    let puts: Vec<_> = (0..5).map(|n| Put::key(1, n * 100, 0).lasts(100)).collect();
    let made = made(&[sound()], &puts, 140, Some(300));
    assert_eq!(made.range, (140, 300));
    assert_eq!(made.frames, [(1, 60, Some(100), 0)]);
    let by = Duration::from_millis(60);
    assert_eq!(made.caveats, [Caveat::StartsLate { track: 0, by }]);
}

/// A decoder drops the first of its sound, and a block is heard that much earlier than its time says.
#[test]
fn sound_with_a_delay_lasts_until_the_end() {
    let delay = element(&[0x56, 0xAA], &30_000_000_u32.to_be_bytes());
    let puts: Vec<_> = (0..20)
        .map(|n| Put::key(1, n * 20, u8::try_from(n).expect("few")))
        .collect();
    let made = made(&[[sound(), delay].concat()], &puts, 100, Some(200));
    // The last is heard from 190 ms on.
    assert_eq!(names(&made, 1), [5, 6, 7, 8, 9, 10, 11]);
}

#[test]
fn text_is_shown_for_a_part_of_its_time() {
    let puts = [
        Put::key(1, 0, 1).lasts(1000),
        Put::key(1, 100, 2).lasts(200),
        Put::key(1, 900, 3).lasts(1000),
        Put::key(1, 2000, 4).lasts(500),
    ];
    let made = made(&[subtitles()], &puts, 500, Some(1500));
    assert_eq!(made.frames, [(1, 0, Some(500), 1), (1, 400, Some(600), 3)]);
    assert_eq!(made.caveats, []);
}

/// Some programs store events that are never seen, and they must not be.
#[test]
fn text_that_is_shown_for_no_time() {
    let puts = [
        Put::key(1, 0, 1).lasts(100),
        Put::key(1, 300, 2).lasts(0),
        Put::key(1, 500, 3).lasts(0),
        Put::key(1, 900, 4).lasts(100),
    ];
    let part = made(&[subtitles()], &puts, 300, Some(800));
    assert_eq!(part.frames, [(1, 0, Some(0), 2), (1, 200, Some(0), 3)]);
}

/// How long it lasts counts from the start of the cut and not from the first block.
#[test]
fn a_cut_that_starts_with_silence() {
    let puts = [Put::key(1, 0, 1), Put::key(1, 5000, 2).lasts(20)];
    let clip = matroska_with("matroska", &[sound()], &cluster(&puts));
    let folder = Folder::with("source", &clip);
    let source = folder.open("source");
    let part = source.range(Duration::from_secs(1)..);
    let plan = part.plan(folder.path("new.mkv")).expect("planned");
    // It is not known when the first ends, so none of it may be missing.
    assert_eq!(plan.caveats(), []);
    let length = plan.result().length().expect("declared");
    assert_eq!(length.span().ticks, 4_020_000_000);
    write(&plan);
}

/// Pictures of text stay until the next, which may be empty.
#[test]
fn text_that_does_not_say_how_long_it_lasts() {
    let puts = [1, 2, 3].map(|n| Put::key(1, u16::from(n) * 1000, n));
    let entries = [entry(17, "S_HDMV/PGS")];
    // Zero is where the first starts.
    let part = made(&entries, &puts, 500, Some(1500));
    assert_eq!(part.frames, [(1, 0, None, 1), (1, 500, None, 2)]);
    let part = made(&entries, &puts, 1000, Some(1500));
    assert_eq!(part.frames, [(1, 0, None, 2)]);
}

/// Only one track can decide where the file starts.
#[test]
fn another_track_of_pictures_waits_for_its_keyframe() {
    let mut puts = film();
    puts.extend((0..12).map(|n| {
        let name = u8::try_from(n).expect("few");
        Put::new(3, n * 100, 200 + name, n % 5 == 0)
    }));
    let entries = [video(), sound(), video()];
    let part = made(&entries, &puts, 300, Some(700));
    assert_eq!((part.range, names(&part, 1).len()), ((0, 700), 7));
    assert_eq!(names(&part, 3)[0], 200);

    let part = made(&entries, &puts, 400, Some(700));
    assert_eq!(names(&part, 1), [4, 5, 6]);
    assert_eq!(names(&part, 3), [205, 206]);
    let by = Duration::from_millis(100);
    assert_eq!(part.caveats, [Caveat::StartsLate { track: 2, by }]);

    let part = made(&entries, &puts, 700, Some(900));
    assert_eq!((part.range.0, names(&part, 3)[0]), (400, 205));

    // Without one there is nothing to be seen, wherever the next is.
    let part = made(&entries, &puts, 1100, None);
    assert_eq!((part.range.0, names(&part, 3)), (800, vec![210, 211]));
    puts.retain(|put| put.name != 205);
    let part = made(&entries, &puts, 400, Some(900));
    let left_out = Caveat::LeftOut { track: 2 };
    assert_eq!(part.caveats, [left_out]);
    puts.retain(|put| put.name != 210);
    let part = made(&entries, &puts, 400, Some(900));
    assert_eq!(part.caveats, [Caveat::LeftOut { track: 2 }]);
}

#[test]
fn pictures_without_a_keyframe() {
    let puts = [1, 2, 3].map(|n| Put::other(1, u16::from(n) * 100, n));
    let made = made(&[video()], &puts, 100, None);
    assert_eq!(names(&made, 1), [1, 2, 3]);
    let no_keyframe = Caveat::NoKeyframe { track: 0 };
    assert_eq!(made.caveats, [wider(100, 0), no_keyframe]);
}

#[test]
fn last_picture_with_zero_duration_still_needs_its_keyframe() {
    let puts = [Put::key(1, 120, 0), Put::other(1, 350, 1).lasts(0)];
    let part = made(&[video()], &puts, 230, None);
    assert_eq!(part.range, (0, 230));
    assert_eq!(names(&part, 1), [0, 1]);
    assert_eq!(part.caveats, [wider(230, 0)]);

    // When another track anchors the start at that frame, a non-keyframe alone is left out.
    let puts = [
        Put::key(1, 120, 0),
        Put::key(1, 350, 1),
        Put::key(2, 120, 2),
        Put::other(2, 350, 3).lasts(0),
    ];
    let part = made(&[video(), video()], &puts, 230, None);
    assert_eq!(part.range, (230, 230));
    assert_eq!(names(&part, 1), [1]);
    assert_eq!(names(&part, 2), [] as [u8; 0]);
    assert_eq!(part.caveats, [Caveat::LeftOut { track: 1 }]);

    // A final picture with nonzero duration that ends right at the cut is already over.
    let puts = [Put::key(1, 120, 0).lasts(230)];
    let clip = matroska_with("matroska", &[video()], &cluster(&puts));
    let kind = cut(&clip, 230, None).expect_err("it ended right there");
    assert!(matches!(kind, ErrorKind::NothingPlays));
}

#[test]
fn a_track_that_has_nothing_then() {
    let mut puts = film();
    puts.push(Put::key(3, 0, 200).lasts(100));
    let entries = [video(), sound(), subtitles()];
    let part = made(&entries, &puts, 400, None);
    assert_eq!(part.caveats, [Caveat::LeftOut { track: 2 }]);
    assert!(part.frames.iter().all(|frame| frame.0 < 3));
    assert_eq!(part.range, (400, 1100));

    let clip = matroska_with("matroska", &entries, &cluster(&puts));
    for (from, to) in [(5000, None), (300, Some(300)), (1200, None)] {
        let kind = cut(&clip, from, to).expect_err("there is nothing");
        assert!(matches!(kind, ErrorKind::NothingPlays), "{from}");
    }
    let long = [Put::key(1, 0, 0).lasts(1000), Put::key(1, 1000, 1)];
    let long = matroska_with("matroska", &[sound()], &cluster(&long));
    let kind = cut(&long, 100, Some(200)).expect_err("it started before");
    assert!(matches!(kind, ErrorKind::NothingStarts));
    // The end is that of the file.
    let all = cut(&clip, 0, Some(5000)).expect("planned");
    assert_eq!((all.frames.len(), all.caveats), (25, vec![]));
}

/// What is about the whole file, or about times in it, would be wrong.
#[test]
fn what_does_not_hold_for_a_part() {
    let folder = Folder::with_clip("talk.mkv");
    let source = folder.open("talk.mkv");
    let part = source.range(Duration::from_millis(700)..);
    let new = write(&part.plan(folder.path("new.mkv")).expect("planned"));
    let has = |text: &[u8]| new.windows(text.len()).any(|bytes| bytes == text);
    assert!(has(b"MAJOR_BRAND") && !has(b"DURATION"));

    let info = element(&[0x73, 0xA4], b"sixteen bytes id");
    let chapters = element(&[0x10, 0x43, 0xA7, 0x70], b"");
    let files = element(&[0x19, 0x41, 0xA4, 0x69], b"");
    let rest = [cluster(&film()), chapters, files].concat();
    let clip = matroska_about("matroska", &info, &[video(), sound()], &rest);
    let made = cut(&clip, 0, Some(400)).expect("planned");
    let not_copied = |name: &str| Caveat::NotCopied {
        name: name.into(),
        count: 1,
    };
    // The new file is another one, so it is not said that it has no `SegmentUUID`.
    assert_eq!(made.caveats, [not_copied("Chapters")]);
    let folder = Folder::with("source", &clip);
    let source = folder.open("source");
    let part = source.range(..Duration::from_millis(400));
    let new = write(&part.plan(folder.path("new.mkv")).expect("planned"));
    assert_eq!(others(&new), ["Attachments"]);
    assert!(!new.windows(16).any(|bytes| bytes == b"sixteen bytes id"));
}

#[test]
fn times_that_can_not_be_had() {
    let half = element(&[0x23, 0x31, 0x4F], &0.5_f32.to_be_bytes());
    let entries = [video(), [sound(), half].concat()];
    let clip = matroska_with("matroska", &entries, &cluster(&film()));
    let kind = cut(&clip, 0, Some(400)).expect_err("it is refused");
    let ErrorKind::Refused { track, reason } = kind else {
        panic!("{kind:?}");
    };
    let expected = Refusal::Matroska(WriteError::ScaledTrack);
    assert_eq!((track, reason), (Some(1), expected));
    // It does not matter to the others.
    let folder = Folder::with("source", &clip);
    let source = folder.open("source");
    let part = source.only(Kind::Video).range(..Duration::from_millis(400));
    let plan = part.plan(folder.path("new.mkv")).expect("planned");
    assert_eq!(frames(&write(&plan)).len(), 4);

    let error = source.only(Kind::Video).range(Duration::MAX..);
    let error = error.plan(folder.path("other.mkv")).expect_err("too far");
    assert!(matches!(error.kind, ErrorKind::TimeRange));
}

/// Pictures in any order, sound and text at any time.
fn puts() -> impl Strategy<Value = Vec<Put>> {
    let put = (
        1..=4_u8,
        0..40_u16,
        proptest::option::of(0..100_u16),
        any::<bool>(),
    );
    let puts = proptest::collection::vec(put, 1..40);
    puts.prop_map(|puts| {
        let puts = puts.into_iter().zip(0..);
        let puts = puts.map(|((track, time, lasts, key), name)| Put {
            track,
            time: time * 10,
            lasts,
            // Only pictures need others.
            key: key || track > 2,
            name,
        });
        puts.collect()
    })
}

/// Pictures in groups, stored in the order of decoding. Those shown before a keyframe also need the group
/// before.
fn stream() -> impl Strategy<Value = Vec<Put>> {
    // How many are shown before the keyframe, and the order of those after it.
    let group = (0..3_u16, 0..5_u16).prop_flat_map(|(before, after)| {
        let others: Vec<_> = (1..=after).collect();
        (Just(before), Just(others).prop_shuffle())
    });
    let groups = proptest::collection::vec(group, 1..6);
    let steps = proptest::collection::vec(1..5_u16, 50);
    (groups, steps, 0..10_u16).prop_map(|(groups, steps, first)| {
        let time = |place: u16| {
            let steps: u16 = steps[..usize::from(place)].iter().sum();
            (first + steps) * 10
        };
        let mut puts = Vec::new();
        let mut place = 0;
        for (before, after) in groups {
            // There is nothing for them to need at the very start.
            let before = if place == 0 { 0 } else { before };
            let key = place + before;
            let others = (place..key).chain(after.iter().map(|after| key + after));
            let stored = [key].into_iter().chain(others);
            for shown in stored {
                let name = u8::try_from(puts.len()).expect("few");
                puts.push(Put::new(1, time(shown), name, shown == key));
            }
            place = key + u16::try_from(after.len()).expect("few") + 1;
        }
        puts
    })
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// All that is asked for is there, and all that it can need.
    #[test]
    fn nothing_that_was_asked_for_is_missing(
        puts in puts(),
        from in 0..45_u64,
        length in proptest::option::of(1..30_u64),
    ) {
        let entries = [video(), video(), sound(), subtitles()];
        let clip = matroska_with("matroska", &entries, &cluster(&puts));
        let from = from * 10;
        let to = length.map(|length| from + length * 10);
        let made = match cut(&clip, from, to) {
            Ok(made) => made,
            Err(ErrorKind::NothingPlays | ErrorKind::NothingStarts) => return Ok(()),
            Err(kind) => return Err(TestCaseError::fail(kind.to_string())),
        };
        let zero = puts.iter().map(|put| u64::from(put.time)).min().unwrap_or(0);
        let start = u64::try_from(made.range.0).expect("small") + zero;
        let taken: BTreeSet<_> = made.frames.iter().map(|frame| frame.3).collect();
        // The order is kept, and nothing is there twice.
        prop_assert!(made.frames.is_sorted_by(|a, b| a.3 < b.3));
        let late: Vec<_> = made.caveats.iter().filter_map(|caveat| match caveat {
            Caveat::StartsLate { track, .. } | Caveat::LeftOut { track } => Some(track + 1),
            _ => None,
        }).collect();
        let keyless: Vec<_> = made.caveats.iter().filter_map(|caveat| match caveat {
            Caveat::NoKeyframe { track } => Some(track + 1),
            _ => None,
        }).collect();
        for put in &puts {
            let time = u64::from(put.time);
            let is_in = time >= from + zero && to.is_none_or(|to| time < to + zero);
            // No codec has pictures before a keyframe that are shown after it.
            let mut stored = puts.iter().filter(|other| other.track == put.track);
            let first = stored.find(|other| taken.contains(&other.name));
            let is_misplaced = first.is_some_and(|first| {
                put.track < 3 && first.key && put.name < first.name && first.time <= put.time
            });
            // Pictures may have to wait for a keyframe, but not for a later one than the first.
            let has_begun = first.is_some_and(|first| first.time <= put.time && first.name <= put.name);
            let is_first_key = put.key && first.is_none_or(|first| put.time < first.time);
            let waits = put.track < 3 && !has_begun && !is_first_key && late.contains(&put.track.into());
            if is_in && !is_misplaced && !waits {
                prop_assert!(taken.contains(&put.name), "{put:?} of {made:?}");
            }
        }
        for track in [1, 2] {
            let mut stored = puts.iter().filter(|put| put.track == track);
            let mut stored = stored.by_ref().skip_while(|put| !taken.contains(&put.name));
            let Some(first) = stored.next() else {
                continue;
            };
            prop_assert!(first.key || keyless.contains(&track.into()), "{made:?}");
            // All up to the last one, but for those shown before the first.
            let left: Vec<_> = stored.filter(|put| u64::from(put.time) >= start.max(first.time.into())).collect();
            let last = left.iter().rposition(|put| taken.contains(&put.name));
            let up_to_last = &left[..last.map_or(0, |last| last + 1)];
            prop_assert!(up_to_last.iter().all(|put| taken.contains(&put.name)), "{made:?}");
        }
        for &(track, time, lasts, name) in &made.frames {
            let put = &puts[usize::from(name)];
            let shown = u64::try_from(time).expect("not before the start") + start;
            prop_assert_eq!(shown, u64::from(put.time).max(start));
            let end = put.lasts.map(|lasts| u64::from(put.time) + u64::from(lasts));
            let expected = end.filter(|&end| end > shown || shown == u64::from(put.time));
            let ends = lasts.map(|lasts| shown + lasts);
            // Only what is shown can be so for a part of its time.
            let is_cut_off = track != 3 && ends < expected && ends.zip(to).is_some_and(|(end, to)| end >= to + zero);
            prop_assert!(ends == expected || is_cut_off, "{put:?} of {made:?}");
        }
    }

    /// Of a stream like those that encoders make, just what is needed is taken.
    #[test]
    fn no_more_is_taken_than_is_needed(
        pictures in stream(),
        from in 0..60_u16,
        length in 1..40_u16,
    ) {
        let mut puts: Vec<_> = (0..20).map(|n| Put::key(2, n * 40, 200).lasts(40)).collect();
        puts.extend(&pictures);
        let clip = matroska_with("matroska", &[video(), sound()], &cluster(&puts));
        let (from, to) = (from * 10, (from + length) * 10);
        let made = match cut(&clip, from.into(), Some(to.into())) {
            Ok(made) => made,
            Err(ErrorKind::NothingPlays) => {
                let last = puts.iter().map(|put| put.time).max();
                prop_assert!(last < Some(from));
                return Ok(());
            }
            Err(ErrorKind::NothingStarts) => {
                prop_assert!(!puts.iter().any(|put| (from..to).contains(&put.time)));
                prop_assert!(!pictures.iter().any(|put| put.time < to));
                return Ok(());
            }
            Err(kind) => return Err(TestCaseError::fail(kind.to_string())),
        };
        // The picture that is on, and the keyframe that it needs.
        let begun = || pictures.iter().filter(|put| put.time <= from);
        let on = begun().max_by_key(|put| put.time);
        let key = begun().filter(|put| put.key).max_by_key(|put| put.time);
        let first = key.map_or(0, |key| key.name);
        let is_held = on.zip(key).is_some_and(|(on, key)| on.name == key.name);
        let start = key.filter(|_| !is_held).map_or(from, |key| key.time);
        let needed = pictures.iter().filter(|put| {
            put.name >= first && (put.time >= start || is_held && put.name == first)
        });
        let needed: Vec<_> = needed.collect();
        // The fewest from there on that have all in the time and leave no gap.
        let earliest = |puts: &[&Put]| puts.iter().map(|put| put.time).min();
        let count = (0..needed.len()).find(|&count| {
            let (taken, rest) = needed.split_at(count);
            let latest = taken.iter().map(|put| put.time).max();
            earliest(rest).is_none_or(|next| next >= to && latest.is_none_or(|latest| latest < next))
        });
        let count = count.unwrap_or(needed.len());
        let expected: Vec<_> = needed[..count].iter().map(|put| put.name).collect();
        prop_assert_eq!(names(&made, 1), expected);

        let is_longer = needed[..count].iter().any(|put| put.time >= to);
        let [begins, ends] = [made.range.0, made.range.1].map(|time| u16::try_from(time).expect("small"));
        prop_assert_eq!(begins, start);
        let last = puts.iter().map(|put| put.time + put.lasts.unwrap_or(0)).max().expect("some");
        if is_longer {
            prop_assert!(ends > to && earliest(&needed[count..]).is_none_or(|next| ends == next));
        } else {
            prop_assert_eq!(ends, to.min(last));
        }
        let heard = (0..20).filter(|n| (start..ends.max(start + 1)).contains(&(n * 40)));
        prop_assert_eq!(names(&made, 2).len(), heard.count());
        let more = (from - start, ends.saturating_sub(to));
        let expected = (more != (0, 0)).then(|| wider(more.0.into(), more.1.into()));
        let found = made.caveats.iter().find(|caveat| matches!(caveat, Caveat::Wider { .. }));
        prop_assert_eq!(found, expected.as_ref());
    }

    /// Two cuts that meet have each piece of sound once.
    #[test]
    fn sound_can_be_put_together_again(
        times in proptest::collection::vec((0..100_u16, proptest::option::of(1..50_u16)), 1..30),
        at in 1..1000_u64,
    ) {
        let puts: Vec<_> = times.iter().zip(0..).map(|(&(time, lasts), name)| Put {
            lasts,
            ..Put::key(1, time * 10, name)
        }).collect();
        let clip = matroska_with("matroska", &[sound()], &cluster(&puts));
        let parts = [cut(&clip, 0, Some(at)), cut(&clip, at, None)];
        let mut found = Vec::new();
        for part in parts {
            match part {
                Ok(made) => found.extend(names(&made, 1)),
                Err(ErrorKind::NothingPlays | ErrorKind::NothingStarts) => {}
                Err(kind) => return Err(TestCaseError::fail(kind.to_string())),
            }
        }
        found.sort_unstable();
        let all: Vec<_> = puts.iter().map(|put| put.name).collect();
        prop_assert_eq!(found, all);
    }
}
