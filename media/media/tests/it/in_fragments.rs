//! Makes MP4 files with fragments, which are to play piece by piece in a browser.

use std::ops::Range;
use std::time::Duration;

use media::media_types::Edit;
use media::{Caveat, Container, ErrorKind, Format, Kind, Refusal, Selection, Source, Stored};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::{option, sample};

use crate::clip::{Clip, TABLES, atom};
use crate::convert::{edit, opus, vp8, with_edit};
use crate::cut::{Made, millis, pictures, select};
use crate::movie::{Movie, Player, Strip, float, is_steady, seconds, whole_frames};
use crate::plan::Folder;

/// The numbers of the samples of one track in a fragment: the first, and the one after the last.
type Run = (u32, Range<u32>);

impl Made {
    /// Makes a file whose fragments last at least this many milliseconds.
    #[track_caller]
    fn in_fragments(clip: &Clip, at_least: u64, select: impl Fn(&Source) -> Selection<'_>) -> Self {
        Self::try_in_fragments(clip, at_least, select).expect("it can be made")
    }

    fn try_in_fragments(
        clip: &Clip,
        at_least: u64,
        select: impl Fn(&Source) -> Selection<'_>,
    ) -> Result<Self, ErrorKind> {
        let fragments = Some(millis(at_least));
        Self::try_plan("new.mp4", clip, |source, to| {
            let plan = select(source).plan_as(Container::Mp4 { fragments })?;
            plan.named(to)
        })
    }

    fn is_in_fragments(&self) -> bool {
        matches!(
            self.new.format(),
            Format::Mp4 {
                fragmented: true,
                ..
            }
        )
    }

    /// What is in each fragment, by where its bytes are.
    fn fragments(&self) -> Vec<Vec<Run>> {
        let starts = self.places_of(*b"moof");
        let mut fragments = vec![Vec::new(); starts.len()];
        let Stored::Mp4(stored) = self.new.stored() else {
            panic!("it is MP4");
        };
        let mut next = vec![0; stored.tracks.len()];
        let all: Vec<_> = (0..)
            .map_while(|track| (track < stored.tracks.len()).then(|| self.ids(to_u32(track))))
            .collect();
        for samples in &stored.samples {
            let track = samples.track as usize;
            let packets: Vec<_> = samples.packets().collect();
            let first = packets
                .first()
                .and_then(|packet| packet.payload.ranges().next());
            let Some(first) = first else {
                continue;
            };
            let fragment = starts.partition_point(|&start| start < first.start) - 1;
            let bytes: u64 = packets
                .iter()
                .map(|packet| packet.payload.stored_len())
                .sum();
            let is_pcm = &stored.tracks[track].entries[0].codec.0 == b"sowt";
            let count = if is_pcm {
                usize::try_from(bytes / 4).expect("few")
            } else {
                packets.len()
            };
            let ids = &all[track][next[track]..][..count];
            next[track] += count;
            let run = ids[0]..ids[count - 1] + 1;
            fragments[fragment].push((samples.track, run));
        }
        fragments
    }

    /// Where the outermost atoms of this name are.
    fn places_of(&self, name: [u8; 4]) -> Vec<u64> {
        let mut places = Vec::new();
        let mut at = 0;
        while let Some(head) = self.bytes.get(at..at + 8) {
            let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
            if head[4..] == name {
                places.push(at as u64);
            }
            at += size as usize;
        }
        assert_eq!(at, self.bytes.len());
        places
    }

