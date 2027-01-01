//! Makes Matroska and `WebM` files of MP4 ones.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

use media::media_matroska::{Event, Track as MatroskaTrack};
use media::{Caveat, ErrorKind, Format, Refusal, Selection, Source, Stored};
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::{collection, option};

use crate::clip::{Clip, atom, words};
use crate::cut::{Made, millis, pictures, select};
use crate::movie::{Frame, Movie, Player, Sample, Strip, float, frames as mp4_frames, is_steady};
use crate::remux::{events, frames as matroska_frames, webm};

/// `dOps` for two channels. A decoder drops the first 312 samples.
const OPUS: &[u8] = b"\0\x02\x01\x38\0\0\xBB\x80\0\0\0";

/// How long each frame of [`opus`] lasts, in samples: they start with a zero, which means 10 ms.
const OPUS_FRAME: u32 = 480;

/// A part of a file, if not all: where it starts and how long it is, in milliseconds.
type Asked = Option<(u64, Option<u64>)>;

/// The number of a frame, its time in milliseconds, and whether it is a keyframe.
type Placed = (u32, i64, bool);

/// One frame in a new file.
#[derive(Clone)]
struct Block {
    /// The number of the sample in the source.
    id: u32,

    /// Milliseconds since the start of the file, before the delay of the codec is taken off.
    at: i64,

    lasts: Option<u64>,

    is_key: bool,

    bytes: Vec<u8>,
}

/// Without its bytes.
impl fmt::Debug for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.id, self.at)?;
        self.lasts.map_or(Ok(()), |lasts| write!(f, " for {lasts}"))
    }
}

/// Makes it a codec that is known, with keyframes only where nothing that was stored before is shown later. No
/// encoder makes others.
pub(crate) fn vp8(strip: Strip) -> Strip {
    let mut latest = i64::MIN;
    let mut dts = 0;
    let mut keys = vec![0];
    for (place, sample) in strip.samples.iter().enumerate() {
        let pts = dts + i64::from(sample.shift);
        if sample.is_key && pts > latest {
            keys.push(place);
        }
        latest = latest.max(pts);
        dts += i64::from(sample.duration);
    }
    strip.with_codec(*b"vp08", &[]).with_keys(&keys)
}

pub(crate) fn opus(count: u32) -> Strip {
    let samples = (0..count).map(|id| Sample::new(id, OPUS_FRAME, 20));
    let strip = Strip::sound(*b"Opus", 48_000, samples.collect());
    strip.with_codec(*b"Opus", &atom(*b"dOps", OPUS))
}

impl Made {
    /// When the first track of a file starts, in seconds.
    fn start_of(source: &Source) -> f64 {
        let starts = source.tracks().iter().filter_map(|track| track.start);
        let starts = starts.map(|at| float(at.ticks) / f64::from(at.clock.ticks_per_second()));
        starts.fold(f64::INFINITY, f64::min)
    }

    pub(crate) fn matroska(&self) -> &[MatroskaTrack] {
        let Stored::Matroska(stored) = self.new.stored() else {
            panic!("it is Matroska");
        };
        &stored.tracks
    }

    /// The frames that are made of a track of the source, in their order.
    fn blocks(&self, track: u32) -> Vec<Block> {
        let blocks = matroska_frames(&self.bytes).into_iter();
        let blocks = blocks.filter(|(uid, ..)| *uid == Some(u64::from(track) + 1));
        // How long each is that does not say so.
        let mut tracks = self.matroska().iter();
        let track = tracks.find(|one| one.uid == Some(u64::from(track) + 1));
        let frame = track.and_then(|track| track.timing.frame);
        let blocks = blocks.map(|(_, pts, lasts, is_key, bytes)| Block {
            id: u32::from_be_bytes(*bytes.first_chunk().expect("four bytes")),
            at: pts.expect("a time") / 1_000_000,
            lasts: lasts.or(frame).map(|lasts| lasts / 1_000_000),
            is_key,
            bytes,
        });
        blocks.collect()
    }

    fn frames_of(&self, track: u32) -> Vec<Placed> {
        let blocks = self.blocks(track).into_iter();
        blocks
            .map(|block| (block.id, block.at, block.is_key))
            .collect()
    }

    /// How much earlier the new file has each frame of a track than it is stored, in seconds.
    fn delay(&self, track: u32) -> f64 {
        let mut tracks = self.matroska().iter();
        let track = tracks.find(|one| one.uid == Some(u64::from(track) + 1));
        float(track.map_or(0, |track| track.timing.delay)) / 1e9
    }

