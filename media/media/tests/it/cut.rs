//! Which frames a cut takes, and when they are shown.

use std::fs;
use std::path::Path;
use std::time::Duration;

use media::media_types::{Clock, Edit, Span};
use media::{Caveat, ErrorKind, Kind, Plan, Selection, Source, Stored};
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

use crate::clip::Clip;
use crate::movie::{
    Frame, Movie, Player, Sample, Strip, float, frames, is_steady, seconds, whole_frames,
};

/// A source and what was made of it.
pub(crate) struct Made {
    pub(crate) source: Source,
    pub(crate) plan: Plan,
    pub(crate) new: Source,
    pub(crate) bytes: Vec<u8>,
}

impl Made {
    /// Makes a file, and checks that it is what the plan said.
    #[track_caller]
    pub(crate) fn of(clip: &Clip, select: impl Fn(&Source) -> Selection<'_>) -> Self {
        Self::try_of(clip, select).expect("it can be made")
    }

    pub(crate) fn try_of(
        clip: &Clip,
        select: impl Fn(&Source) -> Selection<'_>,
    ) -> Result<Self, ErrorKind> {
        Self::try_to("new.mp4", clip, select)
    }

    /// Makes a file with this name, which says what kind it is of.
    pub(crate) fn try_to(
        name: &str,
        clip: &Clip,
        select: impl Fn(&Source) -> Selection<'_>,
    ) -> Result<Self, ErrorKind> {
        Self::try_plan(name, clip, |source, to| select(source).plan(to))
    }

    /// The same of any plan for a file at a path.
    pub(crate) fn try_plan(
        name: &str,
        clip: &Clip,
        plan: impl Fn(&Source, &Path) -> Result<Plan, media::Error>,
    ) -> Result<Self, ErrorKind> {
        let folder = tempfile::tempdir().expect("temporary folder");
        let (from, to) = (folder.path().join("source"), folder.path().join(name));
        fs::write(&from, &clip.0).expect("written");
        let source = media::open(&from).expect("it opens");
        let plan = plan(&source, &to).map_err(|error| error.kind)?;
        plan.run().map_err(|error| error.kind)?;

        let files = fs::read_dir(folder.path()).expect("a folder").count();
        assert_eq!(files, 2, "nothing else is left there");
        let new = media::open(&to).expect("it opens");
        let planned = plan.result();
        assert_eq!(new.to_string(), planned.to_string());
        assert_eq!(new.tracks(), planned.tracks());
        assert_eq!(new.length(), planned.length());
        assert_eq!(new.notes(), planned.notes());
        assert_eq!(new.size(), planned.size());
        assert_eq!(new.tracks().len(), plan.tracks().len());
        let bytes = fs::read(&to).expect("read");
        Ok(Self {
            source,
            plan,
            new,
            bytes,
        })
    }

    pub(crate) fn frames(&self, track: u32) -> Vec<Frame> {
        frames(&self.new, &self.bytes, track)
    }

    pub(crate) fn ids(&self, track: u32) -> Vec<u32> {
        self.frames(track).iter().map(|frame| frame.id).collect()
    }

    pub(crate) fn edits(&self, track: u32) -> Vec<Edit> {
        let Stored::Mp4(stored) = self.new.stored() else {
            panic!("it is MP4");
        };
        stored.tracks[track as usize].timing.edits.clone()
    }
}