    /// Checks that a track plays what it does in the source at any time that was asked for, and nothing after the
    /// end. `range` is where it was to start, and how long it was to be, in milliseconds.
    fn shows_what_was_asked(
        &self,
        file: &[u8],
        index: u32,
        range: Option<(u64, Option<u64>)>,
    ) -> Result<(), TestCaseError> {
        let Some(place) = self.place(index) else {
            return Ok(());
        };
        let starts = self.source.tracks().iter().filter_map(|track| track.start);
        let starts = starts.map(|at| float(at.ticks) / f64::from(at.clock.ticks_per_second()));
        let start = starts.fold(f64::INFINITY, f64::min);
        let from = start + float(range.map_or(0, |(from, _)| from)) / 1000.0;
        let length = range.and_then(|(_, length)| length);
        let to = length.map_or(f64::INFINITY, |length| from + float(length) / 1000.0);

        let (mut before, mut after) = (0.0, 0.0);
        let (mut is_late, mut is_early) = (false, false);
        for caveat in self.plan.caveats() {
            match caveat {
                Caveat::Wider {
                    before: one,
                    after: other,
                } => {
                    (before, after) = (one.as_secs_f64(), other.as_secs_f64());
                }
                Caveat::StartsLate { track, .. } => is_late |= *track == index,
                Caveat::StartsEarly { track, .. } => is_early |= *track == index,
                Caveat::NoKeyframe { track } if *track == index => return Ok(()),
                _ => {}
            }
        }
        let is_video = |track: &u32| self.source.tracks()[*track as usize].kind == Kind::Video;
        let lead = self
            .source
            .tracks()
            .iter()
            .map(|track| track.index)
            .find(is_video);
        let slack = self.tick(lead.unwrap_or(0)) / 2.0 + 0.0011;
        // When the new file starts on the source's timeline, and how sure that is.
        let (origin, doubt) = match self.plan.range() {
            // It says nothing of what comes before the source starts.
            Some(range) if range.start.is_zero() => (from - before, slack),
            Some(range) => (start + range.start.as_secs_f64(), 0.0),
            None => ((from - before).min(0.0), 0.0),
        };
        let is_near = range.is_none() || (origin - (from - before)).abs() < slack;
        prop_assert!(is_near, "it starts at {} s, from {}", origin, from);

        let is_sound = self.source.tracks()[index as usize].kind == Kind::Audio;
        let may_show_more = !is_sound && (is_early || before + after > 0.0);
        let source = Player::new(&self.source, file, index);
        let new = Player::new(&self.new, &self.bytes, place);
        // A cut is made at a tick of the first pictures, and at one of them if any is close. What is on then
        // starts at a tick of its own track.
        let near = 0.0031 + self.tick(index) + doubt;
        let (from, sure_to, to) = (from.max(origin), to - slack, to + slack);
        for step in 0..600 {
            let time = from + f64::from(step) * 0.0073;
            let around = [time - near, time, time + near];
            let expected = source.on(time);
            let is_sure = is_steady(|time| source.on(time), around[0], around[2]);
            let shown = new.on(time - origin);
            if around[0] > to + after {
                prop_assert_eq!(
                    shown,
                    None,
                    "track {} at {} s, which is after the end",
                    index,
                    time
                );
            }
            is_late &= shown.is_none();
            if around[0] < from || around[2] > sure_to || !is_sure || is_late {
                continue;
            }
            if expected.is_some() || !may_show_more {
                prop_assert_eq!(
                    shown,
                    expected,
                    "track {} at {} s, from {}",
                    index,
                    time,
                    origin
                );
            }
        }
        Ok(())
    }

    /// How many seconds a tick of a track of the source lasts.
    fn tick(&self, index: u32) -> f64 {
        let Stored::Mp4(stored) = self.source.stored() else {
            panic!("it is MP4");
        };
        let clock = stored.tracks[index as usize].timing.clock;
        1.0 / f64::from(clock.ticks_per_second())
    }

    /// Checks that each picture of a track is on for some time, if that is so in the source.
    fn shows_each_picture(&self, index: u32) -> Result<(), TestCaseError> {
        let is_video = self.source.tracks()[index as usize].kind == Kind::Video;
        let Some(place) = self.place(index).filter(|_| is_video) else {
            return Ok(());
        };
        let mut starts: Vec<_> = self.frames(place).iter().map(|frame| frame.pts).collect();
        starts.sort_unstable();
        let is_apart = starts.is_sorted_by(|one, next| one < next);
        prop_assert!(is_apart, "track {} has two at once: {:?}", index, starts);
        let last = starts[starts.len() - 1];
        if let Some(&Edit::Play {
            start,
            length: Some(length),
        }) = self.edits(place).last()
        {
            let end = float(start) + seconds(length) / self.tick(index);
            let is_seen = float(last) < end - 1e-6;
            prop_assert!(is_seen, "track {}: {} is not before {}", index, last, end);
        }
        Ok(())
    }

    /// Checks that all pictures of a track are shown and can be decoded.
    fn hides_no_pictures(&self, index: u32) -> Result<(), TestCaseError> {
        let is_video = self.source.tracks()[index as usize].kind == Kind::Video;
        let Some(place) = self.place(index).filter(|_| is_video) else {
            return Ok(());
        };
        let frames = self.frames(place);
        prop_assert!(frames.is_sorted_by(|one, next| one.id < next.id && one.dts <= next.dts));
        prop_assert!(frames[0].is_key);
        let starts = frames.iter().map(|frame| frame.pts);
        let (first, last) = (starts.clone().min(), starts.max());
        let edits = self.edits(place);
        let plays = match edits[..] {
            [] => 0..i64::MAX,
            [Edit::Play { start, length }] | [Edit::Empty(_), Edit::Play { start, length }] => {
                let Stored::Mp4(stored) = self.new.stored() else {
                    panic!("it is MP4");
                };
                let clock = stored.tracks[place as usize].timing.clock;
                let ticks =
                    length.map(|length| seconds(length) * f64::from(clock.ticks_per_second()));
                let end = ticks.map(|ticks| format!("{:.0}", ticks + float(start)));
                start..end.map_or(i64::MAX, |end| end.parse().expect("whole"))
            }
            _ => panic!("{edits:?}"),
        };
        // A track that starts late does so without an edit.
        prop_assert!(
            first >= Some(plays.start),
            "{:?} is before {:?}",
            first,
            plays
        );
        prop_assert!(last <= Some(plays.end), "{:?} is after {:?}", last, plays);
        Ok(())
    }