    /// What time of the source the new file starts at, and what part of the source was asked for, in seconds.
    /// `range` is what was asked for: the start and the length in milliseconds.
    fn times(&self, range: Asked) -> (f64, Range<f64>) {
        let start = Self::start_of(&self.source);
        let start = (start * 1000.0 + 0.5).floor() / 1000.0;
        let wider = self.plan.caveats().iter().find_map(|caveat| match caveat {
            Caveat::Wider { before, .. } => Some(before.as_secs_f64()),
            _ => None,
        });
        let wider = wider.unwrap_or(0.0);
        if let Some((from, length)) = range {
            // It can start before the first thing that the source plays, which the plan's range can't say. Its
            // end is that of the track which goes on for longest.
            let from = start + float(from) / 1000.0;
            let to = length.map_or(f64::INFINITY, |length| from + float(length) / 1000.0);
            (from - wider, from..to)
        } else {
            ((start - wider).min(0.0), start..f64::INFINITY)
        }
    }

    /// Checks that each frame is one of the source with its time, and that all are there which play in what
    /// was asked for.
    fn is_like_the_source(
        &self,
        file: &[u8],
        index: u32,
        range: Asked,
    ) -> Result<(), TestCaseError> {
        let (origin, asked) = self.times(range);
        let frames: Vec<Frame> = mp4_frames(&self.source, file, index);
        let starts: BTreeMap<u32, i64> = frames.iter().map(|one| (one.id, one.pts)).collect();
        let blocks = self.blocks(index);
        let ids: Vec<_> = blocks.iter().map(|block| block.id).collect();
        prop_assert!(ids.is_sorted_by(|one, next| one < next), "{:?}", ids);

        for block in &blocks {
            let frame = &frames[block.id as usize];
            prop_assert_eq!(
                block.is_key,
                frame.is_key,
                "track {} frame {}",
                index,
                block.id
            );
            prop_assert_eq!(&block.bytes[4..], &vec![0xEE; block.bytes.len() - 4][..]);
        }

        let delay = self.delay(index);
        let mut shown: Vec<_> = blocks.iter().collect();
        shown.sort_by_key(|block| (block.at, starts[&block.id]));
        let is_sound = self.source.tracks()[index as usize].kind == media::Kind::Audio;
        let on = |time: f64| {
            let time = (time - origin + delay) * 1000.0;
            let next = shown.partition_point(|block| float(block.at) <= time);
            let last = shown[..next].last()?;
            // Of several that start at once, any may say when they are over.
            let same = shown[..next].iter().rev();
            let mut same = same.take_while(|block| block.at == last.at);
            let is_over = same.any(|block| {
                let lasts = block.lasts;
                lasts.is_some_and(|lasts| time >= float(block_end(block, lasts)))
            });
            (!is_over || (!is_sound && next < shown.len())).then_some(last.id)
        };
        // Nothing else says that the new file shows what the source does not.
        let may_show_more = self.plan.caveats().iter().any(|caveat| match caveat {
            Caveat::Wider { .. } => true,
            Caveat::StartsEarly { track, .. } => *track == index,
            _ => false,
        });
        // The first of a sound gets the decoder going, and is not heard.
        let heard = blocks.first().map_or(0.0, |block| float(block.at) / 1000.0);
        let heard = if is_sound { heard + origin } else { f64::MIN };
        let source = Player::new(&self.source, file, index);
        let near = 0.0021;
        for step in 0..500 {
            let time = asked.start + f64::from(step) * 0.008_3;
            let around = [time - near, time, time + near];
            if around[0] < asked.start.max(0.0) && index == 0 {
                continue;
            }
            // A cut of sound starts with the first block that does so after it.
            if is_sound && time < heard && time < asked.start + 0.05 {
                continue;
            }
            if around[2] > asked.end {
                break;
            }
            let expected = source.on(time);
            let is_steady = |from, to| is_steady(|time| source.on(time), from, to);
            let is_clear = is_steady(around[0], around[2]);
            // The last block of a sound can say that not all of it is heard.
            let is_silent = !may_show_more && time > heard && is_steady(time - 0.012, time + 0.012);
            if is_clear && (expected.is_some() || is_silent) {
                prop_assert_eq!(
                    on(time),
                    expected,
                    "track {} at {} s of {:?}, from {}, delay {}",
                    index,
                    time,
                    blocks,
                    origin,
                    delay
                );
            }
        }
        Ok(())
    }
}