pub(crate) fn millis(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

fn micros(range: std::ops::Range<u64>) -> std::ops::Range<Duration> {
    Duration::from_micros(range.start)..Duration::from_micros(range.end)
}

fn span(ticks: u64, rate: u32) -> Span {
    Span::new(ticks, Clock::per_second(rate))
}

/// `count` pictures at 25 a second, and as much sound.
fn film(count: u32) -> Movie {
    let video = Strip::video(12_800, vec![512; count as usize]);
    Movie::new(1000, [video, Strip::pcm(count * 1920)])
}

/// Times are copied from players and other programs, which write three digits. Picture 1799 starts at
/// 60.02663 s, and most write that as 60.026 or 60.027.
#[test]
fn a_time_with_three_digits_means_the_picture_that_starts_there() {
    let movie = Movie::new(1000, [Strip::video(30_000, vec![1001; 1810])]);
    let clip = movie.clip();
    let start = |time: u64| {
        let made = Made::of(&clip, |source| source.range(Duration::from_micros(time)..));
        let range = made.plan.range().expect("it was cut").clone();
        let shown = Player::new(&made.new, &made.bytes, 0).on(0.0001);
        ((range.start.as_secs_f64() * 30_000.0).round(), shown)
    };
    let picture = f64::from(1799 * 1001);
    for time in [60_026_000, 60_026_633, 60_027_000, 60_027_100] {
        assert_eq!(start(time), (picture, Some(1799)), "{time}");
    }
    // These are too far away to be meant.
    assert_eq!(start(60_025_600), (1_800_768.0, Some(1798)));
    assert_eq!(start(60_027_200), (1_800_816.0, Some(1799)));
}

/// There are no pictures to be meant instead.
#[test]
fn sound_alone_is_cut_to_the_sample() {
    let movie = Movie::new(1000, [Strip::pcm(48_000 * 11)]);
    let made = Made::of(&movie.clip(), |source| {
        source.range(micros(10_005_000..10_005_250))
    });
    assert_eq!(made.ids(0), (480_240..480_252).collect::<Vec<_>>());
    assert_eq!(made.plan.hidden(), []);
    // The nearest sample, and not the one before.
    let made = Made::of(&movie.clip(), |source| {
        source.range(micros(10_000_015..10_000_036))
    });
    assert_eq!(made.ids(0), [480_001]);
}

/// Most players drop a picture that an edit starts inside of, and show the next one too early.
#[test]
fn a_cut_within_a_picture_moves_it() {
    let clip = film(20).clip();
    // Picture 7 is on from 280 ms, and 5 is the keyframe before it. 300 ms are 256 ticks later.
    let made = Made::of(&clip, |source| source.range(millis(300)..millis(500)));
    let frame = |id, pts, lasts| Frame {
        id,
        pts,
        dts: pts,
        lasts,
        is_key: id == 5,
    };
    let expected = [
        frame(5, 0, 512),
        frame(6, 512, 768),
        frame(7, 1280, 256),
        frame(8, 1536, 512),
        frame(9, 2048, 512),
        frame(10, 2560, 512),
        frame(11, 3072, 512),
        frame(12, 3584, 512),
    ];
    let mut frames = made.frames(0);
    frames[5].is_key = false; // Picture 10 is one too.
    assert_eq!(frames, expected);
    let shown = Edit::Play {
        start: 1280,
        length: Some(span(1, 5)),
    };
    assert_eq!(made.edits(0).len(), 1);
    let Edit::Play { start, length } = made.edits(0)[0] else {
        panic!("it plays");
    };
    assert_eq!(Some(start), shown.start());
    assert!((length.map(seconds).expect("an end") - 0.2).abs() < 1e-9);
    // The sound that goes with picture 5 is there too, and starts where the cut does.
    assert_eq!(made.ids(1).last(), Some(&23_999));
    let Edit::Play { start, .. } = made.edits(1)[0] else {
        panic!("it plays");
    };
    let first = made.ids(1)[0];
    assert_eq!(i64::from(first) + start, 14_400);
    let hidden = made.plan.hidden()[0];
    assert_eq!((hidden.track, hidden.before), (0, millis(100)));
    assert_eq!(hidden.after, millis(20), "of picture 12");
}

/// A screen recording has a new picture only when something changes.
#[test]
fn a_cut_within_a_picture_that_lasts_for_seconds() {
    let durations = [500, 60_000, 500, 90_000, 500];
    let movie = Movie::new(1000, [Strip::video(1000, durations)]);
    let made = Made::of(&movie.clip(), |source| {
        source.range(millis(100_000)..millis(151_250))
    });
    let shown: Vec<_> = [(0, 0), (1, 500), (2, 60_500), (3, 100_000), (4, 151_000)].into();
    let times = made.frames(0);
    let times: Vec<_> = times.iter().map(|frame| (frame.id, frame.pts)).collect();
    assert_eq!(times, shown);
    let play = Edit::Play {
        start: 100_000,
        length: Some(span(205, 4)),
    };
    let Edit::Play { start, length } = made.edits(0)[0] else {
        panic!("it plays");
    };
    assert_eq!(
        (Some(start), length.map(seconds)),
        (play.start(), Some(51.25))
    );
}

/// The pictures between two keyframes are coded after the second one. Those are not needed when a cut
/// starts there, but the ones between the last two shown are.
#[test]
fn reordered_pictures() {
    // Shown as 0 2 3 1 5 6 4 8 9 7, by their numbers in the order they are decoded.
    let shifts = [2, 4, 1, 1, 4, 1, 1, 4, 1, 1].map(|frames| frames * 100);
    let video = Strip::video(1000, [100; 10]);
    let movie = Movie::new(1000, [video.shifted(shifts).with_keys(&[0, 4])]);
    // The first is shown 200 ms after it is decoded, and that is where the file starts to play.
    let clip = movie.clip();
    let made = |range: std::ops::Range<u64>| {
        Made::of(&clip, |source| {
            source.range(millis(range.start)..millis(range.end))
        })
    };
    // From 5, which needs the first keyframe and not 4, which is shown after it.
    let one = made(400..700);
    assert_eq!(one.ids(0), [0, 1, 2, 3, 4, 5, 6]);
    let player = Player::new(&one.new, &one.bytes, 0);
    let shown = [0.05, 0.15, 0.25, 0.35].map(|time| player.on(time));
    assert_eq!(shown, [Some(5), Some(6), Some(4), None]);
    // From 4 itself: 5 and 6 are decoded after it, and are not shown.
    let other = made(600..900);
    assert_eq!(other.ids(0), [4, 5, 6, 7, 8, 9]);
    let player = Player::new(&other.new, &other.bytes, 0);
    let shown = [0.05, 0.15, 0.25, 0.35].map(|time| player.on(time));
    assert_eq!(shown, [Some(4), Some(8), Some(9), None]);
}

#[test]
fn pictures_without_a_keyframe() {
    let video = Strip::video(1000, [100; 10]).with_keys(&[4]);
    let clip = Movie::new(1000, [video]).clip();
    let made = Made::of(&clip, |source| source.range(millis(300)..millis(700)));
    assert_eq!(made.ids(0), [0, 1, 2, 3, 4, 5, 6], "all there is before it");
    assert_eq!(made.plan.caveats(), [Caveat::NoKeyframe { track: 0 }]);
    let made = Made::of(&clip, |source| source.range(millis(400)..millis(700)));
    assert_eq!((made.ids(0), made.plan.caveats().len()), (vec![4, 5, 6], 0));
}

/// Decoders need some packets before the first that sounds right.
#[test]
fn sound_that_needs_a_run_up() {
    let ids = |codec: &[u8; 4], ticks, size: &dyn Fn(u32) -> usize| {
        let samples = (0..100).map(|id| Sample::new(id, ticks, size(id)));
        let strip = Strip::sound(*codec, 48_000, samples.collect());
        // From within packet 50 to the end of 51.
        let (from, to) = (u64::from(ticks) * 101 / 96, u64::from(ticks) * 52 / 48);
        let clip = Movie::new(1000, [strip]).clip();
        let made = Made::of(&clip, |source| source.range(millis(from)..millis(to)));
        assert_eq!(made.ids(0).last(), Some(&51));
        made.ids(0)[0]
    };
    // 80 ms, in packets of 20 ms and of 2.5 ms.
    assert_eq!(ids(b"Opus", 960, &|_| 60), 46);
    assert_eq!(ids(b"Opus", 120, &|_| 60), 18);
    // The rest of 511 bytes, less 38 a packet that are not sound, and one packet more.
    assert_eq!(ids(b".mp3", 1152, &|_| 144), 44);
    assert_eq!(ids(b".mp3", 1152, &|_| 960), 48);
    // Nothing is known of this one.
    assert_eq!(ids(b"ac-3", 1536, &|_| 500), 49);
}

/// The source skips 1024 ticks of silence first, so a second later it is at tick 49,024 of 1024 a packet.
#[test]
fn aac_starts_two_packets_early() {
    let made = Made::of(&Clip::load("talk.mp4"), |source| {
        source.only(Kind::Audio).range(millis(1000)..)
    });
    let [Edit::Play { start, .. }] = made.edits(0)[..] else {
        panic!("it plays");
    };
    assert_eq!(start, 49_024 % 1024 + 2 * 1024);
}

/// Each cut is made at the same time, so nothing is lost or there twice.
#[test]
fn cuts_that_follow_each_other() {
    let clip = film(50).clip();
    for time in [1, 37, 500, 999, 1000, 1001, 1013, 1979] {
        let before = Made::of(&clip, |source| source.range(..millis(time)));
        let after = Made::of(&clip, |source| source.range(millis(time)..));
        let ranges = [&before, &after].map(|made| made.plan.range().expect("it was cut"));
        assert_eq!(ranges[0].end, ranges[1].start, "{time}");
        assert_eq!((ranges[0].start, ranges[1].end), (millis(0), millis(2000)));
        let last = before.ids(1).last().copied().expect("sound");
        let Edit::Play { start, .. } = after.edits(1)[0] else {
            panic!("it plays");
        };
        let start = usize::try_from(start).expect("small");
        assert_eq!(after.ids(1)[start], last + 1, "{time}");
    }
}

#[test]
fn tracks_cut_apart_still_fit_together() {
    let clip = film(50).clip();
    // 1003 ms are nearest to 12,838 ticks of the pictures, which are 48,142.5 samples.
    let cut = |select: fn(&Source) -> Selection<'_>| {
        let made = Made::of(&clip, |source| select(source).range(millis(1013)..));
        made.plan.range().expect("it was cut").clone()
    };
    let both = cut(|source| source.range(..));
    assert_eq!(cut(|source| source.only(Kind::Audio)), both);
    assert_eq!(cut(|source| source.keep([0])), both);
    assert_ne!(both.start, millis(1013), "it is not a whole tick");
}