    /// Checks that fragments start with keyframes of the first pictures, and are as long as was asked for and no
    /// longer than they have to be.
    fn starts_fragments_right(&self, at_least: u64) -> Result<(), TestCaseError> {
        let is_video = |track: &u32| self.source.tracks()[*track as usize].kind == Kind::Video;
        let Some(lead) = self.plan.tracks().iter().position(is_video) else {
            return Ok(());
        };
        let lead = to_u32(lead);
        let Stored::Mp4(stored) = self.new.stored() else {
            panic!("it is MP4");
        };
        let clock = f64::from(stored.tracks[lead as usize].timing.clock.ticks_per_second());
        let at_least = float(at_least) / 1000.0;
        let frames = self.frames(lead);
        let runs = self.fragments().into_iter().map(|runs| {
            let run = runs.into_iter().find(|&(track, _)| track == lead)?;
            Some(run.1)
        });
        let of_run = |run: &Range<u32>| -> Vec<_> {
            let frames = frames.iter().filter(|frame| run.contains(&frame.id));
            frames
                .map(|frame| (float(frame.dts) / clock, frame.is_key))
                .collect()
        };
        let runs: Vec<_> = runs.map(|run| run.as_ref().map(of_run)).collect();
        for run in runs.iter().flatten() {
            let mut keys = run
                .iter()
                .filter(|(time, is_key)| *is_key && *time > run[0].0);
            // Times are compared to the nanosecond.
            let is_long = keys.any(|(time, _)| time - run[0].0 > at_least + 1e-6);
            prop_assert!(
                !is_long,
                "one that is longer than {} s: {:?}",
                at_least,
                run
            );
            prop_assert!(run[0].1, "one starts with a picture that is not a keyframe");
        }
        for three in runs.windows(3) {
            if let [Some(_), Some(one), Some(next)] = three {
                let lasts = next[0].0 - one[0].0;
                prop_assert!(
                    lasts > 0.0 && lasts > at_least - 1e-6,
                    "one lasts {} s",
                    lasts
                );
            }
        }
        Ok(())
    }

    fn on(&self, track: u32, times: impl IntoIterator<Item = f64>) -> Vec<Option<u32>> {
        let player = Player::new(&self.new, &self.bytes, track);
        times.into_iter().map(|time| player.on(time)).collect()
    }
}

fn to_u32(number: usize) -> u32 {
    u32::try_from(number).expect("small")
}

/// The places of this many pictures.
fn all(pictures: usize) -> Vec<usize> {
    (0..pictures).collect()
}

const fn wider(before: u64, after: u64) -> Caveat {
    Caveat::Wider {
        before: Duration::from_millis(before),
        after: Duration::from_millis(after),
    }
}

/// Pictures of 100 ms, of which each fifth is a keyframe, and sound in packets of 10 ms.
fn film(pictures: usize, sound: u32) -> Movie {
    let video = Strip::video(1000, vec![100; pictures]);
    Movie::new(1000, [video, opus(sound)])
}

/// A fragment for each keyframe, or as many as it takes for one to be long enough. What is left of the sound is
/// divided on its own once the pictures are over.
#[test]
fn fragments_start_with_keyframes() {
    let clip = film(20, 200).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(..));
    assert!(made.is_in_fragments());
    assert_eq!(made.plan.caveats(), []);
    let run = |first: u32| vec![(0, first..first + 5), (1, first * 10..first * 10 + 50)];
    assert_eq!(made.fragments(), [run(0), run(5), run(10), run(15)]);

    // The last lasts 1 s, and gets no piece of sound after it.
    let made = Made::in_fragments(&clip, 700, |source| source.range(..));
    let expected = [
        vec![(0, 0..10), (1, 0..100)],
        vec![(0, 10..20), (1, 100..200)],
    ];
    assert_eq!(made.fragments(), expected);

    let clip = film(20, 500).clip();
    let made = Made::in_fragments(&clip, 700, |source| source.range(..));
    let expected = [
        vec![(0, 0..10), (1, 0..100)],
        vec![(0, 10..20), (1, 100..260)],
        vec![(1, 260..330)],
        vec![(1, 330..400)],
        vec![(1, 400..470)],
        vec![(1, 470..500)],
    ];
    assert_eq!(made.fragments(), expected);
}