fn block_end(block: &Block, lasts: u64) -> i64 {
    block.at.saturating_add_unsigned(lasts)
}

/// Sound whose frames of 1024 samples start with the number of each. Its setup says AAC at 48 kHz.
fn aac(count: u32) -> Strip {
    let setup = b"\0\0\0\0\x03\x16\0\x01\0\x04\x11\x40\0\0\0\0\0\0\0\0\0\0\0\0\x05\x02\x11\x90";
    let samples = (0..count).map(|id| Sample::new(id, 1024, 20));
    let strip = Strip::sound(*b"mp4a", 48_000, samples.collect());
    strip.with_codec(*b"mp4a", &atom(*b"esds", setup))
}

pub(crate) fn all(source: &Source) -> Selection<'_> {
    source.keep(0..u32::try_from(source.tracks().len()).expect("few"))
}

/// Milliseconds of each frame in the first track, and how many nanoseconds of the last are not heard.
fn times(made: &Made) -> (Vec<i64>, u64) {
    let at = made.blocks(0).iter().map(|block| block.at).collect();
    let mut extra = 0;
    for event in events(&made.bytes) {
        if let Event::Block(block) = event {
            for packet in block.packets().filter(|packet| packet.track == 0) {
                assert_eq!(extra, 0, "only the last can have any");
                extra = packet.discard.end;
            }
        }
    }
    (at, extra)
}

/// Files of AAC start with a frame that only gets the decoder going, and end within another.
#[test]
fn sound_starts_and_ends_at_the_same_sample() {
    // 50 ms from the second frame on, of 64.
    let clip = Movie::new(1000, [aac(4).with_edits(&[[50, 1024, 0x1_0000]])]).clip();
    let made = Made::try_to("new.mkv", &clip, all).expect("it can be made");
    let track = &made.matroska()[0];
    assert_eq!(track.timing.delay, 21_333_333);
    assert_eq!(track.timing.frame, Some(21_333_333));
    assert_eq!(times(&made), (vec![0, 21, 43, 64], 14_000_000));
    assert_eq!(made.plan.caveats(), []);

    // Sound that is left out at the start is no delay, but for the two frames that get the decoder going.
    let clip = Movie::new(1000, [aac(20).with_edits(&[[100, 10_240, 0x1_0000]])]).clip();
    let made = Made::try_to("new.mkv", &clip, all).expect("it can be made");
    let ids: Vec<_> = made.blocks(0).iter().map(|block| block.id).collect();
    assert_eq!(made.matroska()[0].timing.delay, 42_666_667);
    assert_eq!(ids, (8..15).collect::<Vec<_>>());
    assert_eq!(times(&made).0[0], 0);

    // The same where it starts within a frame: 256 samples into the tenth.
    let clip = Movie::new(1000, [aac(20).with_edits(&[[100, 10_496, 0x1_0000]])]).clip();
    let made = Made::try_to("new.mkv", &clip, all).expect("it can be made");
    let ids: Vec<_> = made.blocks(0).iter().map(|block| block.id).collect();
    assert_eq!(made.matroska()[0].timing.delay, 48_000_000);
    assert_eq!(ids, (8..15).collect::<Vec<_>>());
}

/// The sound starts while a video track has only pictures that it does not show yet. A cut that ends there has
/// none of them.
#[test]
fn a_cut_can_end_before_a_track_is_shown() {
    let pictures = Strip::video(1000, [40; 50]).with_codec(*b"vp08", &[]);
    let pictures = pictures.with_edits(&[[2000, u32::MAX, 0x1_0000], [1000, 480, 0x1_0000]]);
    let clip = Movie::new(1000, [aac(150), pictures]).clip();
    let made = try_convert(&clip, Some((1000, Some(900)))).expect("it can be made");
    assert_eq!(made.matroska().len(), 1);
    assert_eq!(made.plan.caveats(), [Caveat::LeftOut { track: 1 }]);
}