#[test]
fn calls_narrow_a_selection_down() {
    let clip = film(50).clip();
    let made = Made::of(&clip, |source| {
        source
            .range(millis(400)..)
            .keep([1, 0])
            .range(..millis(1200))
            .only(Kind::Audio)
            .range(millis(200)..=millis(1600))
    });
    assert_eq!(made.plan.range(), Some(&(millis(400)..millis(1200))));
    assert_eq!(made.plan.tracks(), [1]);
    assert_eq!(made.ids(0), (19_200..57_600).collect::<Vec<_>>());
    for (from, to) in [(500, 500), (600, 500), (2000, 3000), (5000, 6000)] {
        let range = millis(from)..millis(to);
        let refused = Made::try_of(&clip, |source| source.range(range.clone())).err();
        assert!(
            matches!(refused, Some(ErrorKind::NothingPlays)),
            "{range:?}"
        );
    }
    let made = Made::of(&clip, |source| source.range(..));
    assert_eq!(made.plan.range(), None, "all of it is no cut");
}

/// Players do not all wait for a first frame that is later than the edit.
#[test]
fn a_track_that_starts_late_waits_in_the_new_file_too() {
    let video = Strip::video(1000, [100; 10]).shifted([200; 10]);
    let sound = Strip::pcm(48_000);
    let video = video.with_edits(&[[1200, 0, 0x1_0000]]);
    let clip = Movie::new(1000, [video, sound]).clip();
    let made = Made::of(&clip, |source| source.range(millis(50)..millis(500)));
    let [Edit::Empty(wait), Edit::Play { start, length }] = made.edits(0)[..] else {
        panic!("{:?}", made.edits(0));
    };
    assert!((seconds(wait) - 0.15).abs() < 1e-9);
    assert_eq!(start, 200);
    assert!((length.map(seconds).expect("an end") - 0.3).abs() < 1e-9);
    // The sound starts at once.
    let player = Player::new(&made.new, &made.bytes, 1);
    assert_eq!(player.on(0.0), Some(2400));
    // Before the first picture there is nothing of the track.
    let made = Made::of(&clip, |source| source.range(millis(50)..millis(150)));
    assert_eq!(made.plan.tracks(), [1]);
    assert_eq!(made.plan.caveats(), [Caveat::LeftOut { track: 0 }]);
}