#[test]
fn the_final_video_decode_time_includes_the_exact_empty_edit() {
    let video = Strip::video(30, [1; 2]).with_edits(&[[2, u32::MAX, 1 << 16], [2, 0, 1 << 16]]);
    let clip = Movie::new(30, [video, opus(111)]).clip();
    let made = Made::in_fragments(&clip, 1000, |source| source.range(..));

    // The final picture decodes at 2/30 + 1/30 = 0.1 s. The final
    // audio packet at 1.1 s starts a new fragment exactly one second later.
    assert_eq!(
        made.fragments(),
        [vec![(0, 0..2), (1, 0..110)], vec![(1, 110..111)]]
    );
}

#[test]
fn sound_alone_is_divided_by_time() {
    let clip = film(20, 200).clip();
    let made = Made::in_fragments(&clip, 500, |source| source.only(Kind::Audio));
    let runs = [0..50, 50..100, 100..150, 150..200];
    assert_eq!(made.fragments(), runs.map(|run| vec![(0, run)]));
    // There is no keyframe to start one with, so each second does.
    let made = Made::in_fragments(&clip, 0, |source| source.only(Kind::Audio));
    let runs = [0..100, 100..200];
    assert_eq!(made.fragments(), runs.map(|run| vec![(0, run)]));

    // Once the pictures are over, which the first 100 packets are with.
    let clip = film(10, 350).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(..));
    let expected = [
        vec![(0, 0..5), (1, 0..50)],
        vec![(0, 5..10), (1, 50..190)],
        vec![(1, 190..290)],
        vec![(1, 290..350)],
    ];
    assert_eq!(made.fragments(), expected);
}

/// Browsers throw away what is not to be shown, so none of it may be hidden.
#[test]
fn a_cut_starts_with_the_keyframe_before() {
    let video = Strip::video(1000, [100; 20]);
    let clip = Movie::new(1000, [video, Strip::pcm(96_000)]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(700)..millis(1200)));
    assert_eq!(made.plan.caveats(), [wider(200, 0)]);
    assert_eq!(made.plan.range(), Some(&(millis(500)..millis(1200))));
    assert_eq!(made.plan.hidden(), []);
    let expected = [
        vec![(0, 5..10), (1, 24_000..48_000)],
        vec![(0, 10..12), (1, 48_000..57_600)],
    ];
    assert_eq!(made.fragments(), expected);
    let shown = made.on(0, [0.0, 0.25, 0.65, 0.75]);
    assert_eq!(shown, [Some(5), Some(7), Some(11), None]);
    assert_eq!(made.on(1, [0.0, 0.2]), [Some(24_000), Some(33_600)]);

    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(500)..millis(1200)));
    assert_eq!(made.plan.caveats(), []);
}

/// A slide that is on for minutes need not be there from its start.
#[test]
fn a_keyframe_that_is_still_on_starts_with_the_cut() {
    let video = Strip::video(1000, [5000, 1000, 1000]);
    let clip = Movie::new(1000, [video]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(3000)..millis(5500)));
    assert_eq!(made.plan.caveats(), []);
    assert_eq!(
        made.on(0, [0.0, 1.9, 2.1, 2.6]),
        [Some(0), Some(0), Some(1), None]
    );
}

/// The second picture is decoded before two others that are shown first. It is there for them, so it is shown.
#[test]
fn a_cut_ends_with_the_last_picture_that_is_needed() {
    let video = Strip::video(1000, [100; 5]).shifted([100, 300, 0, 0, 100]);
    let video = video.with_edits(&[[500, 100, 0x1_0000]]);
    let clip = Movie::new(1000, [video, opus(50)]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(..millis(200)));
    assert_eq!(made.plan.caveats(), [wider(0, 200)]);
    assert_eq!(made.plan.range(), Some(&(millis(0)..millis(400))));
    assert_eq!(made.fragments(), [[(0, 0..4), (1, 0..40)]]);
    let shown = made.on(0, [0.0, 0.1, 0.2, 0.3, 0.4]);
    assert_eq!(shown, [Some(0), Some(2), Some(3), Some(1), None]);
}