/// Names that people gave are kept. Those that programs put there are not.
#[test]
fn tracks_keep_their_names_and_whether_they_are_enabled() {
    let [mut comments, mut generic] = [aac(4), aac(4)];
    (comments.name, comments.is_enabled) = ("Commentary", false);
    generic.name = "SoundHandler";
    let clip = Movie::new(1000, [comments, generic]).clip();
    let made = Made::try_to("new.mkv", &clip, all).expect("it can be made");
    let names: Vec<_> = made
        .matroska()
        .iter()
        .map(|track| track.name.clone())
        .collect();
    assert_eq!(names, [Some("Commentary".into()), None]);
    let defaults: Vec<_> = made.matroska().iter().map(|track| track.default).collect();
    assert_eq!(defaults, [false, true]);
    assert_eq!(made.plan.caveats(), [Caveat::Disabled { track: 0 }]);
}

/// The header says how much a decoder drops, and so does the edit. Matroska has it twice as well.
#[test]
fn opus_says_the_same_twice() {
    let delay = |strip: Strip| {
        let clip = Movie::new(1000, [strip]).clip();
        let made = Made::try_to("new.mkv", &clip, all).expect("it can be made");
        let track = &made.matroska()[0];
        let setup = track.private.as_ref().expect("a setup");
        assert_eq!(track.timing.preroll, 80_000_000);
        (
            u16::from_le_bytes([setup[10], setup[11]]),
            track.timing.delay,
        )
    };
    assert_eq!(delay(opus(20)), (312, 6_500_000));
    assert_eq!(
        delay(opus(20).with_edits(&[[100, 312, 0x1_0000]])),
        (312, 6_500_000)
    );
    assert_eq!(
        delay(opus(20).with_edits(&[[100, 480, 0x1_0000]])),
        (480, 10_000_000)
    );
}

/// An MP4 file can hide pictures that others depend on. In the new file the first is shown while the source has
/// none yet.
#[test]
fn a_track_that_waits_and_starts_between_keyframes() {
    let pictures = Strip::video(1000, [40; 15]).with_codec(*b"vp08", &[]);
    // Shown from 500 ms on, with the picture that starts at 280.
    let pictures = pictures.with_edits(&[[500, u32::MAX, 0x1_0000], [100, 280, 0x1_0000]]);
    let clip = Movie::new(1000, [pictures, aac(40)]).clip();
    let made = Made::try_to("new.mkv", &clip, all).expect("it can be made");
    let by = millis(80);
    let blocks = made.blocks(0);
    assert_eq!((blocks[0].id, blocks[0].at), (5, 420));
    assert!(
        made.plan
            .caveats()
            .contains(&Caveat::StartsEarly { track: 0, by })
    );
    let text = made.plan.to_string();
    let expected =
        "starts early: track 0 starts 0:00.080 earlier, with pictures that others depend on";
    assert!(text.contains(expected), "{text}");
}

#[test]
fn everything_that_is_lost_is_named() {
    let long = |body: &[u8]| [&[0; 4], body].concat();
    let tag = |name, text: &[u8]| atom(name, &atom(*b"data", &[&[0; 8], text].concat()));
    let own = |name: &[u8]| {
        let parts = [
            atom(*b"mean", &long(b"com.apple.iTunes")),
            atom(*b"name", &long(name)),
            atom(*b"data", &[0; 9]),
        ];
        atom(*b"----", &parts.concat())
    };
    let list = [
        tag(*b"\xA9nam", b"Title"),
        tag(*b"\xA9too", b"What wrote it"),
        own(b"iTunSMPB"),
        own(b"LABEL"),
    ];
    let hdlr = atom(*b"hdlr", &[0; 24]);
    let meta = atom(
        *b"meta",
        &long(&[hdlr.clone(), atom(*b"ilst", &list.concat())].concat()),
    );
    // QuickTime has the names in a list, and no version.
    let key = atom(*b"mdta", b"com.apple.quicktime.make");
    let keys = atom(*b"keys", &[&words(&[0, 1])[..], &key].concat());
    let list = atom(*b"ilst", &tag([0, 0, 0, 1], b"Maker"));
    let quicktime = atom(*b"meta", &[hdlr, keys, list].concat());

    let of_track = [
        atom(*b"udta", &atom(*b"name", b"Main")),
        atom(*b"tref", &atom(*b"chap", &words(&[9]))),
        atom(*b"free", &[0; 9]),
    ];
    let mut movie = Movie::new(1000, [aac(4).with_extra(&of_track.concat())]);
    movie.extra = [atom(*b"udta", &meta), quicktime, atom(*b"what", b"?")].concat();
    let mut clip = movie.clip();
    clip.0.extend(atom(*b"uuid", &[7; 20]));
    // The date of `mvhd`.
    let clip = clip.patch(b"mvhd\0\0\0\0\0", b"mvhd\0\0\0\0\x01");

    let not_copied = |made: &Made| {
        let caveats = made.plan.caveats().iter();
        let names = caveats.filter_map(|caveat| match caveat {
            Caveat::NotCopied { name, .. } => Some(name.clone()),
            _ => None,
        });
        names.collect::<Vec<_>>()
    };
    let made = Made::try_to("new.mkv", &clip, all).expect("it can be made");
    let expected = [
        "creation date",
        "name",
        "tref",
        "©nam",
        "iTunSMPB",
        "LABEL",
        "com.apple.quicktime.make",
        "what",
        "uuid",
    ];
    assert_eq!(not_copied(&made), expected);

    // Where the sound ends is something that the new file says in its own way.
    let clip = Movie {
        tracks: vec![aac(4).with_edits(&[[50, 1024, 0x1_0000]])],
        ..movie
    };
    let made = Made::try_to("new.mkv", &clip.clip(), all).expect("it can be made");
    assert!(
        !not_copied(&made).contains(&"iTunSMPB".into()),
        "{:?}",
        not_copied(&made)
    );
}