#[test]
fn a_cut_through_edits() {
    // Nothing for 1 s, pictures 5 to 9, picture 2 for 1 s, and pictures 0 to 4.
    let (all, still) = (0x1_0000, 0);
    let edits = [
        [1000, u32::MAX, all],
        [500, 500, all],
        [1000, 250, still],
        [500, 0, all],
    ];
    let video = Strip::video(1000, [100; 10]).with_edits(&edits);
    let clip = Movie::new(1000, [video, Strip::pcm(48_000 * 3)]).clip();
    let made = Made::of(&clip, |source| source.range(millis(600)..millis(2700)));
    let player = Player::new(&made.new, &made.bytes, 0);
    let shown = [0.35, 0.45, 0.85, 0.95, 1.85, 1.95, 2.05, 2.15].map(|time| player.on(time));
    let expected = [
        None,
        Some(5),
        Some(9),
        Some(2),
        Some(2),
        Some(0),
        Some(1),
        None,
    ];
    assert_eq!(shown, expected);
    assert_eq!(made.edits(0).len(), 4);
    // Within the still picture alone.
    let made = Made::of(&clip, |source| source.range(millis(1600)..millis(1700)));
    let Edit::Hold { at, length } = made.edits(0)[0] else {
        panic!("it is still");
    };
    assert_eq!((at, seconds(length)), (250, 0.1));
}

/// It says to hold what is on before the first picture, which is nothing.
#[test]
fn a_still_picture_before_the_first() {
    let edits = [[137, 74, 0x1_0000], [1, 0, 0]];
    let video = Strip::video(1000, [200; 3]).shifted([44; 3]);
    let clip = Movie::new(1000, [video.with_edits(&edits)]).clip();
    let made = Made::of(&clip, |source| source.range(millis(127)..));
    let [play, nothing] = made.edits(0)[..] else {
        panic!("{:?}", made.edits(0));
    };
    let (played, blank) = (Some(span(10, 1000)), span(1, 1000));
    assert_eq!(
        play,
        Edit::Play {
            start: 44,
            length: played
        }
    );
    assert_eq!(nothing, Edit::Empty(blank));
}

/// Half of a stretch at another speed has not been worked out yet.
#[test]
fn a_cut_through_another_speed_is_refused() {
    let twice = [[500, 0, 0x1_0000], [250, 500, 0x2_0000]];
    let video = Strip::video(1000, [100; 10]).with_edits(&twice);
    let clip = Movie::new(1000, [video]).clip();
    let refused = Made::try_of(&clip, |source| source.range(millis(600)..)).err();
    assert!(matches!(refused, Some(ErrorKind::OtherSpeed(0))));
    let made = Made::of(&clip, |source| source.range(millis(100)..));
    let whole = Edit::Scaled {
        start: 500,
        length: Some(span(1, 4)),
        rate: 0x2_0000,
    };
    let Edit::Scaled { start, length, .. } = made.edits(0)[1] else {
        panic!("it is fast");
    };
    assert_eq!(Some(start), whole.start());
    assert_eq!(length.map(seconds), Some(0.25));
}

/// No clock of 32 bits counts both to the tick.
#[test]
fn clocks_that_have_too_little_in_common() {
    let video = Strip::video(10_000_019, [400_000; 50]);
    let clip = Movie::new(1000, [video, Strip::pcm(96_000)]).clip();
    let made = Made::of(&clip, |source| source.range(millis(1000)..));
    let end = made.new.length().expect("a length");
    let end = end.span().to_duration();
    assert!(end.abs_diff(millis(1000)) < millis(1), "{end:?}");
    // Lengths that the source states are in the way too.
    let video = Strip::video(10_000_019, [400_000; 50]).with_edits(&[[1501, 0, 0x1_0000]]);
    let clip = Movie::new(1000, [video]).clip();
    let made = Made::of(&clip, |source| source.range(millis(100)..));
    let [Edit::Play { length, .. }] = made.edits(0)[..] else {
        panic!("{:?}", made.edits(0));
    };
    let length = seconds(length.expect("an end"));
    let expected = 1.501 - made.plan.range().expect("it was cut").start.as_secs_f64();
    assert!(
        (length - expected).abs() < 1e-6,
        "{length} and not {expected}"
    );
    // A time that is too large for any is refused.
    let refused = Made::try_of(&clip, |source| source.range(..Duration::MAX));
    assert!(matches!(refused.err(), Some(ErrorKind::TimeRange)));
}