/// Pictures that are stored after a keyframe and shown before it may need the ones before.
#[test]
fn pictures_that_can_not_be_decoded_are_left_out() {
    let video = Strip::video(1000, [100; 6]).with_keys(&[0, 2]);
    let video = video.shifted([200, 200, 400, 100, 100, 200]);
    let video = video.with_edits(&[[600, 200, 0x1_0000]]);
    let clip = Movie::new(1000, [video]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(400)..));
    assert_eq!(made.plan.caveats(), []);
    assert_eq!(made.ids(0), [2, 5]);
    assert_eq!(made.on(0, [0.0, 0.1, 0.2]), [Some(2), Some(5), None]);
    // What was between them is still between them.
    let frames = made.frames(0);
    assert_eq!(frames[1].dts - frames[0].dts, 300);

    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(300)..));
    assert_eq!(made.plan.caveats(), [wider(300, 0)]);
    assert_eq!(made.ids(0), [0, 1, 2, 3, 4, 5]);
}

/// Then the whole file starts earlier than its source does, and what counts from there is wrong.
#[test]
fn a_whole_file_with_pictures_that_are_hidden() {
    let video = Strip::video(1000, [100; 20]).with_edits(&[[800, 700, 0x1_0000]]);
    let mut movie = Movie::new(1000, [video, opus(100)]);
    let made = Made::in_fragments(&movie.clip(), 0, |source| source.range(..));
    assert_eq!(made.plan.caveats(), [wider(200, 0)]);
    assert_eq!(made.plan.range(), None);
    let shown = made.on(0, [0.0, 0.25, 0.95, 1.05]);
    assert_eq!(shown, [Some(5), Some(7), Some(14), None]);
    assert_eq!(made.on(1, [0.1, 0.205]), [None, Some(0)]);

    movie.extra = atom(*b"udta", &atom(*b"chpl", &[0; 9]));
    let code = Strip::video(1000, [2000]).with_handler(*b"tmcd");
    movie.tracks.push(code);
    let made = Made::in_fragments(&movie.clip(), 0, |source| source.range(..));
    let outdated = ["chpl", "tmcd"].map(|name| Caveat::Outdated { name: name.into() });
    assert_eq!(made.plan.caveats()[1..], outdated);
}

/// A fragment says when it is on, and has no way to say that something is on twice, or stands still.
#[test]
fn edits_that_fragments_can_not_have() {
    let refused = [
        [[300, 0, 0x1_0000], [300, 500, 0x1_0000]],
        [[300, 0, 0], [300, 500, 0]],
        [[300, u32::MAX, 0x1_0000], [300, 0, 0x2_0000]],
    ];
    for edits in refused {
        let clip = Movie::new(1000, [Strip::video(1000, [100; 20]).with_edits(&edits)]).clip();
        let kind = Made::try_in_fragments(&clip, 0, |source| source.range(..)).err();
        let Some(ErrorKind::Refused { track, reason }) = kind else {
            panic!("{edits:?}: {kind:?}");
        };
        assert_eq!((track, reason), (Some(0), Refusal::Edits));
    }
}

#[test]
fn a_track_that_starts_late() {
    let video = Strip::video(1000, [100; 10]);
    let video = video.with_edits(&[[300, u32::MAX, 0x1_0000], [1000, 0, 0x1_0000]]);
    let clip = Movie::new(1000, [video, opus(130)]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(..));
    assert_eq!(made.plan.caveats(), []);
    assert_eq!(made.on(0, [0.25, 0.35, 1.25]), [None, Some(0), Some(9)]);
    assert_eq!(made.on(1, [0.005]), [Some(0)]);
}

/// A decoder needs 80 ms of Opus to settle, which is not heard. It stays with what is.
#[test]
fn sound_that_needs_a_run_up() {
    let video = Strip::video(1000, [100; 20]).with_keys(&(0..20).collect::<Vec<_>>());
    let clip = Movie::new(1000, [video, opus(200)]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(1000)..millis(1300)));
    assert_eq!(made.plan.caveats(), []);
    let expected = [
        vec![(0, 10..11), (1, 92..110)],
        vec![(0, 11..12), (1, 110..120)],
        vec![(0, 12..13), (1, 120..130)],
    ];
    assert_eq!(made.fragments(), expected);
    assert_eq!(made.on(1, [0.005]), [Some(100)]);
    let hidden = made.plan.hidden();
    assert_eq!((hidden[0].track, hidden[0].before), (1, millis(80)));
}

/// Fragments go by the first. The other one starts with a keyframe of its own.
#[test]
fn a_second_track_of_pictures() {
    let other = Strip::video(1000, [100; 20]).with_keys(&[0, 7, 14]);
    let clip = Movie::new(1000, [Strip::video(1000, [100; 20]), other]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(500)..millis(1500)));
    let by = millis(200);
    assert_eq!(made.plan.caveats(), [Caveat::StartsLate { track: 1, by }]);
    let expected = [vec![(0, 5..10), (1, 7..10)], vec![(0, 10..15), (1, 10..15)]];
    assert_eq!(made.fragments(), expected);
}