#[test]
fn files_that_can_not_be_converted() {
    let refused = |clip: &Clip| match Made::try_to("new.mkv", clip, all).map(|made| made.plan) {
        Err(ErrorKind::Refused { track, reason }) => (track, reason),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        refused(&Clip::load("talk.enc.mp4")),
        (Some(0), Refusal::Encrypted)
    );
    let plain = Movie::new(1000, [aac(4)]).clip();
    let outside = plain.patch(b"url \0\0\0\x01", b"url \0\0\0\0");
    assert_eq!(refused(&outside), (Some(0), Refusal::External));
    let play = |start, speed| [20, start, speed];
    for edits in [
        [play(0, 0x1_0000), play(0, 0x1_0000)].as_slice(),
        &[play(0, 0x2_0000)],
    ] {
        let clip = Movie::new(1000, [aac(4).with_edits(edits)]).clip();
        assert_eq!(refused(&clip), (Some(0), Refusal::Edits));
    }
}

/// Other kinds of tracks have their own ways in Matroska, so they are left out for now, and named.
#[test]
fn tracks_that_are_neither_pictures_nor_sound() {
    let text = aac(4).with_handler(*b"text").with_codec(*b"tx3g", &[]);
    let clip = Movie::new(1000, [aac(4), text]).clip();
    let made = Made::try_to("new.mkv", &clip, all).expect("it can be made");
    assert_eq!(made.new.tracks().len(), 1);
    let codec = String::from("3GPP text (tx3g)");
    assert_eq!(
        made.plan.caveats(),
        [Caveat::Unsupported { track: 1, codec }]
    );
}

#[test]
fn a_file_that_ends_early() {
    let pictures = Strip::video(1000, [40; 25]).with_codec(*b"vp08", &[]);
    let mut clip = Movie::new(1000, [pictures, aac(47)]).clip();
    let whole = Made::try_to("new.mkv", &clip, all).expect("it can be made");
    clip.0.truncate(clip.0.len() - 600);
    let made = Made::try_to("new.mkv", &clip, all).expect("it can be made");
    for track in 0..2 {
        let short = Caveat::CutShort { track };
        assert!(
            made.plan.caveats().contains(&short),
            "{:?}",
            made.plan.caveats()
        );
    }
    let [new, old] = [&made, &whole].map(|made| matroska_frames(&made.bytes));
    assert!(new.len() > old.len() / 4 && new.len() < old.len());
    let old: Vec<_> = old.into_iter().map(|(.., bytes)| bytes).collect();
    assert!(new.iter().all(|(.., bytes)| old.contains(bytes)));
}

/// The two are the same but for the name and what `WebM` leaves out.
#[test]
fn webm_becomes_matroska() {
    let made = Made::try_to("new.mkv", &webm(), all).expect("it can be made");
    assert_eq!(made.source.format(), Format::WebM);
    assert_eq!(made.new.format(), Format::Matroska);
    assert_eq!(matroska_frames(&made.bytes), matroska_frames(&webm().0));
}

/// Nothing, or one part after a wait: how long that is, where the part starts and how long it lasts.
pub(crate) fn edit() -> impl Strategy<Value = Option<(u32, u32, u32)>> {
    option::of((
        prop_oneof![Just(0), 1..500_u32],
        prop_oneof![Just(0), 1..900_u32],
        1..2500_u32,
    ))
}