/// What a recording that was cut off still has is copied, and the new file does not claim more.
#[test]
fn a_file_that_ends_early() {
    let mut clip = film(50).clip();
    let whole = clip.0.len();
    clip.0.truncate(whole - 40 * 1920);
    let made = Made::of(&clip, |source| source.range(millis(1000)..));
    let short = |track| Caveat::CutShort { track };
    assert_eq!(made.plan.caveats(), [Caveat::Damaged, short(0), short(1)]);
    let last = made.ids(1).last().copied().expect("sound");
    assert!((60_000..96_000).contains(&last), "{last}");
    let length = made.new.length().expect("a length").span().to_duration();
    let expected = Duration::from_micros(u64::from(last + 1) * 1000 / 48 - 1_000_000);
    assert!(length.abs_diff(expected) < millis(41), "{length:?}");
    // What is missing does not matter to this.
    let made = Made::of(&clip, |source| source.range(..millis(1000)));
    assert_eq!(made.plan.caveats(), [Caveat::Damaged]);
    let refused = Made::try_of(&clip, |source| source.range(millis(1960)..));
    assert!(matches!(refused.err(), Some(ErrorKind::NothingPlays)));
}

/// Without a cut nothing is moved, left out or added.
#[test]
fn a_whole_copy() {
    for name in ["talk.mp4", "talk.frag.mp4", "tone.mp3.mp4", "tone.pcm.mp4"] {
        let clip = Clip::load(name);
        let made = Made::of(&clip, |source| source.range(..));
        let [packets, copied] =
            [(&made.source, &clip.0), (&made.new, &made.bytes)].map(|(source, bytes)| {
                let Stored::Mp4(stored) = source.stored() else {
                    panic!("it is MP4");
                };
                let mut tracks = vec![Vec::new(); stored.tracks.len()];
                for samples in &stored.samples {
                    for packet in samples.packets() {
                        let ranges = packet.payload.ranges();
                        let ranges = ranges.map(|range| {
                            let place = |at| usize::try_from(at).expect("small");
                            bytes[place(range.start)..place(range.end)].to_vec()
                        });
                        let content = ranges.collect::<Vec<_>>().concat();
                        let times = (packet.pts, packet.dts, packet.duration, packet.key);
                        tracks[samples.track as usize].push((times, content));
                    }
                }
                let timings = stored.tracks.iter().map(|track| track.timing.edits.clone());
                (tracks, timings.collect::<Vec<_>>())
            });
        assert_eq!(packets.0, copied.0, "{name}");
        assert_eq!(packets.1, copied.1, "{name}");
        assert_eq!(made.plan.range(), None);
        let starts = |source: &Source| source.tracks().iter().map(|one| one.start).collect();
        let (old, new): (Vec<_>, Vec<_>) = (starts(&made.source), starts(&made.new));
        assert_eq!(old, new, "{name}");
    }
}

/// Players skip what is between two edits, but it is in the file.
#[test]
fn what_is_between_edits_is_hidden() {
    let ends = [[1000, 0, 0x1_0000], [1000, 9000, 0x1_0000]];
    let video = Strip::video(1000, [100; 100]).with_edits(&ends);
    let made = Made::of(&Movie::new(1000, [video]).clip(), |source| {
        source.range(millis(700)..)
    });
    let [hidden] = made.plan.hidden() else {
        panic!("{:?}", made.plan.hidden());
    };
    let sizes = (0..100).map(|id| 20 + id % 7);
    let unseen = sizes
        .enumerate()
        .filter(|(id, _)| (5..7).contains(id) || (10..90).contains(id));
    assert_eq!(hidden.bytes, unseen.map(|(_, size)| size).sum::<u64>());
    assert_eq!((hidden.before, hidden.between), (millis(200), millis(8000)));
    assert_eq!(hidden.after, Duration::ZERO);
    let line = "hidden in track 0: 0:00.200 before the start, 0:08.000 between edits, 1.9 kB";
    assert!(made.plan.to_string().contains(line), "{}", made.plan);
}

/// The picture to move is the one that is on when the file starts, wherever that is in the track.
#[test]
fn a_cut_within_an_edit_that_plays_a_later_part_first() {
    let swapped = [[1000, 1000, 0x1_0000], [1000, 0, 0x1_0000]];
    let video = Strip::video(1000, [100; 20]).with_edits(&swapped);
    let clip = Movie::new(1000, [video]).clip();
    let made = Made::of(&clip, |source| source.range(millis(50)..));
    let moved = made.frames(0)[10];
    assert_eq!((moved.id, moved.pts), (10, 1050));
    assert_eq!(made.edits(0)[0].start(), Some(1050));

    // Another edit shows the start of it, which would be lost.
    let twice = [[1000, 0, 0x1_0000], [1000, 0, 0x1_0000]];
    let video = Strip::video(1000, [100; 20]).with_edits(&twice);
    let clip = Movie::new(1000, [video]).clip();
    let made = Made::of(&clip, |source| source.range(millis(50)..));
    assert_eq!(made.frames(0)[0].pts, 0);
}

/// Of pictures that start at once, players show the last.
#[test]
fn a_cut_within_a_picture_that_starts_with_another() {
    let video = Strip::video(1000, [100, 100, 0, 100, 100, 100]);
    let clip = Movie::new(1000, [video]).clip();
    let made = Made::of(&clip, |source| source.range(millis(250)..));
    let player = Player::new(&made.new, &made.bytes, 0);
    assert_eq!(
        [0.0, 0.01, 0.06].map(|time| player.on(time)),
        [Some(3), Some(3), Some(4)]
    );
}