/// The first track decides when the file starts, so the other can't start earlier to have a keyframe.
#[test]
fn a_second_track_without_a_keyframe_at_the_start() {
    let first = Strip::video(1000, [100; 5]);
    let other = Strip::video(1000, [100; 3]).shifted([200, 0, 100]);
    let other = other.with_edits(&[[250, 150, 0x1_0000]]);
    let clip = Movie::new(1000, [first, other]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(..));
    assert_eq!(made.plan.caveats(), [Caveat::NoKeyframe { track: 1 }]);
    assert_eq!(made.ids(1), [0, 2]);
    assert_eq!(made.on(1, [0.03, 0.1, 0.2]), [None, Some(0), Some(2)]);
}

/// Nothing says where it can be decoded from, so all of it is taken.
#[test]
fn pictures_without_any_keyframe() {
    let clip = Movie::new(1000, [Strip::video(1000, [100; 5]).with_keys(&[])]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(200)..));
    let expected = [wider(200, 0), Caveat::NoKeyframe { track: 0 }];
    assert_eq!(made.plan.caveats(), expected);
    assert_eq!(made.fragments(), [[(0, 0..5)]]);
}

/// The other clock has no tick where the first pictures start. The nearest is that of a picture that is not on yet.
#[test]
fn a_second_track_on_a_slower_clock() {
    let first = Strip::video(1000, [39; 20]).with_keys(&all(20));
    let other = Strip::video(25, [1; 20]).with_keys(&all(20));
    let clip = Movie::new(1000, [first, other]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(39)..millis(400)));
    assert_eq!(made.plan.caveats(), []);
    assert!(made.plan.hidden().iter().all(|hidden| hidden.bytes == 0));
    let starts: Vec<_> = made.frames(1).iter().map(|frame| frame.pts).collect();
    assert_eq!(starts, (0..10).collect::<Vec<_>>());

    // Here it is the end of the track.
    let first = Strip::video(1000, [40; 10]).with_keys(&[0, 5]);
    let other = Strip::video(25, [1; 30]).with_keys(&all(30));
    let clip = Movie::new(1000, [first, other]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(1190)..));
    assert_eq!(made.ids(0), [29]);
}

/// The last picture that is taken ends where no other starts, and at no millisecond.
#[test]
fn a_late_track_that_ends_within_pictures_that_are_reordered() {
    let shifts = [512, 1024, 0, 1024, 0, 1024, 0];
    let video = Strip::video(15_360, [512; 7]).shifted(shifts);
    let video = video.with_edits(&[[40, u32::MAX, 0x1_0000], [233, 512, 0x1_0000]]);
    let clip = Movie::new(1000, [video, opus(30)]).clip();
    for to in 200..280 {
        let made = Made::in_fragments(&clip, 0, |source| source.range(..millis(to)));
        assert_eq!(made.on(0, [0.02, 0.05]), [None, Some(0)], "until {to} ms");
    }
}

/// Pictures up to there are good, and only a cut that goes on until then lacks any.
#[test]
fn a_picture_without_a_time() {
    let shifts = (0..20).map(|place| place % 2);
    let video = Strip::video(1000, [100; 20]).shifted(shifts);
    let path = [&TABLES[..], &[b"ctts"]].concat();
    let clip = Movie::new(1000, [video]).clip();
    let clip = clip.rewrite(&path, |times| {
        times[4..8].copy_from_slice(&15_u32.to_be_bytes());
    });
    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(200)..millis(400)));
    assert_eq!(made.plan.caveats(), [Caveat::Damaged, wider(200, 0)]);
    assert_eq!(made.ids(0), [0, 1, 2, 3]);
    let made = Made::in_fragments(&clip, 0, |source| source.range(..));
    let short = Caveat::CutShort { track: 0 };
    assert_eq!(made.plan.caveats(), [Caveat::Damaged, short]);
    assert_eq!(made.ids(0), (0..15).collect::<Vec<_>>());
}

/// The edit ends when the last picture starts, which lasts no time.
#[test]
fn a_last_picture_that_is_not_shown() {
    let video = Strip::video(1000, [100, 100, 100, 100, 0]);
    let made = |video| {
        let clip = Movie::new(1000, [video]).clip();
        Made::in_fragments(&clip, 0, |source| source.range(..))
    };
    let edited = made(video.clone().with_edits(&[[400, 0, 0x1_0000]]));
    assert_eq!(edited.ids(0), [0, 1, 2, 3]);
    assert_eq!(edited.plan.hidden(), []);
    // Without an edit nothing says that it is not to be seen.
    assert_eq!(made(video).ids(0), [0, 1, 2, 3, 4]);
}