pub(crate) fn with_edit(strip: Strip, edit: Option<(u32, u32, u32)>) -> Strip {
    let Some((wait, start, length)) = edit else {
        return strip;
    };
    let start = start * (strip.clock / 1000);
    let edits = [[wait, u32::MAX, 0x1_0000], [length, start, 0x1_0000]];
    strip.with_edits(if wait == 0 { &edits[1..] } else { &edits })
}

/// Whether these are the same frames. Their times can be rounded once more on the way.
fn is_near(after: &[Placed], direct: &[Placed]) -> bool {
    let mut blocks = after.iter().zip(direct);
    let is_same =
        blocks.all(|(one, two)| (one.0, one.2) == (two.0, two.2) && one.1.abs_diff(two.1) <= 1);
    is_same && after.len() == direct.len()
}

fn try_convert(clip: &Clip, range: Asked) -> Result<Made, ErrorKind> {
    Made::try_to("new.mkv", clip, |source| match range {
        None => all(source),
        Some((from, length)) => select(source, Some(from), length),
    })
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever plays in the source at a time does so in the new file.
    #[test]
    fn a_converted_file_plays_like_the_source(
        video in pictures(),
        other in prop_oneof![(1..200_u32).prop_map(opus), pictures().prop_map(vp8)],
        edits in [edit(), edit()],
        range in option::of((0..2500_u64, option::of(1..2500_u64))),
    ) {
        let tracks = [with_edit(vp8(video), edits[0]), with_edit(other, edits[1])];
        let movie = Movie::new(1000, tracks);
        let clip = movie.clip();
        let made = match try_convert(&clip, range) {
            Ok(made) => made,
            Err(ErrorKind::NothingPlays | ErrorKind::NothingStarts | ErrorKind::NoFrames) => return Ok(()),
            Err(error) => panic!("{error:?}"),
        };
        for index in 0..2 {
            // Whether all of it could be had.
            let late = made.plan.caveats().iter().any(|caveat| match caveat {
                Caveat::StartsLate { track, .. }
                | Caveat::LeftOut { track }
                | Caveat::NoKeyframe { track } => *track == index,
                _ => false,
            });
            if !late {
                made.is_like_the_source(&clip.0, index, range)?;
            }
        }
    }

    /// It makes no difference whether a file is converted and then cut, or cut on the way.
    #[test]
    fn a_cut_can_be_made_before_or_after(
        video in pictures(),
        other in prop_oneof![(1..200_u32).prop_map(opus), pictures().prop_map(vp8)],
        edits in [edit(), edit()],
        from in 0..2500_u64,
        length in option::of(1..2500_u64),
    ) {
        // What plays for a moment only can be gone by then in one of the two, as they round their times.
        if edits.iter().flatten().any(|&(_, _, length)| length < 4) {
            return Ok(());
        }
        let tracks = [with_edit(vp8(video), edits[0]), with_edit(other, edits[1])];
        let clip = Movie::new(1000, tracks).clip();
        let Ok(whole) = try_convert(&clip, None) else {
            return Ok(());
        };
        // What it plays after the source ends is there to be cut, and is not in the source. What it could not
        // have is not there to be cut.
        let is_other = |caveat: &Caveat| match caveat {
            Caveat::Wider { after, .. } => !after.is_zero(),
            Caveat::StartsLate { .. } | Caveat::StartsEarly { .. } | Caveat::LeftOut { .. } | Caveat::NoKeyframe { .. } => true,
            _ => false,
        };
        if whole.plan.caveats().iter().any(is_other) {
            return Ok(());
        }
        let (origin, asked) = whole.times(None);
        // What the new file plays before the source starts is not what is asked for.
        // A Matroska file is cut by its first block.
        let blocks = matroska_frames(&whole.bytes);
        let starts = blocks.iter().filter_map(|(_, pts, ..)| *pts).min();
        let starts = float(starts.expect("blocks")) / 1e9;
        let skipped = ((asked.start - origin - starts) * 1000.0).round();
        let from_new = float(from) + skipped;
        if from_new < 2.0 {
            return Ok(());
        }
        let from_new: u64 = format!("{from_new}").parse().expect("whole and positive");
        let outcome = |made: Result<Made, ErrorKind>| match made {
            Ok(made) => Some([made.frames_of(0), made.frames_of(1)]),
            Err(ErrorKind::NothingPlays | ErrorKind::NothingStarts | ErrorKind::NoFrames) => None,
            Err(error) => panic!("{error:?}"),
        };
        let direct = outcome(try_convert(&clip, Some((from, length))));
        // What a decoder drops at the start of a sound makes its blocks later than they are heard. So the last
        // are still there for a cut that starts when the source is over.
        let Some(direct) = direct else {
            return Ok(());
        };
        // The same goes for a cut that ends when the source has just not started: only pictures are compared.
        let is_sound = whole.source.tracks()[1].kind == media::Kind::Audio;
        let compared = if is_sound && direct[1].is_empty() { 1 } else { 2 };
        // The new file has its times in whole milliseconds, so either end may be one off.
        let new = Clip(whole.bytes.clone());
        let near = |time: u64| [time, time + 1, time.saturating_sub(1).max(1)];
        let ranges = near(from_new).into_iter().flat_map(|from| {
            let lengths = length.map_or(vec![None], |length| near(length).map(Some).to_vec());
            lengths.into_iter().map(move |length| (from, length))
        });
        let mut after = ranges.map(|range| outcome(try_convert(&new, Some(range))));
        let is_same = after.any(|after| {
            let after = after.iter().flatten();
            after.clone().next().is_some() && after.zip(&direct).take(compared).all(|(after, direct)| is_near(after, direct))
        });
        prop_assert!(
            is_same,
            "{:?}\nand {:?}\nof {:?} {:?} {:?} from {}",
            direct,
            outcome(try_convert(&new, Some((from_new, length)))),
            whole.frames_of(0),
            whole.frames_of(1),
            whole.plan.caveats(),
            from_new
        );
    }

    /// Whatever a damaged file says, it is refused, or the new file is what the plan says it is.
    #[test]
    fn damaged_files_are_converted_or_refused(
        name in prop_oneof![Just("talk.mp4"), Just("talk.frag.mp4"), Just("tone.mp3.mp4"), Just("")],
        patches in collection::vec((any::<Index>(), prop_oneof![any::<u8>(), Just(0), Just(0xFF)]), 1..6),
        range in option::of((0..2500_u64, option::of(1..2500_u64))),
    ) {
        let mut clip = if name.is_empty() {
            let pictures = vp8(Strip::video(1000, [40; 25])).with_edits(&[[900, 80, 0x1_0000]]);
            Movie::new(1000, [pictures, opus(100)]).clip()
        } else {
            Clip::load(name)
        };
        // Damage to frames makes no difference, so it is all where the tracks are.
        let place = |name: &[u8]| clip.0.windows(4).position(|bytes| bytes == name);
        let tracks = place(b"moov").expect("it has one");
        let frames = place(b"mdat").filter(|&at| at > tracks).unwrap_or(clip.0.len());
        for (at, byte) in patches {
            clip.0[tracks + at.index(frames - tracks)] = byte;
        }
        if clip.open().is_ok() {
            let _ = try_convert(&clip, range);
        }
    }
}