/// What comes after something that is missing still plays when it did.
#[test]
fn edits_after_a_missing_part() {
    let swapped = [[1000, 1000, 0x1_0000], [1000, 0, 0x1_0000]];
    let video = Strip::video(1000, [100; 20]).with_edits(&swapped);
    let mut clip = Movie::new(1000, [video, Strip::pcm(96_000)]).clip();
    clip.0.truncate(clip.0.len() * 3 / 4);
    for from in [0, 50] {
        let made = Made::of(&clip, |source| source.range(millis(from)..));
        let short = |track| Caveat::CutShort { track };
        assert_eq!(made.plan.caveats(), [Caveat::Damaged, short(0), short(1)]);
        let player = Player::new(&made.new, &made.bytes, 0);
        let shown = [250, 700, 1250, 1950].map(|time| player.on(float(time - from) / 1000.0));
        assert_eq!(shown, [Some(12), None, Some(2), Some(9)], "{from}");
    }
}

/// So do those that play faster.
#[test]
fn a_missing_part_at_another_speed() {
    let twice = [[1000, 0, 0x2_0000], [500, 0, 0x1_0000]];
    let video = Strip::video(1000, [100; 20]).with_edits(&twice);
    let mut clip = Movie::new(1000, [video]).clip();
    clip.0
        .truncate(clip.0.len() - (10..20).map(|id| 20 + id % 7).sum::<usize>());
    let made = Made::of(&clip, |source| source.range(..));
    let player = Player::new(&made.new, &made.bytes, 0);
    let shown = [0.02, 0.48, 0.52, 0.98, 1.02].map(|time| player.on(time));
    assert_eq!(shown, [Some(0), Some(9), None, None, Some(0)]);
}

/// Only the picture that is on at the start is missing. The one after it was decoded before that.
#[test]
fn a_missing_picture_at_the_start() {
    let late = Strip::video(1000, [100; 5]).shifted([0, 200, -100, -100, 9000]);
    let mut clip = Movie::new(1000, [late]).clip();
    clip.0
        .truncate(clip.0.len() - [22, 23, 24].iter().sum::<usize>());
    let made = Made::of(&clip, |source| source.range(millis(150)..));
    assert_eq!(
        made.plan.caveats(),
        [Caveat::Damaged, Caveat::CutShort { track: 0 }]
    );
    let player = Player::new(&made.new, &made.bytes, 0);
    let shown = [0.0, 0.1, 0.2, 5.0].map(|time| player.on(time));
    assert_eq!(shown, [None, None, Some(1), Some(1)]);
}

/// What plays at another speed is not all that is in the track.
#[test]
fn another_speed_takes_what_it_plays() {
    let twice = [[250, 0, 0x2_0000]];
    let video = Strip::video(1000, [100; 1000]).with_edits(&twice);
    let clip = Movie::new(1000, [video]).clip();
    let made = Made::of(&clip, |source| source.range(..millis(5000)));
    assert_eq!(made.ids(0), [0, 1, 2, 3, 4]);
}

/// An edit that is too short for the new clock is not the same as none, which plays everything.
#[test]
fn an_edit_that_plays_nothing() {
    let video = Strip::video(10_000_000, [1_000_003; 20]).with_edits(&[[1501, 0, 0x1_0000]]);
    let other = Strip::video(44_100, [4411; 20]).with_edits(&[[1503, 0, 0x1_0000]]);
    let still = Strip::video(1000, [100; 6]).with_edits(&[[0, 0, 0x1_0000]]);
    let mut clip = Movie::new(1000, [still, video, other]).clip();
    clip.0.truncate(clip.0.len() - 300);
    let made = Made::of(&clip, |source| source.range(..));
    let short = |track| Caveat::CutShort { track };
    let left_out = Caveat::LeftOut { track: 0 };
    assert_eq!(
        made.plan.caveats(),
        [Caveat::Damaged, left_out, short(1), short(2)]
    );
}

/// A time code counts from when its packet starts, so that may not move.
#[test]
fn a_time_code_is_kept_and_named() {
    let video = Strip::video(1000, [100; 100]);
    let code = Strip::video(1000, [10_000]).with_handler(*b"tmcd");
    let clip = Movie::new(1000, [video, code]).clip();
    let made = Made::of(&clip, |source| source.range(millis(5050)..));
    assert_eq!(made.frames(1)[0].pts, 0);
    assert_eq!(made.edits(1)[0].start(), Some(5050));
    let name = String::from("tmcd");
    assert_eq!(made.plan.caveats(), [Caveat::Outdated { name }]);
    // It still starts with the first picture here.
    let made = Made::of(&clip, |source| source.range(..millis(5000)));
    assert_eq!(made.plan.caveats(), []);
}

/// Without edits, pictures before zero are shown too.
#[test]
fn a_track_that_starts_before_zero() {
    let early = Strip::video(30_000, [3000; 30]).shifted([-1530; 30]);
    let clip = Movie::new(1000, [early, Strip::video(30_000, [3000; 30])]).clip();
    let made = Made::of(&clip, |source| source.range(..millis(1000)));
    let starts = made.new.tracks().iter().map(|track| {
        let start = track.start.expect("it plays");
        start.ticks * 1000 / i64::from(start.clock.ticks_per_second())
    });
    assert_eq!(starts.collect::<Vec<_>>(), [0, 51]);
    let player = Player::new(&made.new, &made.bytes, 0);
    assert_eq!([0.02, 0.12].map(|time| player.on(time)), [Some(0), Some(1)]);
}