/// The pictures go on for longer than was asked for, and the sound with them does not.
#[test]
fn sound_that_is_missing_where_pictures_are_still_needed() {
    let video = Strip::video(1000, [50, 50, 900]).shifted([0, 100, -50]);
    let mut clip = Movie::new(1000, [video, opus(100)]).clip();
    clip.0.truncate(clip.0.len() - 900);
    let made = Made::in_fragments(&clip, 0, |source| source.range(..millis(80)));
    let short = Caveat::CutShort { track: 1 };
    assert_eq!(made.plan.caveats(), [Caveat::Damaged, wider(0, 870), short]);
    assert!(made.ids(1).len() < 100);
}

#[test]
fn what_is_left_of_a_file() {
    let mut clip = film(10, 100).clip();
    clip.0.truncate(clip.0.len() - 900);
    let made = Made::in_fragments(&clip, 0, |source| source.range(..));
    let short = [0, 1].map(|track| Caveat::CutShort { track });
    assert_eq!(
        made.plan.caveats(),
        [&[Caveat::Damaged][..], &short].concat()
    );
    for track in [0, 1] {
        let there = whole_frames(&made.source, made.source.size(), track);
        assert_eq!(made.ids(track).len(), there);
    }
}

/// Matroska has no fragments, but a file that has them can become one with others.
#[test]
fn sources_of_every_kind() {
    let count = |made: &Made| made.fragments().len();
    let clip = Clip::load("talk.mkv");
    let made = Made::in_fragments(&clip, 0, |source| source.range(..));
    assert!(made.is_in_fragments());
    let plain = Made::of(&clip, |source| source.range(..));
    for track in 0..plain.new.tracks().len() {
        assert_eq!(made.ids(to_u32(track)), plain.ids(to_u32(track)));
    }
    assert!(count(&made) >= 1);

    let clip = Clip::load("talk.frag.mp4");
    let made = Made::in_fragments(&clip, 0, |source| source.range(..));
    let coarse = Made::in_fragments(&clip, 60_000, |source| source.range(..));
    assert!(count(&made) > 1);
    assert_eq!(count(&coarse), 1);
    let plain = Made::of(&clip, |source| source.range(..));
    assert!(!plain.is_in_fragments());
}

/// The kind of file can be asked for by itself, and its name is then taken as it is.
#[test]
fn plans_without_a_name() {
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let container = Container::Mp4 {
        fragments: Some(millis(500)),
    };
    let plan = source.plan_as(container).expect("planned");
    assert_eq!(plan.tracks(), [0, 1]);
    let text = plan.to_string();
    assert!(text.contains("MP4, fragmented"), "{text}");

    let taken = plan.clone().named(folder.path("talk.mp4"));
    assert!(matches!(
        taken.map_err(|error| error.kind),
        Err(ErrorKind::Exists)
    ));
    let to = folder.path("live.part");
    let plan = plan.named(&to).expect("the name is free");
    plan.run().expect("written");
    let new = media::open(&to).expect("it opens");
    assert_eq!(new.to_string(), plan.result().to_string());

    // The same is had by the name alone.
    let as_named = source.plan(folder.path("new.mp4")).expect("planned");
    let without = source
        .plan_as(Container::Mp4 { fragments: None })
        .expect("planned");
    assert_eq!(without.result().tracks(), as_named.result().tracks());
    assert_eq!(without.result().size(), as_named.result().size());
    let other = source
        .plan_as(Container::QuickTime)
        .map_err(|error| error.kind);
    assert!(matches!(
        other,
        Err(ErrorKind::OtherFormat(Format::Mp4 { .. }))
    ));
}

/// Pictures on clocks that may have a tick for each, reordered as codecs do: none is on before a keyframe that
/// is stored before it.
fn slow() -> impl Strategy<Value = Strip> {
    let clocks = [
        (24, 1),
        (25, 1),
        (30, 1),
        (600, 20),
        (1000, 7),
        (90_000, 3003),
    ];
    let pictures = vec((1..5_u32, 0..3_usize, any::<bool>()), 1..40);
    (sample::select(clocks.to_vec()), pictures).prop_map(|((clock, tick), pictures)| {
        let durations = pictures.iter().map(|&(length, ..)| length * tick);
        let mut order: Vec<_> = (0..pictures.len()).collect();
        for (place, &(_, by, _)) in pictures.iter().enumerate() {
            order.swap(place, (place + by).min(pictures.len() - 1));
        }
        let mut starts = vec![0_u32];
        for duration in durations.clone() {
            starts.push(starts[starts.len() - 1] + duration);
        }
        let shown: Vec<_> = order.iter().map(|&place| starts[place]).collect();
        let shifts = shown.iter().zip(&starts);
        let shifts = shifts.map(|(shown, stored)| shown.cast_signed() - stored.cast_signed());
        let is_key = |&place: &usize| {
            let is_last = shown[..place].iter().all(|before| *before < shown[place]);
            place == 0 || pictures[place].2 && is_last
        };
        let keys: Vec<_> = (0..pictures.len()).filter(is_key).collect();
        Strip::video(clock, durations)
            .shifted(shifts)
            .with_keys(&keys)
    })
}