#[test]
fn two_edits_start_together_but_only_one_video_needs_preroll() {
    // Try a held last picture and a normal picture in progress.
    for (first, second, start) in [([0, 0], [83, 0], 9), ([10, 20], [39, 20], 19)] {
        let later = second[0];
        let shown = later - start;
        let clip = Movie::new(
            1000,
            [
                with_edit(vp8(Strip::video(1000, first)), Some((0, start, 4))),
                with_edit(
                    vp8(Strip::video(1000, second)),
                    Some((0, start, shown + 20)),
                ),
            ],
        )
        .clip();
        let whole = try_convert(&clip, None).unwrap();

        // The first video needs a key before the edit to decode frame 1.
        // The second can show its key at the edit boundary instead.
        assert_eq!(
            whole.frames_of(0),
            [(0, 0, true), (1, i64::from(first[0]), false)]
        );
        assert_eq!(
            whole.frames_of(1),
            [(0, i64::from(start), true), (1, i64::from(later), false)]
        );
        let direct = try_convert(&clip, Some((u64::from(shown), None))).unwrap();
        let after = try_convert(&Clip(whole.bytes), Some((u64::from(later), None))).unwrap();
        for cut in [direct, after] {
            assert_eq!(cut.frames_of(0), []);
            assert_eq!(
                cut.frames_of(1),
                [(0, 0, true), (1, i64::from(shown), false)]
            );
        }
    }
}