/// The track that is left out goes on for longer.
#[test]
fn the_end_is_that_of_what_is_copied() {
    let video = Strip::video(1000, [100; 10]);
    let clip = Movie::new(1000, [video, Strip::pcm(96_000)]).clip();
    for to in [millis(1500), millis(3000)] {
        let made = Made::of(&clip, |source| source.keep([0]).range(millis(500)..to));
        assert_eq!(made.plan.range(), Some(&(millis(500)..millis(1000))));
    }
}

/// How long pictures last, how much later than they are decoded they are shown, and which are keyframes.
/// Some last no time at all, and some are shown before zero.
pub(crate) fn pictures() -> impl Strategy<Value = Strip> {
    let clocks = prop_oneof![Just(30_000_u32), Just(12_800), Just(1000), Just(90_000)];
    let lengths = prop_oneof![1 => Just(0), 9 => 1..120_u32];
    let pictures = vec((lengths, 0..3_u32, any::<bool>()), 3..40);
    let late = prop_oneof![Just(0), Just(200), -400..400_i64];
    (clocks, pictures, late).prop_map(|(clock, pictures, late)| {
        let tick = clock / 1000;
        let durations = pictures.iter().map(|&(length, ..)| length * tick);
        // Each is shown when a picture near it is decoded, or somewhat later or earlier.
        let mut order: Vec<_> = (0..pictures.len()).collect();
        for (place, &(_, by, _)) in pictures.iter().enumerate() {
            let other = (place + by as usize).min(pictures.len() - 1);
            order.swap(place, other);
        }
        let mut starts = vec![0_i64];
        for duration in durations.clone() {
            starts.push(starts[starts.len() - 1] + i64::from(duration));
        }
        let shifts = (0..pictures.len()).map(|place| {
            let shift = starts[order[place]] + late * i64::from(tick) - starts[place];
            i32::try_from(shift).expect("small")
        });
        let shifts: Vec<_> = shifts.collect();
        let keys = pictures.iter().enumerate();
        let keys = keys.filter(|(place, picture)| *place == 0 || picture.2);
        let keys: Vec<_> = keys.map(|(place, _)| place).collect();
        Strip::video(clock, durations)
            .shifted(shifts)
            .with_keys(&keys)
    })
}

/// Edits on a clock of milliseconds, for a track with this one.
fn edits() -> impl Strategy<Value = Vec<(u32, u32, u8)>> {
    vec((1..900_u32, 0..1500_u32, 0..12_u8), 0..4)
}

fn with_edits(strip: Strip, edits: &[(u32, u32, u8)]) -> Strip {
    let tick = strip.clock / 1000;
    let edits = edits.iter().map(|&(length, start, kind)| match kind {
        0..3 => [length, u32::MAX, 0x1_0000],
        3..6 => [length, start * tick, 0],
        6 => [length, start * tick, 0x1_8000],
        _ => [length, start * tick, 0x1_0000],
    });
    let edits: Vec<_> = edits.collect();
    strip.with_edits(&edits)
}

impl Made {
    /// When the new file starts on the source's timeline, and how long it is, in seconds.
    fn time(&self) -> (f64, f64) {
        let Some(range) = self.plan.range() else {
            return (0.0, 4.0);
        };
        let starts = self.source.tracks().iter().filter_map(|track| track.start);
        let start =
            starts.map(|start| float(start.ticks) / f64::from(start.clock.ticks_per_second()));
        let start = start.fold(f64::INFINITY, f64::min) + range.start.as_secs_f64();
        (start, range.end.saturating_sub(range.start).as_secs_f64())
    }

    /// Checks that a track plays what it does in the source at any time, and nothing after the end. `file` is
    /// the source, filled up to its full length.
    fn plays_like_the_source(
        &self,
        file: &[u8],
        index: u32,
        clock: u32,
    ) -> Result<(), TestCaseError> {
        let (start, length) = self.time();
        let source = Player::new(&self.source, file, index);
        let there = whole_frames(&self.source, self.source.size(), index);
        let new = self
            .place(index)
            .map(|place| Player::new(&self.new, &self.bytes, place));
        // A whole copy ends with the last picture that is there, not with the first that is missing.
        let end = new.as_ref().and_then(Player::end_without_edits);
        let end = end.filter(|_| {
            self.plan
                .caveats()
                .contains(&Caveat::CutShort { track: index })
        });
        let end = end.unwrap_or(f64::INFINITY);
        // Each track is cut at a tick of its own clock.
        let near = 2.0 / f64::from(clock) + 1e-6;
        for step in 0..400 {
            let time = f64::from(step) * (length + 0.1) / 400.0;
            if time >= end {
                break;
            }
            let on = |time| {
                if time < length {
                    source.on(start + time)
                } else {
                    None
                }
            };
            let expected = on(time);
            let is_sure = is_steady(on, (time - near).max(0.0), time + near);
            if is_sure && expected.is_none_or(|id| (id as usize) < there) {
                let shown = new.as_ref().and_then(|new| new.on(time));
                prop_assert_eq!(shown, expected, "track {} at {} s", index, time);
            }
        }
        Ok(())
    }