/// The same as [`with_edit`] for a clock that need not count milliseconds.
fn with_slow_edit(strip: Strip, edit: Option<(u32, u32, u32)>) -> Strip {
    let Some((wait, start, length)) = edit else {
        return strip;
    };
    let start = start * strip.clock / 1000;
    let edits = [[wait, u32::MAX, 0x1_0000], [length, start, 0x1_0000]];
    strip.with_edits(if wait == 0 { &edits[1..] } else { &edits })
}

/// The check above has to see sound that is on for less time than the cut is unsure by.
#[test]
fn sound_that_is_on_for_a_moment() {
    let video = Strip::video(25, [1, 2]).with_keys(&[0]);
    let sound = opus(1).with_edits(&[[311, u32::MAX, 0x1_0000], [3, 0, 0x1_0000]]);
    let clip = Movie::new(1000, [video, sound]).clip();
    let made = Made::in_fragments(&clip, 0, |source| source.range(millis(60)..));
    assert_eq!(made.on(1, [0.310, 0.312, 0.315]), [None, Some(0), None]);
    made.shows_what_was_asked(&clip.0, 1, Some((60, None)))
        .expect("it plays like the source");
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// At any time that was asked for it plays what the source does then. All pictures in it are shown, the first
    /// of each track is a keyframe, and so is the first of each fragment.
    #[test]
    fn it_plays_like_the_source(
        video in pictures(),
        other in prop_oneof![Just(Strip::pcm(48_000)), (1..200_u32).prop_map(opus), pictures().prop_map(vp8)],
        edits in [edit(), edit()],
        is_swapped in any::<bool>(),
        range in option::of((0..2500_u64, option::of(1..2500_u64))),
        at_least in prop_oneof![Just(0), 1..1500_u64],
    ) {
        let mut tracks = [with_edit(vp8(video), edits[0]), with_edit(other, edits[1])];
        if is_swapped {
            tracks.reverse();
        }
        let clip = Movie::new(1000, tracks).clip();
        let made = match Made::try_in_fragments(&clip, at_least, |source| match range {
            None => source.range(..),
            Some((from, length)) => select(source, Some(from), length),
        }) {
            Ok(made) => made,
            Err(ErrorKind::NothingPlays | ErrorKind::NothingStarts | ErrorKind::NoFrames) => return Ok(()),
            Err(error) => panic!("{error:?}"),
        };
        for index in 0..2 {
            made.shows_what_was_asked(&clip.0, index, range)?;
            made.hides_no_pictures(index)?;
        }
        made.starts_fragments_right(at_least)?;
    }

    /// The same for tracks whose clocks have little in common. A cut is then seldom at a tick of all.
    #[test]
    fn tracks_on_any_clock(
        tracks in vec((prop_oneof![3 => slow(), 1 => (1..200_u32).prop_map(opus)], edit()), 1..5),
        range in option::of((0..2500_u64, option::of(1..2500_u64))),
        at_least in prop_oneof![Just(0), 1..1500_u64],
    ) {
        let tracks: Vec<_> = tracks.into_iter().map(|(strip, edit)| with_slow_edit(strip, edit)).collect();
        let indices = 0..to_u32(tracks.len());
        let clip = Movie::new(1000, tracks).clip();
        let made = match Made::try_in_fragments(&clip, at_least, |source| match range {
            None => source.range(..),
            Some((from, length)) => select(source, Some(from), length),
        }) {
            Ok(made) => made,
            Err(ErrorKind::NothingPlays | ErrorKind::NothingStarts | ErrorKind::NoFrames) => return Ok(()),
            Err(error) => panic!("{error:?}"),
        };
        for index in indices {
            made.shows_what_was_asked(&clip.0, index, range)?;
            made.shows_each_picture(index)?;
            if !made.plan.caveats().contains(&Caveat::NoKeyframe { track: index }) {
                made.hides_no_pictures(index)?;
            }
        }
        made.starts_fragments_right(at_least)?;
    }
}