    /// Checks what is said to be hidden of a track with pictures, and that it does not start within one.
    fn hides_what_it_says(&self, index: u32) -> Result<(), TestCaseError> {
        let Some(place) = self.place(index) else {
            return Ok(());
        };
        let Stored::Mp4(stored) = self.new.stored() else {
            panic!("it is MP4");
        };
        let clock = f64::from(
            stored.tracks[place as usize]
                .timing
                .clock
                .ticks_per_second(),
        );
        let edits = self.edits(place);
        let mut frames = self.frames(place);
        frames.sort_by_key(|frame| (frame.pts, frame.id));
        let nexts = frames.iter().skip(1).map(|next| float(next.pts));
        let nexts: Vec<_> = nexts.chain([f64::INFINITY]).collect();
        // Which times are shown, in ticks. A still picture is one at that time.
        let shown = edits.iter().filter_map(|edit| {
            let start = float(edit.start()?);
            let length = match edit {
                Edit::Hold { .. } => 0.5,
                Edit::Scaled { length, rate, .. } => {
                    let length = length.map_or(f64::INFINITY, seconds);
                    length * clock * f64::from(*rate) / 65_536.0
                }
                _ => edit.length().map_or(f64::INFINITY, seconds) * clock,
            };
            Some((start, start + length))
        });
        let shown: Vec<_> = shown.collect();
        // Those that are shown for a tick or less may be counted or not.
        let (mut least, mut most) = (0, 0);
        for (frame, next) in frames.iter().zip(nexts) {
            let start = float(frame.pts);
            let bytes = 20 + u64::from(frame.id) % 7;
            let on = shown
                .iter()
                .map(|&(from, to)| to.min(next) - from.max(start));
            let on = on.fold(f64::NEG_INFINITY, f64::max);
            let is_still = edits.iter().any(
                |edit| matches!(edit, Edit::Hold { at, .. } if (start..next).contains(&float(*at))),
            );
            least += if on < -1.0 && !is_still { bytes } else { 0 };
            most += if on < 1.0 && !is_still { bytes } else { 0 };
        }
        let hidden = self
            .plan
            .hidden()
            .iter()
            .find(|hidden| hidden.track == index);
        let bytes = hidden.map_or(0, |hidden| hidden.bytes);
        prop_assert!(
            (least..=most).contains(&bytes),
            "{} to {}: {:?}",
            least,
            most,
            hidden
        );

        let first = shown.first().map_or(0.0, |&(from, _)| from);
        let on = frames
            .iter()
            .rev()
            .map(|frame| float(frame.pts))
            .find(|&on| on <= first);
        if let Some(on) = on.filter(|&on| on < first) {
            let is_needed = shown.iter().any(|&(from, to)| from < first && to > on);
            prop_assert!(
                is_needed,
                "it starts at {} in the picture from {}",
                first,
                on
            );
        }
        Ok(())
    }

    /// Where a track of the source is in the new file.
    pub(crate) fn place(&self, index: u32) -> Option<u32> {
        let place = self
            .plan
            .tracks()
            .iter()
            .position(|&track| track == index)?;
        Some(u32::try_from(place).expect("few"))
    }
}

/// Part of a file, or all of it.
pub(crate) fn select(source: &Source, from: Option<u64>, length: Option<u64>) -> Selection<'_> {
    match (from, length) {
        (None, _) => source.range(..),
        (Some(from), None) => source.range(millis(from)..),
        (Some(from), Some(length)) => source.range(millis(from)..millis(from + length)),
    }
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// At any time the new file plays what the source does then, and nothing after its end.
    #[test]
    fn a_cut_plays_like_the_source(
        video in pictures(),
        other in prop_oneof![Just(Strip::pcm(48_000)), pictures()],
        edits in [edits(), edits()],
        is_swapped in any::<bool>(),
        from in 0..2500_u64,
        length in option::of(1..2500_u64),
    ) {
        let mut tracks = [with_edits(video, &edits[0]), with_edits(other, &edits[1])];
        if is_swapped {
            tracks.reverse();
        }
        let movie = Movie::new(1000, tracks);
        let clip = movie.clip();
        let made = match Made::try_of(&clip, |source| select(source, Some(from), length)) {
            Ok(made) => made,
            Err(ErrorKind::NothingPlays | ErrorKind::OtherSpeed(_)) => return Ok(()),
            Err(error) => panic!("{error:?}"),
        };
        for (index, track) in (0..).zip(&movie.tracks) {
            made.plays_like_the_source(&clip.0, index, track.clock)?;
            if track.clock != 48_000 {
                made.hides_what_it_says(index)?;
            }
        }
    }

    /// The same for what is left of a file that was cut off.
    #[test]
    fn what_is_left_plays_like_the_source(
        video in pictures(),
        other in prop_oneof![Just(Strip::pcm(48_000)), pictures()],
        edits in [edits(), edits()],
        missing in 1..100_usize,
        from in option::of(0..2500_u64),
        length in option::of(1..2500_u64),
    ) {
        let movie = Movie::new(1000, [with_edits(video, &edits[0]), with_edits(other, &edits[1])]);
        let whole = movie.clip();
        let content = movie.tracks.iter().flat_map(|track| &track.samples);
        let content: usize = content.map(|sample| sample.body.len()).sum();
        let left = whole.0.len() - (content * missing / 100).max(1);
        let clip = Clip(whole.0[..left].to_vec());
        let made = match Made::try_of(&clip, |source| select(source, from, length)) {
            Ok(made) => made,
            Err(
                ErrorKind::NothingPlays | ErrorKind::NoFrames | ErrorKind::OtherSpeed(_),
            ) => return Ok(()),
            Err(error) => panic!("{error:?}"),
        };
        for (index, track) in (0..).zip(&movie.tracks) {
            made.plays_like_the_source(&whole.0, index, track.clock)?;
        }
    }
}
