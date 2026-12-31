//! Makes MP4 files of Matroska and `WebM` ones.

use std::time::Duration;

use media::media_isobmff::{Code, Entry, Track as Mp4Track};
use media::media_matroska::{Siting, Video, WriteError};
use media::media_types::{Clock, Edit, Span};
use media::{Caveat, Codec, ErrorKind, Format, Mp4, Refusal, Stored};
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::{collection, option};

use crate::clip::{Clip, atom, element, entry, matroska_about, matroska_with, words};
use crate::codings;
use crate::convert::{all, edit, opus, vp8, with_edit};
use crate::cut::{Made, millis, pictures, select};
use crate::movie::{Movie, Player, Strip, float, frames};

/// Two channels at 48 kHz.
const AAC: &[u8] = &[0x11, 0x90];

/// Two channels. A decoder drops the first 312 samples.
const OPUS: &[u8] = b"OpusHead\x01\x02\x38\x01\x80\xBB\0\0\0\0\0";

/// The least that a setup of AV1 has.
const AV1: &[u8] = &[0x81, 0, 0x0C, 0];

/// A block of one frame.
#[derive(Clone, Debug)]
struct Put {
    track: u8,

    /// Milliseconds.
    time: i16,

    key: bool,

    /// Milliseconds.
    lasts: Option<u16>,

    /// How many nanoseconds of the end are not heard.
    extra: Option<i32>,

    /// It starts with the number of the frame, unless a test needs something else.
    body: Vec<u8>,
}

impl Put {
    fn new(track: u8, time: i16, id: u32) -> Self {
        Self {
            track,
            time,
            key: true,
            lasts: None,
            extra: None,
            body: [&id.to_be_bytes()[..], &[0xEE; 9]].concat(),
        }
    }

    fn id(&self) -> u32 {
        u32::from_be_bytes(*self.body.first_chunk().expect("four bytes"))
    }

    fn stored(&self) -> Vec<u8> {
        let [high, low] = self.time.to_be_bytes();
        let is_simple = self.lasts.is_none() && self.extra.is_none();
        let flags = if self.key && is_simple { 0x80 } else { 0 };
        let block = [&[0x80 | self.track, high, low, flags], &self.body[..]].concat();
        if is_simple {
            return element(&[0xA3], &block);
        }
        let mut group = element(&[0xA1], &block);
        if let Some(lasts) = self.lasts {
            group.extend(element(&[0x9B], &lasts.to_be_bytes()));
        }
        if let Some(extra) = self.extra {
            group.extend(element(&[0x75, 0xA2], &extra.to_be_bytes()));
        }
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

fn film(entries: &[Vec<u8>], puts: &[Put]) -> Clip {
    matroska_with("matroska", entries, &cluster(puts))
}

/// An entry with a setup and more elements.
fn track(kind: u8, codec: &str, setup: &[u8], rest: &[Vec<u8>]) -> Vec<u8> {
    let setup = element(&[0x63, 0xA2], setup);
    [entry(kind, codec), setup, rest.concat()].concat()
}

/// Pictures of 160 by 90 pixels, with more elements in the entry and in what it says of the pictures.
pub(crate) fn video_as(codec: &str, setup: &[u8], look: &[u8], rest: &[Vec<u8>]) -> Vec<u8> {
    let size = [element(&[0xB0], &[160]), element(&[0xBA], &[90])].concat();
    let look = element(&[0xE0], &[&size, look].concat());
    track(1, codec, setup, &[look, rest.concat()])
}

fn video(rest: &[Vec<u8>]) -> Vec<u8> {
    video_as("V_AV1", AV1, &[], rest)
}

/// Sound of two channels at 48 kHz.
pub(crate) fn sound(codec: &str, setup: &[u8], rest: &[Vec<u8>]) -> Vec<u8> {
    let rate = element(&[0xB5], &48_000_f32.to_be_bytes());
    let audio = element(&[0xE1], &[rate, element(&[0x9F], &[2])].concat());
    track(2, codec, setup, &[audio, rest.concat()])
}

fn aac(rest: &[Vec<u8>]) -> Vec<u8> {
    sound("A_AAC", AAC, rest)
}

/// When frame `nth` of so many samples starts at 48 kHz, in milliseconds as programs round it.
fn rounded(nth: u32, samples: u32) -> i16 {
    i16::try_from((nth * samples + 24) / 48).expect("small")
}

/// Frames of AAC from the start of the file on.
fn frames_of_aac(track: u8, count: u32) -> Vec<Put> {
    let puts = (0..count).map(|id| Put::new(track, rounded(id, 1024), id));
    puts.collect()
}

fn convert(clip: &Clip) -> Made {
    Made::try_to("new.mp4", clip, all).expect("it can be made")
}

fn refusal(clip: &Clip) -> (Option<u32>, Refusal) {
    match Made::try_to("new.mp4", clip, all).map(|made| made.plan.to_string()) {
        Err(ErrorKind::Refused { track, reason }) => (track, reason),
        other => panic!("{other:?}"),
    }
}

impl Made {
    fn mp4(&self, track: usize) -> &Mp4Track {
        let Stored::Mp4(stored) = self.new.stored() else {
            panic!("it is MP4");
        };
        &stored.tracks[track]
    }

    fn stored_mp4(&self) -> &Mp4 {
        let Stored::Mp4(stored) = self.source.stored() else {
            panic!("it was MP4");
        };
        stored
    }

    /// What it says of the codec of its first track.
    fn entry(&self) -> &Entry {
        &self.mp4(0).entries[0]
    }

    fn pts(&self, track: u32) -> Vec<i64> {
        self.frames(track).iter().map(|frame| frame.pts).collect()
    }
}

/// All from `start` on, for so many ticks. Times are exact in the clock of the track and rounded in that of the
/// file, so only what the first is said to be has to fit.
#[track_caller]
fn assert_plays(edit: &Edit, start: i64, length: Span) {
    let Edit::Play {
        start: found,
        length: Some(lasts),
    } = *edit
    else {
        panic!("{edit:?}");
    };
    assert_eq!(found, start);
    let off = lasts.to_duration().abs_diff(length.to_duration());
    assert!(off <= Duration::from_micros(1), "{edit:?} for {length:?}");
}

fn at_48k(ticks: u64) -> Span {
    Span::new(ticks, Clock::per_second(48_000))
}

/// Matroska rounds to milliseconds, which is more than a player should be off by after an hour.
#[test]
fn sound_has_the_times_that_were_rounded() {
    let puts = frames_of_aac(1, 200);
    let made = convert(&film(&[aac(&[])], &puts));
    let expected: Vec<_> = (0..200).map(|id| id * 1024).collect();
    assert_eq!(made.pts(0), expected);
    assert!(made.frames(0).iter().all(|frame| frame.lasts == 1024));
    let [edit] = &made.edits(0)[..] else {
        panic!("{:?}", made.edits(0));
    };
    assert_plays(edit, 0, at_48k(200 * 1024));
    assert_eq!(made.plan.caveats(), []);
    assert_eq!(made.new.format(), Format::Mp4 { fragmented: false });

    // Some programs round down instead.
    let puts: Vec<_> = puts
        .into_iter()
        .zip(0..)
        .map(|(put, id): (_, i32)| Put {
            time: i16::try_from(id * 1024 / 48).expect("small"),
            ..put
        })
        .collect();
    let made = convert(&film(&[aac(&[])], &puts));
    assert_eq!(made.pts(0), expected);
}

/// Sound that was lost, or was recorded only when there was some.
#[test]
fn gaps_in_sound_stay() {
    let mut puts = frames_of_aac(1, 20);
    for put in &mut puts[10..] {
        put.time += 100;
    }
    puts.remove(5);
    let made = convert(&film(&[aac(&[])], &puts));
    let starts = made.pts(0);
    // One frame is missing, and the next is where it was, to the millisecond.
    assert_eq!(starts[4], 4096);
    assert!(starts[5].abs_diff(6144) <= 24, "{starts:?}");
    assert!(starts[9].abs_diff(10 * 1024 + 4800) <= 48, "{starts:?}");
    let steps: Vec<_> = starts.windows(2).map(|two| two[1] - two[0]).collect();
    let even = steps.iter().filter(|step| **step == 1024).count();
    assert_eq!(even, steps.len() - 2, "{steps:?}");
}

/// Matroska says twice what a decoder drops at the start, and says of the last block what is not heard.
#[test]
fn sound_starts_and_ends_at_the_same_sample() {
    let delay = element(&[0x56, 0xAA], &6_500_000_u32.to_be_bytes());
    let preroll = element(&[0x56, 0xBB], &80_000_000_u32.to_be_bytes());
    // Blocks of 10 ms, as their first byte is a zero.
    let mut puts: Vec<_> = (0..50)
        .map(|id| Put::new(1, rounded(id, 480), id))
        .collect();
    puts[49].extra = Some(4_000_000);
    let clip = film(&[sound("A_OPUS", OPUS, &[delay, preroll])], &puts);
    let made = convert(&clip);
    let expected: Vec<_> = (0..50).map(|id| id * 480).collect();
    assert_eq!(made.pts(0), expected);
    let [edit] = &made.edits(0)[..] else {
        panic!("{:?}", made.edits(0));
    };
    assert_plays(edit, 312, at_48k(50 * 480 - 312 - 192));
    // A decoder has settled after 80 ms, which are eight frames.
    let settled = [b"roll", &[0, 0, 0, 2, 0, 0, 0, 1, 0xFF, 0xF8][..]].concat();
    let mut parts = made.bytes.windows(settled.len());
    assert!(parts.any(|part| part == settled));
    assert_eq!(made.plan.caveats(), []);
}

/// Frames of Opus may differ in length. As many of the shortest as fit into 80 ms may have to come first.
#[test]
fn sound_with_frames_of_several_lengths() {
    // Sound of 20, 2.5 and 10 ms, by the first byte.
    let bodies = [0x08, 0x80, 0x00, 0x08];
    let puts = bodies
        .iter()
        .zip([0, 20, 23, 33])
        .map(|(&first, time)| Put {
            body: vec![first, 1, 2, 3],
            ..Put::new(1, time, 0)
        });
    let made = convert(&film(
        &[sound("A_OPUS", OPUS, &[])],
        &puts.collect::<Vec<_>>(),
    ));
    assert_eq!(made.pts(0), [0, 960, 1080, 1560]);
    let settled = [&b"roll"[..], &[0, 0, 0, 2, 0, 0, 0, 1, 0xFF, 0xE0]].concat();
    assert!(has(&made.bytes, &settled));
}

/// A gap that is longer than rounding can make one stays, even if it is short.
#[test]
fn a_short_gap_in_sound_stays() {
    let mut puts = frames_of_aac(1, 20);
    for put in &mut puts[10..] {
        put.time += 5;
    }
    let made = convert(&film(&[aac(&[])], &puts));
    let starts = made.pts(0);
    assert_eq!(starts[9], 9 * 1024);
    assert!(starts[10].abs_diff(10 * 1024 + 240) <= 24, "{starts:?}");
    assert_eq!(starts[19] - starts[10], 9 * 1024);
}

/// What a decoder drops is dropped even if the file does not say so.
#[test]
fn sound_without_a_delay() {
    let puts: Vec<_> = (0..50)
        .map(|id| Put::new(1, rounded(id, 480), id))
        .collect();
    let made = convert(&film(&[sound("A_OPUS", OPUS, &[])], &puts));
    let edits = made.edits(0);
    assert_plays(edits.last().expect("one"), 312, at_48k(50 * 480 - 312));
}

/// `DiscardPadding` in the middle has no place in an MP4 file.
#[test]
fn silence_in_the_middle_is_named() {
    let mut puts = frames_of_aac(1, 9);
    puts[4].extra = Some(4_000_000);
    let made = convert(&film(&[aac(&[])], &puts));
    let lost = Caveat::NotCopied {
        name: "DiscardPadding".into(),
        count: 1,
    };
    assert_eq!(made.plan.caveats(), [lost]);
}

/// 23.976 pictures a second, some of which are stored after one that they depend on.
#[test]
fn pictures_have_the_times_of_their_frame_rate() {
    let frame = element(&[0x23, 0xE3, 0x83], &41_708_333_u32.to_be_bytes());
    let order = [0, 3, 1, 2, 6, 4, 5, 7];
    let time = |shown: i64| i16::try_from((shown * 1001 + 12) / 24).expect("small");
    let puts = (0..).zip(order).map(|(id, shown)| Put {
        key: id == 0,
        ..Put::new(1, time(shown), id)
    });
    let made = convert(&film(&[video(&[frame])], &puts.collect::<Vec<_>>()));
    assert_eq!(made.mp4(0).timing.clock, Clock::per_second(24_000));
    let frames = made.frames(0);
    let start = frames[0].pts;
    let shown: Vec<_> = frames.iter().map(|frame| frame.pts - start).collect();
    assert_eq!(shown, order.map(|shown| shown * 1001));
    // They are decoded one after another, each before it is shown.
    let decoded: Vec<_> = frames.iter().map(|frame| frame.dts).collect();
    let expected: Vec<_> = (0..8).map(|id| id * 1001).collect();
    assert_eq!(decoded, expected);
    assert!(frames.iter().all(|frame| frame.dts <= frame.pts));
    let keys: Vec<_> = frames.iter().filter(|frame| frame.is_key).collect();
    assert_eq!((keys.len(), keys[0].id), (1, 0));
    let whole = Span::new(8 * 1001, Clock::per_second(24_000));
    assert_plays(&made.edits(0)[0], start, whole);
    assert_eq!(made.plan.caveats(), []);
}

/// A frame rate says how far apart pictures are, but the last block may say that it stays.
#[test]
fn the_last_picture_may_stay() {
    let frame = element(&[0x23, 0xE3, 0x83], &41_708_333_u32.to_be_bytes());
    let lasts = |last: Option<u16>| {
        let mut puts = [Put::new(1, 0, 0), Put::new(1, 42, 1)];
        puts[1].lasts = last;
        let made = convert(&film(&[video(std::slice::from_ref(&frame))], &puts));
        made.frames(0)[1].lasts
    };
    assert_eq!(lasts(None), 1001);
    // It is rounded too, and here to one and to three pictures.
    assert_eq!(lasts(Some(42)), 1001);
    assert_eq!(lasts(Some(125)), 3003);
    assert_eq!(lasts(Some(1500)), 36_000);
}

/// Screens are often recorded only when something changes.
#[test]
fn pictures_without_a_frame_rate_keep_their_times() {
    let times = [0, 40, 41, 700, 1500];
    let mut puts: Vec<_> = (0..)
        .zip(times)
        .map(|(id, time)| Put::new(1, time, id))
        .collect();
    puts[4].lasts = Some(250);
    let made = convert(&film(&[video(&[])], &puts));
    assert_eq!(made.mp4(0).timing.clock, Clock::per_second(1000));
    assert_eq!(made.pts(0), times.map(i64::from));
    let lasts: Vec<_> = made.frames(0).iter().map(|frame| frame.lasts).collect();
    assert_eq!(lasts, [40, 1, 659, 800, 250]);
}

/// Two that would be on at the same time by the frame rate show that it is wrong.
#[test]
fn pictures_that_a_frame_rate_does_not_fit() {
    let frame = element(&[0x23, 0xE3, 0x83], &40_000_000_u32.to_be_bytes());
    let times = [0, 40, 50, 80, 120];
    let puts = (0..).zip(times).map(|(id, time)| Put::new(1, time, id));
    let made = convert(&film(&[video(&[frame])], &puts.collect::<Vec<_>>()));
    assert_eq!(made.mp4(0).timing.clock, Clock::per_second(1000));
    assert_eq!(made.pts(0), times.map(i64::from));
}

/// Nothing is shown for a while, among pictures that are stored in another order.
#[test]
fn a_pause_does_not_move_what_is_decoded_before_it() {
    let times = [0, 120, 40, 80, 10_240, 10_160, 10_200];
    let puts = (0..).zip(times).map(|(id, time)| Put {
        key: id == 0,
        ..Put::new(1, time, id)
    });
    let made = convert(&film(&[video(&[])], &puts.collect::<Vec<_>>()));
    let frames = made.frames(0);
    let (first, shown) = (frames[0].dts, frames[0].pts);
    assert_eq!(shown - first, 40, "{frames:?}");
    assert!(frames.iter().all(|frame| frame.dts <= frame.pts));
}

/// The file starts when the first of its tracks does.
#[test]
fn a_track_that_starts_later_waits() {
    let mut puts = frames_of_aac(1, 100);
    for put in &mut puts {
        put.time += 5000;
    }
    puts.extend((0..10).map(|id| {
        let time = 5500 + 40 * i16::try_from(id).expect("small");
        Put::new(2, time, id)
    }));
    let made = convert(&film(&[aac(&[]), video(&[])], &puts));
    assert_plays(&made.edits(0)[0], 0, at_48k(100 * 1024));
    let [Edit::Empty(wait), Edit::Play { start: 0, .. }] = made.edits(1)[..] else {
        panic!("{:?}", made.edits(1));
    };
    assert_eq!(wait.to_duration(), millis(500));
}

/// Two seconds of pictures, 40 ms each, and of sound.
fn talk() -> Clip {
    let frame = element(&[0x23, 0xE3, 0x83], &40_000_000_u32.to_be_bytes());
    let mut puts = frames_of_aac(2, 94);
    puts.extend((0..50).map(|id| {
        let time = 40 * i16::try_from(id).expect("small");
        Put {
            key: id % 25 == 0,
            ..Put::new(1, time, id)
        }
    }));
    film(&[video(&[frame]), aac(&[])], &puts)
}

/// An MP4 file can hold what is needed from before the cut and not show it.
#[test]
fn a_cut_starts_and_ends_where_it_was_asked_to() {
    let cut = |from, to| {
        let made = Made::try_to("new.mp4", &talk(), |source| {
            source.range(millis(from)..millis(to))
        });
        made.expect("it can be made")
    };
    let made = cut(1500, 1900);
    assert_eq!(made.plan.range(), Some(&(millis(1500)..millis(1900))));
    assert_eq!(made.ids(0), (25..48).collect::<Vec<_>>());
    let player = Player::new(&made.new, &made.bytes, 0);
    let shown = [0.0, 0.019, 0.021, 0.399].map(|time| player.on(time));
    assert_eq!(shown, [Some(37), Some(37), Some(38), Some(47)]);
    assert_eq!(player.on(0.401), None);
    assert_eq!(made.plan.caveats(), []);
    // The time of the pictures from the keyframe on, and the size of those that are never on.
    let hidden = made.plan.hidden().iter().find(|hidden| hidden.track == 0);
    let hidden = hidden.expect("some are hidden");
    assert_eq!((hidden.before, hidden.bytes), (millis(500), 12 * 13));

    // Pictures 25 to 37 are all of that.
    let made = cut(1000, 1520);
    assert!(made.plan.hidden().iter().all(|hidden| hidden.track != 0));
    let nothing = Made::try_to("new.mp4", &talk(), |source| source.range(millis(9000)..));
    assert!(matches!(nothing.err(), Some(ErrorKind::NothingPlays)));
}

/// It is cut by the pictures even if only the sound is wanted, so that both still fit together.
#[test]
fn sound_alone_is_cut_where_the_pictures_are() {
    let sound = |tracks: &[u32]| {
        let made = Made::try_to("new.m4a", &talk(), |source| {
            source
                .range(millis(1500)..millis(1900))
                .keep(tracks.to_vec())
        });
        made.expect("it can be made")
    };
    let (both, alone) = (sound(&[0, 1]), sound(&[1]));
    let next_to_pictures = Player::new(&both.new, &both.bytes, 1);
    let player = Player::new(&alone.new, &alone.bytes, 0);
    for step in 0..420 {
        let time = f64::from(step) / 1000.0;
        assert_eq!(player.on(time), next_to_pictures.on(time), "at {time}");
    }
    assert_eq!((player.on(0.001), player.on(0.401)), (Some(70), None));
    assert_eq!(alone.plan.tracks(), [1]);
}

#[test]
fn tracks_keep_what_people_know_them_by() {
    let name = element(&[0x53, 0x6E], "Kommentar".as_bytes());
    let german = element(&[0x22, 0xB5, 0x9C], b"ger");
    let swiss = element(&[0x22, 0xB5, 0x9D], b"de-CH");
    let not_default = element(&[0x88], &[0]);
    let entries = [
        aac(&[]),
        aac(&[name, german.clone(), not_default]),
        aac(&[german, swiss]),
    ];
    let puts: Vec<_> = (1..=3).flat_map(|track| frames_of_aac(track, 3)).collect();
    let made = convert(&film(&entries, &puts));
    let tracks = made.new.tracks();
    let languages: Vec<_> = tracks.iter().map(|one| one.language.as_deref()).collect();
    // English is what Matroska means if it says nothing.
    assert_eq!(languages, [Some("eng"), Some("deu"), Some("de-CH")]);
    let names = [0, 1, 2].map(|track| made.mp4(track).handler_name.clone());
    assert_eq!(names[1], "Kommentar");
    let enabled = [0, 1, 2].map(|track| made.mp4(track).enabled);
    assert_eq!(enabled, [true, false, true]);
    assert_eq!(made.plan.caveats(), []);

    // Many programs only read the older place, which has three letters.
    let old: Vec<_> = made.bytes.windows(4).filter(|&at| at == b"mdhd").collect();
    assert_eq!(old.len(), 3);
    let at = made.bytes.windows(4).rposition(|at| at == b"mdhd");
    let packed = &made.bytes[at.expect("three") + 24..][..2];
    // `deu`, in five bits each.
    assert_eq!(packed, [0x10, 0xB5]);

    // A player has nothing else to choose from if that is the only one.
    let made = Made::try_to("new.mp4", &film(&entries, &puts), |source| source.keep([1]));
    assert!(made.expect("it can be made").mp4(0).enabled);
}

/// MP4 has no room for the country.
#[test]
fn a_country_is_lost() {
    let entry = aac(&[element(&[0x22, 0xB5, 0x9C], b"fre-ca")]);
    let made = convert(&film(&[entry], &frames_of_aac(1, 3)));
    assert_eq!(made.new.tracks()[0].language.as_deref(), Some("fra"));
    let lost = Caveat::NotCopied {
        name: "Language".into(),
        count: 1,
    };
    assert_eq!(made.plan.caveats(), [lost]);
}

/// Turns what this crate made of an MP4 file back into one.
fn again(first: &Made) -> Made {
    convert(&Clip(first.bytes.clone()))
}

/// Into Matroska and back.
fn there_and_back(strip: Strip) -> [Made; 2] {
    let clip = Movie::new(1000, [strip]).clip();
    let there = Made::try_to("new.mkv", &clip, all).expect("it can be made");
    let back = again(&there);
    [there, back]
}

/// The header of a FLAC frame of 1024 samples with its checksum.
const FLAC_HEAD: [u8; 6] = [0xFF, 0xF8, 0xA9, 0x18, 0, 7];

/// The other direction is tested against values from the specifications, so what comes out has to be what went
/// in there.
#[test]
fn codecs_keep_their_setup_there_and_back() {
    let avc = [1, 66, 0, 30, 0xFF, 0xE1, 0, 2, 0x67, 66, 1, 0, 1, 0x68];
    let flac = [&[0; 4][..], &codings::flac()].concat();
    let pictures: [(_, _, &[u8]); 2] = [(*b"avc1", *b"avcC", &avc), (*b"av01", *b"av1C", AV1)];
    let is_kept = |strip: Strip, codec: [u8; 4], name: [u8; 4], setup: &[u8]| {
        let [_, back] = there_and_back(strip.with_codec(codec, &atom(name, setup)));
        let entry = back.entry();
        assert_eq!(entry.codec.0, codec);
        assert_eq!(entry.get(Code(name)), Some(setup), "{entry:?}");
        assert_eq!(back.plan.caveats(), []);
    };
    for (codec, name, setup) in pictures {
        is_kept(codings::video(codec, &[]), codec, name, setup);
    }
    // Profile 2, 10-bit 4:2:0 with the full range specified by the entry.
    let mut strip = codings::video(*b"vp09", &[]);
    strip.samples[0].body[..5].copy_from_slice(&[0x92, 0x49, 0x83, 0x42, 0x58]);
    is_kept(strip, *b"vp09", *b"vpcC", codings::VP9);
    let mut strip = codings::sound(*b"fLaC", &[], [0; 4]);
    for sample in &mut strip.samples {
        sample.body[..6].copy_from_slice(&FLAC_HEAD);
    }
    strip.clock = 44_100;
    is_kept(strip, *b"fLaC", *b"dfLa", &flac);
    is_kept(opus(3), *b"Opus", *b"dOps", codings::OPUS);
}

/// Three frames that all start with `head`, as far apart as those of MP3 are.
fn alike(entry: Vec<u8>, head: &[u8]) -> Clip {
    let puts = (0..3).map(|id| Put {
        body: [head, &[0; 9]].concat(),
        ..Put::new(1, 26 * id, 0)
    });
    film(&[entry], &puts.collect::<Vec<_>>())
}

/// Matroska has no setup for these, and MP4 needs one. The bits are laid out as the specifications say.
#[test]
fn setups_are_made_of_the_first_frame() {
    let setup = |entry: Vec<u8>, head: &[u8], name: [u8; 4]| {
        let made = convert(&alike(entry, head));
        let setup = made.entry().get(Code(name)).expect("a setup").to_vec();
        let sound = made.new.tracks()[0].setups[0].sound;
        (setup, sound.map(|sound| (sound.rate, sound.channels)))
    };
    let vp9 = |head: &[u8]| setup(video_as("V_VP9", &[], &[], &[]), head, *b"vpcC").0;
    // A keyframe of profile 0, colors of BT.709 in the limited range.
    let plain = [1, 0, 0, 0, 0, 10, 0x82, 2, 2, 2, 0, 0];
    assert_eq!(vp9(&[0x82, 0x49, 0x83, 0x42, 0x40]), plain);
    // Profile 2 with 12 bits, and the full range.
    let deep = [1, 0, 0, 0, 2, 10, 0xC3, 2, 2, 2, 0, 0];
    assert_eq!(vp9(&[0x92, 0x49, 0x83, 0x42, 0xA8]), deep);

    // 48 kHz, 384 kb/s, version 8, three channels in front, two behind, and one for low frequencies.
    let ac3 = [0x0B, 0x77, 0, 0, 0x1C, 0x40, 0xEB];
    let (dac3, heard) = setup(sound("A_AC3", &[], &[]), &ac3, *b"dac3");
    assert_eq!(dac3, [0x10, 0x3D, 0xC0]);
    assert_eq!(heard, Some((Some(48_000.0), 6)));

    // Layer 3 of MPEG-1 and of MPEG-2, whatever the entry says of them. MP4 does not say which layer it is.
    let mp3 = |head: &[u8]| {
        let made = convert(&alike(sound("A_MPEG/L3", &[], &[]), head));
        let lasts = made.frames(0)[0].lasts;
        let found = &made.new.tracks()[0].setups[0];
        let sound = found.sound.expect("it is sound");
        (found.codec, sound.rate, sound.channels, lasts)
    };
    let expected = (Codec::MpegAudio, Some(44_100.0), 2, 1152);
    assert_eq!(mp3(&[0xFF, 0xFB, 0x90, 0]), expected);
    let expected = (Codec::MpegAudio, Some(22_050.0), 1, 576);
    assert_eq!(mp3(&[0xFF, 0xF3, 0x90, 0xC0]), expected);
}

/// Whether `bytes` has `part` in it.
fn has(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|here| here == part)
}

/// Reading back what was written would not find these, as both sides could be wrong in the same way.
#[test]
fn setups_have_the_bytes_of_the_specifications() {
    // The number of the codec in `esds` follows the length of its part (ISO/IEC 14496-1 table 5).
    let object = |head: &[u8]| {
        let made = convert(&alike(sound("A_MPEG/L3", &[], &[]), head));
        let esds = made.entry().get(Code(*b"esds")).expect("a setup").to_vec();
        let at = esds.iter().position(|&byte| byte == 4).expect("a part");
        let mut rest = esds[at + 1..].iter().skip_while(|byte| **byte >= 0x80);
        (rest.next(), rest.next().copied()).1
    };
    assert_eq!(object(&[0xFF, 0xFB, 0x90, 0]), Some(0x6B));
    assert_eq!(object(&[0xFF, 0xF3, 0x90, 0xC0]), Some(0x69));

    // A frame of AAC needs the one before it.
    let made = convert(&film(&[aac(&[])], &frames_of_aac(1, 3)));
    let settled = [&b"roll"[..], &[0, 0, 0, 2, 0, 0, 0, 1, 0xFF, 0xFF]].concat();
    assert!(has(&made.bytes, &settled));

    // Version 9 of AC-3 has half the rate. The setup has rate 0, version 9, service 0, arrangement 7, a channel
    // for low sounds and bit rate 14, in 2, 5, 3, 3, 1 and 5 bits.
    let ac3 = [0x0B, 0x77, 0, 0, 0x1C, 0x48, 0xEB];
    let made = convert(&alike(sound("A_AC3", &[], &[]), &ac3));
    assert_eq!(made.mp4(0).timing.clock, Clock::per_second(24_000));
    assert_eq!(
        made.entry().get(Code(*b"dac3")),
        Some(&[0x12, 0x3D, 0xC0][..])
    );

    // The bits of a sample of FLAC are in the entry too: two channels, then 24 bits.
    let mut info = codings::flac();
    // Five bits that end four bits into the byte have one less than that.
    info[4 + 12] = info[4 + 12] & 0xFE | 1;
    info[4 + 13] = info[4 + 13] & 0x0F | 0x70;
    let setup = [&b"fLaC"[..], &info].concat();
    let made = convert(&alike(sound("A_FLAC", &setup, &[]), &FLAC_HEAD));
    let sound = [0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 24];
    assert!(has(&made.bytes, &sound));
}

/// MP4 has fewer chroma layouts than VP9. A private setup cannot make a
/// damaged keyframe or a 4:4:0 picture representable.
#[test]
fn vp9_keyframe_colors_must_fit_the_mp4_entry() {
    let clip = |setup: &[u8], head: &[u8]| {
        let entry = video_as("V_VP9", setup, &[], &[]);
        let put = Put {
            body: head.to_vec(),
            ..Put::new(1, 0, 0)
        };
        film(&[entry], &[put])
    };
    let listed = [1, 1, 1, 2, 1, 10, 3, 1, 8, 4, 1, 3];
    let fields = |setup: &[u8], head: &[u8]| {
        let made = convert(&clip(setup, head));
        let body = made.entry().get(Code(*b"vpcC")).expect("a setup");
        (body[4], body[6])
    };

    // A redisplay has no configuration. Profile 1 can also signal sRGB.
    assert_eq!(fields(&listed, &[0xa8]), (1, 0x86));
    assert_eq!(fields(&[], &[0xa2, 0x49, 0x83, 0x42, 0xe0]), (1, 0x87));

    // Reserved chroma codes, inconsistent profiles and an invalid sample
    // depth must not spill into adjacent fields of the entry.
    for (profile, depth, chroma) in [(0, 8, 4), (0, 8, 3), (1, 10, 3), (2, 9, 1), (4, 8, 2)] {
        let facts = [1, 1, profile, 2, 1, 10, 3, 1, depth, 4, 1, chroma];
        assert!(matches!(
            refusal(&clip(&facts, &[0xa8])).1,
            Refusal::Setup(_)
        ));
    }

    // Profile 3, full-range 10-bit 4:2:2, through the last reserved bit.
    let key = [0xb1, 0x24, 0xc1, 0xa1, 0x16, 0];
    assert_eq!(fields(&[], &key), (3, 0xa5));
    for bad in [
        &[0xa2, 0x49, 0x83, 0x42, 0x44][..],   // 4:4:0
        &[0xa2, 0x49, 0x83, 0x42, 0x4c],       // 4:2:0 in profile 1
        &[0xa2, 0x49, 0x83, 0x42, 0x42],       // reserved bit
        &[0xb1, 0x24, 0xc1, 0xa1, 0x16, 0x80], // reserved bit in byte six
        &key[..5],
    ] {
        for setup in [&[][..], &listed] {
            assert!(matches!(refusal(&clip(setup, bad)).1, Refusal::Setup(_)));
        }
    }
}

/// The level of VP9 follows from the size and the rate, which some files only have as the times of the frames.
#[test]
fn vp9_has_the_level_of_its_size_and_rate() {
    let level = |width: u16, height: u16, step: i16, rest: &[Vec<u8>]| {
        let look = [
            element(&[0xB0], &width.to_be_bytes()),
            element(&[0xBA], &height.to_be_bytes()),
        ];
        let look = element(&[0xE0], &look.concat());
        let entry = track(1, "V_VP9", &[], &[look, rest.concat()]);
        let puts = (0..5).map(|id| Put {
            body: vec![0x82, 0x49, 0x83, 0x42, 0x40],
            ..Put::new(1, step * id, 0)
        });
        let made = convert(&film(&[entry], &puts.collect::<Vec<_>>()));
        made.entry().get(Code(*b"vpcC")).expect("a setup")[5]
    };
    let frame = |nanoseconds: u32| [element(&[0x23, 0xE3, 0x83], &nanoseconds.to_be_bytes())];
    // Full HD is 2,073,600 samples, of which level 4 has 83,558,400 a second, and 4.1 has 160,432,128.
    assert_eq!(level(1920, 1080, 33, &frame(33_333_333)), 40);
    assert_eq!(level(1920, 1080, 17, &frame(16_666_667)), 41);
    assert_eq!(level(1920, 1080, 33, &[]), 40);
    assert_eq!(level(1920, 1080, 17, &[]), 41);
    assert_eq!(level(320, 180, 40, &[]), 11);
}

/// A NAL unit after its size, which takes `size_len` bytes.
fn sized(size_len: usize, unit: &[u8]) -> Vec<u8> {
    let size = unit.len().to_be_bytes();
    [&size[size.len() - size_len..], unit].concat()
}

fn count(len: usize) -> u8 {
    len.try_into().expect("there are few")
}

/// A setup of H.264 with these sequence and picture parameter sets.
fn avc(size_len: u8, sequences: &[&[u8]], pictures: &[&[u8]]) -> Vec<u8> {
    let sets = |sets: &[&[u8]]| {
        sets.iter()
            .flat_map(|set| sized(2, set))
            .collect::<Vec<_>>()
    };
    let mut setup = vec![1, 66, 0, 30, 0xFC | (size_len - 1)];
    setup.push(0xE0 | count(sequences.len()));
    setup.extend(sets(sequences));
    setup.push(count(pictures.len()));
    setup.extend(sets(pictures));
    setup
}

/// A setup of H.265 with arrays that start with these bytes and have one unit, or none.
fn hevc(size_len: u8, arrays: &[(u8, bool)]) -> Vec<u8> {
    let mut setup = vec![0; 23];
    (setup[0], setup[21], setup[22]) = (1, size_len - 1, count(arrays.len()));
    for &(start, is_there) in arrays {
        setup.extend([start, 0, is_there.into()]);
        if is_there {
            setup.extend([0, 2, (start & 0x3F) << 1, 1]);
        }
    }
    setup
}

/// The name of an entry, its setup and what is said of it.
type Coded = ([u8; 4], Vec<u8>, Vec<Caveat>);

/// What becomes of a video with this setup and these frames.
fn coded(
    codec: &str,
    setup: &[u8],
    rest: &[Vec<u8>],
    frames: &[Vec<u8>],
) -> Result<Coded, ErrorKind> {
    let puts = (0..).zip(frames).map(|(id, frame)| Put {
        body: frame.clone(),
        ..Put::new(1, 40 * id, 0)
    });
    let film = film(
        &[video_as(codec, setup, &[], rest)],
        &puts.collect::<Vec<_>>(),
    );
    let made = Made::try_to("new.mp4", &film, all)?;
    let entry = made.entry();
    let name = if codec == AVC { *b"avcC" } else { *b"hvcC" };
    let setup = entry.get(Code(name)).expect("a setup").to_vec();
    Ok((entry.codec.0, setup, made.plan.caveats().to_vec()))
}

const AVC: &str = "V_MPEG4/ISO/AVC";
const HEVC: &str = "V_MPEGH/ISO/HEVC";

/// Whether this is the refusal of a setup.
fn is_setup<T>(made: &Result<T, ErrorKind>) -> bool {
    let refused = made.as_ref().err();
    refused.is_some_and(|kind| {
        matches!(
            kind,
            ErrorKind::Refused {
                reason: Refusal::Setup(_),
                ..
            }
        )
    })
}

/// A player that is told so looks for parameter sets between the pictures.
#[test]
fn h265_with_parameter_sets_in_its_frames() {
    let caveat = Caveat::SetupInFrames { track: 0 };
    let (sequence, picture) = ([0x42, 1, 9], [0x26, 1]);
    // The highest bit of an array says that there are no others. Programs get that wrong both ways, and it means
    // nothing for messages (39).
    let mixed = [(0x20, true), (0xA1, true), (0x22, true), (0x27, true)];
    let closed = [(0xA0, true), (0xA1, true), (0xA2, true), (0x27, true)];
    let open = [(0x20, true), (0x21, true), (0x22, true), (0x27, true)];
    for size_len in [2, 3, 4] {
        let convert = |frame: Vec<u8>| {
            let first = sized(size_len.into(), &picture);
            let made = coded(HEVC, &hevc(size_len, &mixed), &[], &[first, frame]);
            made.expect("it can be converted")
        };
        let sized = |unit: &[u8]| sized(size_len.into(), unit);
        // The end of an earlier picture, then this one.
        let plain = [sized(&[0x50, 1]), sized(&picture)].concat();
        let closed = hevc(size_len, &closed);
        assert_eq!(convert(plain), (*b"hvc1", closed, vec![]));
        let sets = [sized(&sequence), sized(&picture)].concat();
        let open = hevc(size_len, &open);
        let expected = (*b"hev1", open, vec![caveat.clone()]);
        assert_eq!(convert(sets), expected);
        // It can't be told, so they may be there.
        let cut_off = sized(&[0x50, 1, 9])[..usize::from(size_len) + 2].to_vec();
        assert_eq!(convert(cut_off), expected);
    }
}

/// An open GOP cut can start with a CRA, then a RASL whose predecessor is
/// missing. That packet stays in decoding order but starts no playback.
#[test]
fn the_first_displayed_picture_anchors_an_open_gop() {
    let clock = Clock::per_second(30_000);
    for size in 1_u8..=4 {
        let setup = hevc(size, &[(0xA0, true), (0xA1, true), (0xA2, true)]);
        let duration = element(&[0x23, 0xE3, 0x83], &33_366_667_u32.to_be_bytes());
        let entry = video_as(HEVC, &setup, &[], &[duration]);
        let nal = |number: u8| sized(size.into(), &[number << 1, 1, 0x80]);
        for (start, leading, visible) in [(21, 8, 0), (16, 9, 0), (21, 6, 1), (19, 7, 1)] {
            let frame = |time, number| Put {
                key: number >= 16,
                body: nal(number),
                ..Put::new(1, time, 0)
            };
            let mut blocks = [
                frame(0, start),
                frame(-33, leading),
                frame(34, 1),
                frame(100, 21),
                frame(67, 8),
                frame(134, 1),
            ];

            // The first slice can follow many prefix units and an in-band set.
            blocks[0].body = [nal(39).repeat(65), nal(33), nal(start)].concat();
            let made = convert(&film(std::slice::from_ref(&entry), &blocks));
            let pts = made.pts(0);
            assert_eq!(pts.len(), blocks.len());
            assert_eq!(pts[0] - pts[1], 1001);
            assert_eq!(pts[3] - pts[4], 1001);
            let length = Span::new(if visible == 0 { 5005 } else { 6006 }, clock);
            assert_plays(&made.edits(0)[0], pts[visible], length);
        }
    }
}

#[test]
fn cuts_in_both_containers_start_at_the_first_displayable_picture() {
    let setup = hevc(4, &[(0xA0, true), (0xA1, true), (0xA2, true)]);
    let duration = element(&[0x23, 0xE3, 0x83], &100_000_000_u32.to_be_bytes());
    for fields in [vec![duration], vec![]] {
        let entry = video_as(HEVC, &setup, &[], &fields);
        let frame = |time, number: u8| Put {
            key: number == 21,
            body: sized(4, &[number << 1, 1, 0x80]),
            ..Put::new(1, time, 0)
        };
        let clip = film(
            &[entry],
            &[frame(0, 21), frame(-100, 8), frame(100, 1), frame(200, 1)],
        );
        for name in ["new.mkv", "new.mp4"] {
            let cut = |from, to| {
                Made::try_to(name, &clip, |source| source.range(millis(from)..millis(to)))
            };
            cut(210, 250).expect("the last picture is still on");
            assert!(
                matches!(cut(310, 350).err(), Some(ErrorKind::NothingPlays)),
                "{name}"
            );
        }
    }
}

fn flagged_track() -> Vec<u8> {
    flagged_duration(100_000_000)
}

fn flagged_duration(nanos: u32) -> Vec<u8> {
    let mut setup = hevc(4, &[(0xa1, true)]);
    setup[22] = 2;
    // PPS 0 with output_flag_present_flag.
    setup.extend([0xa2, 0, 1, 0, 6, 0x44, 1, 0xd1, 0x71, 0xa1, 0x12]);
    let duration = element(&[0x23, 0xe3, 0x83], &nanos.to_be_bytes());
    video_as(HEVC, &setup, &[], &[duration])
}

fn flagged(visible: bool) -> Vec<u8> {
    let flag = if visible { 0xaf } else { 0xad };
    sized(4, &[0x26, 1, flag, 0x84, 0xf0])
}

fn flagged_blocks(blocks: &[Vec<u8>]) -> Clip {
    let mut cluster = element(&[0xe7], &[0]);
    for block in blocks {
        cluster.extend(element(&[0xa3], block));
    }
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &cluster);
    matroska_with("matroska", &[flagged_track()], &cluster)
}

#[test]
fn a_cut_part_way_through_a_lace_uses_the_picture_on_screen() {
    let first = flagged(true);
    let mut second = first.clone();
    *second.last_mut().unwrap() = 0xf1;
    let mut block = vec![0x81, 0, 0, 0x84, 1];
    block.extend(&first);
    block.extend(&second);
    let mut next = vec![0x81, 0, 200, 0x80];
    next.extend(&first);
    let clip = flagged_blocks(&[block, next]);
    for (start, end, count) in [(100, 200, 1), (150, 180, 1), (100, 250, 2)] {
        let made = Made::try_to("new.mkv", &clip, |source| {
            source.range(millis(start)..millis(end))
        })
        .unwrap();
        let frames = crate::remux::frames(&made.bytes);
        assert_eq!(frames.len(), count);
        assert_eq!(frames[0].1, Some(0));
        assert!(frames[0].3);
        assert_eq!(frames[0].4, second);
        if start == 150 {
            assert_eq!(frames[0].2, Some(30_000_000));
        }
    }
}

#[test]
fn fractional_ticks_do_not_hide_the_start_of_a_laced_picture() {
    let mut second = flagged(true);
    *second.last_mut().unwrap() = 0xf1;
    let mut block = vec![0x81, 0, 0, 0x84, 1];
    block.extend(flagged(true));
    block.extend(&second);
    let cluster = [element(&[0xe7], &[0]), element(&[0xa3], &block)].concat();
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &cluster);
    let clip = matroska_with("matroska", &[flagged_duration(33_333_333)], &cluster);
    let cut = Made::try_to("new.mkv", &clip, |source| {
        source.range(millis(50)..millis(60))
    })
    .unwrap();
    let frames = crate::remux::frames(&cut.bytes);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].2, Some(10_000_000));
    assert_eq!(frames[0].4, second);
    let whole = Made::try_to("new.mkv", &clip, |source| source.range(millis(0)..)).unwrap();
    let frames = crate::remux::frames(&whole.bytes);
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[1].1, Some(33_333_333));
}

#[test]
fn a_lace_retains_each_random_access_picture() {
    let mut block = vec![0x81, 0, 0, 0x84, 1];
    block.extend(flagged(true));
    block.extend(flagged(true));
    let mut next = vec![0x81, 0, 200, 0x80];
    next.extend(flagged(true));
    let clip = flagged_blocks(&[block, next]);
    let cut = Made::try_to("new.mkv", &clip, |source| source.range(..millis(250))).unwrap();
    let frames = crate::remux::frames(&cut.bytes);
    assert!(frames[1].3);
}

#[test]
fn the_last_displayable_frame_of_a_lace_can_outlast_its_default_duration() {
    let mut block = vec![0x81, 0, 0, 0x84, 1];
    block.extend(flagged(true));
    block.extend(flagged(false));
    let clip = flagged_blocks(std::slice::from_ref(&block));
    for start in [0, 100] {
        let cut = Made::try_to("new.mkv", &clip, |source| {
            source.range(millis(start)..millis(150))
        })
        .unwrap();
        let frames = crate::remux::frames(&cut.bytes);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].2, Some((150 - start) * 1_000_000));
        assert_eq!(frames[0].4, flagged(true));
    }
    let mut next = vec![0x81, 0, 200, 0x80];
    next.extend(flagged(true));
    let clip = flagged_blocks(&[block, next]);
    let cut = Made::try_to("new.mkv", &clip, |source| {
        source.range(millis(150)..millis(250))
    })
    .unwrap();
    let frames = crate::remux::frames(&cut.bytes);
    assert_eq!(frames[0].1, Some(0));
    assert_eq!(frames.last().unwrap().1, Some(50_000_000));
}

#[test]
fn a_container_invisible_picture_does_not_replace_the_one_on_screen() {
    let blocks = [0, 100, 200].map(|at| {
        let mut block = vec![0x81, 0, at, if at == 100 { 0x88 } else { 0x80 }];
        let mut frame = flagged(true);
        *frame.last_mut().unwrap() = at;
        block.extend(frame);
        block
    });
    let clip = flagged_blocks(&blocks);
    let cut = Made::try_to("new.mkv", &clip, |source| {
        source.range(millis(100)..millis(200))
    })
    .unwrap();
    let frames = crate::remux::frames(&cut.bytes);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].4.last(), Some(&0));
}

#[test]
fn whole_fragments_need_an_independent_configuration_at_each_start() {
    let original = [0x44, 1, 0xd1, 0x71, 0xa1, 0x12];
    let changed = [0x44, 1, 0xc1, 0x71, 0xa1, 0x12];
    let mut setup = hevc(4, &[(0xa1, true)]);
    setup[22] = 2;
    setup.extend([0x22, 0, 1, 0, 6]);
    setup.extend(original);
    let duration = element(&[0x23, 0xe3, 0x83], &100_000_000_u32.to_be_bytes());
    let track = video_as(HEVC, &setup, &[], &[duration]);
    let frame = |time, set: Option<&[u8]>| {
        let mut body = set.map_or_else(Vec::new, |pps| sized(4, pps));
        body.extend(flagged(true));
        Put {
            body,
            ..Put::new(1, time, 0)
        }
    };
    for (set, expected) in [(&original, 4), (&changed, 3)] {
        let clip = film(
            std::slice::from_ref(&track),
            &[
                frame(0, Some(set)),
                frame(100, None),
                frame(200, Some(&original)),
                frame(300, None),
            ],
        );
        let made = Made::try_plan("new.mp4", &clip, |source, to| {
            all(source)
                .plan_as(media::Container::Mp4 {
                    fragments: Some(millis(100)),
                })?
                .named(to)
        })
        .unwrap();
        assert_eq!(
            made.bytes.windows(4).filter(|w| *w == b"moof").count(),
            expected
        );
    }
}

#[test]
fn a_hidden_frame_at_the_start_of_a_lace_does_not_move_the_cut() {
    let mut block = vec![0x81, 0, 0, 0x84, 1];
    block.extend(flagged(false));
    block.extend(flagged(true));
    let cluster = [element(&[0xe7], &[0]), element(&[0xa3], &block)].concat();
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &cluster);
    let clip = matroska_with("matroska", &[flagged_track()], &cluster);
    let made = Made::try_to("new.mkv", &clip, |source| source.range(..millis(50))).unwrap();
    let back = convert(&Clip(made.bytes));
    assert_eq!(back.pts(0).len(), 2);
    assert_plays(
        &back.edits(0)[0],
        back.pts(0)[1],
        Span::new(50, Clock::per_second(1000)),
    );
}

#[test]
fn cutting_in_a_hidden_interval_keeps_the_picture_on_screen() {
    let puts = [true, false, true]
        .into_iter()
        .zip([0, 100, 200])
        .map(|(shown, time)| Put {
            key: true,
            body: flagged(shown),
            ..Put::new(1, time, 0)
        })
        .collect::<Vec<_>>();
    let clip = film(&[flagged_track()], &puts);
    for fragments in [None, Some(millis(100))] {
        let cut = Made::try_plan("new.mp4", &clip, |source, to| {
            source
                .range(millis(100)..millis(200))
                .plan_as(media::Container::Mp4 { fragments })?
                .named(to)
        })
        .unwrap();
        assert!(
            cut.bytes
                .windows(flagged(true).len())
                .any(|data| data == flagged(true))
        );
    }
}

#[test]
fn copying_from_an_idr_still_needs_earlier_in_band_sets() {
    let pps = [0x44, 1, 0xc1, 0x71, 0xa1, 0x12];
    for width in 1..=4 {
        let setup = hevc(width, &[(0xA0, true), (0xA1, true), (0xA2, true)]);
        let duration = element(&[0x23, 0xE3, 0x83], &100_000_000_u32.to_be_bytes());
        let entry = video_as(HEVC, &setup, &[], &[duration]);
        let frame = |time, with_set: bool| {
            let mut body = Vec::new();
            if with_set {
                body.extend(sized(width.into(), &pps));
            }
            body.extend(sized(width.into(), &[0x26, 1, 0x80]));
            Put {
                key: true,
                body,
                ..Put::new(1, time, 0)
            }
        };
        for (again, count) in [(false, 2), (true, 1)] {
            let clip = film(
                std::slice::from_ref(&entry),
                &[frame(0, true), frame(100, again)],
            );
            for name in ["new.mp4", "new.mkv"] {
                let cut = Made::try_to(name, &clip, |source| source.range(millis(100)..)).unwrap();
                assert!(
                    cut.bytes.windows(pps.len()).any(|part| part == pps),
                    "{name}"
                );
                let back = if name == "new.mp4" {
                    cut
                } else {
                    convert(&Clip(cut.bytes))
                };
                assert_eq!(back.frames(0).len(), count, "{name}");
            }
        }
    }
}

#[test]
fn a_cut_before_a_broken_link_omits_its_earlier_dated_leading_picture() {
    let setup = hevc(4, &[(0xA0, true), (0xA1, true), (0xA2, true)]);
    let duration = element(&[0x23, 0xE3, 0x83], &100_000_000_u32.to_be_bytes());
    let frame = |time, number: u8| Put {
        key: number >= 16,
        body: sized(4, &[number << 1, 1, 0x80]),
        ..Put::new(1, time, 0)
    };
    for fields in [vec![duration], vec![]] {
        for access in [16, 21] {
            let mut last = frame(100, 1);
            if access == 21 {
                last.body.extend(sized(4, &[0x48, 1, 0x80]));
            }
            let entry = video_as(HEVC, &setup, &[], &fields);
            let clip = film(
                &[entry],
                &[
                    frame(0, 19),
                    last,
                    frame(300, access),
                    frame(200, 9),
                    frame(400, 1),
                ],
            );
            let cut = Made::try_to("new.mkv", &clip, |source| source.range(..millis(300))).unwrap();
            let back = convert(&Clip(cut.bytes));
            let pts = back.pts(0);
            assert_eq!(pts.len(), 2);
            assert_plays(
                &back.edits(0)[0],
                pts[0],
                Span::new(300, Clock::per_second(1000)),
            );
        }
    }
}

/// Many programs repeat the parameter sets of the setup in every keyframe, which changes nothing.
#[test]
fn h264_with_parameter_sets_in_its_frames() {
    let caveat = Caveat::SetupInFrames { track: 0 };
    for size_len in [1, 2, 3, 4] {
        // The second is for the pictures of the other eye.
        let setup = avc(size_len, &[&[0x67, 66], &[0x6F, 1]], &[&[0x68]]);
        let convert = |units: &[&[u8]]| {
            let units = units.iter().flat_map(|unit| sized(size_len.into(), unit));
            let made = coded(AVC, &setup, &[], &[units.collect()]);
            let (name, stored, caveats) = made.expect("it can be converted");
            assert_eq!(stored, setup);
            (name, caveats)
        };
        let [first, second, picture] = [&[0x67, 66][..], &[0x68], &[0x65, 1]];
        let same = (*b"avc1", vec![]);
        assert_eq!(convert(&[picture]), same);
        assert_eq!(convert(&[first, second, picture]), same);
        let changed = (*b"avc3", vec![caveat.clone()]);
        for other in [&[0x67, 77][..], &[0x68, 1]] {
            assert_eq!(convert(&[first, other, picture]), changed);
            // Each of two fields can have its own.
            assert_eq!(convert(&[first, picture, other, picture]), changed);
        }
        // There is an end to looking for them.
        let message: &[u8] = &[6, 1];
        assert_eq!(convert(&vec![message; 70]), same);
    }
}

/// `avc3` and `hev1` tracks of MP4 files can have all of them in the frames, and other programs copy such setups.
#[test]
fn parameter_sets_in_the_frames_only() {
    let caveat = Caveat::SetupInFrames { track: 0 };
    let with_sets = |units: [&[u8]; 3]| vec![units.map(|unit| sized(4, unit)).concat()];
    let in_frames = with_sets([&[0x67, 66], &[0x68], &[0x65, 1]]);
    for setup in [
        avc(4, &[], &[]),
        avc(4, &[&[0x67, 66]], &[]),
        avc(4, &[], &[&[0x68]]),
    ] {
        let made = coded(AVC, &setup, &[], &in_frames).expect("the frames have them");
        assert_eq!(made, (*b"avc3", setup.clone(), vec![caveat.clone()]));
        assert!(is_setup(&coded(AVC, &setup, &[], &[sized(4, &[0x65, 1])])));
    }
    let in_frames = with_sets([&[0x42, 1], &[0x44, 1], &[0x26, 1]]);
    for arrays in [
        &[][..],
        &[(0x20, false), (0x21, false), (0x22, false)],
        &[(0x20, true), (0x21, true)],
        &[(0x20, true), (0x22, true)],
    ] {
        let setup = hevc(4, arrays);
        let made = coded(HEVC, &setup, &[], &in_frames).expect("the frames have them");
        assert_eq!(made, (*b"hev1", setup.clone(), vec![caveat.clone()]));
        assert!(is_setup(&coded(HEVC, &setup, &[], &[sized(4, &[0x26, 1])])));
    }
}

/// The setup of Dolby Vision for this profile, whose pictures are compatible with this.
fn dolby(profile: u8, compatible: u8) -> Vec<u8> {
    let mut setup = vec![0; 24];
    (setup[0], setup[2], setup[4]) = (1, profile << 1, compatible << 4);
    // It is of level 6, and has the pictures and what improves them.
    setup[3] = 0b0011_0101;
    setup
}

/// What extends a track: its kind, and data for all of it.
fn extends(kind: &[u8], data: &[u8]) -> Vec<u8> {
    let parts = [element(&[0x41, 0xE7], kind), element(&[0x41, 0xED], data)].concat();
    element(&[0x41, 0xE4], &parts)
}

/// Without its setup, the pictures of some have wrong colors, and others lose what makes them better.
#[test]
fn dolby_vision_stays() {
    let hevc = hevc(4, &[(0xA0, true), (0xA1, true), (0xA2, true)]);
    let convert = |codec: &str, setup: &[u8], extensions: &[Vec<u8>]| {
        let put = Put {
            body: vec![0, 0, 0, 2, 0x26, 1],
            ..Put::new(1, 0, 0)
        };
        convert(&film(&[video_as(codec, setup, &[], extensions)], &[put]))
    };
    let h265 = HEVC;
    for (codec, setup, name, profile, compatible, expected) in [
        (h265, &hevc[..], b"dvcC", 5, 0, b"dvh1"),
        (h265, &hevc, b"dvvC", 8, 1, b"hvc1"),
        (h265, &hevc, b"dvcC", 7, 6, b"hvc1"),
        ("V_AV1", AV1, b"dvvC", 10, 0, b"dav1"),
        ("V_AV1", AV1, b"dvvC", 10, 1, b"av01"),
    ] {
        let dolby = dolby(profile, compatible);
        let made = convert(codec, setup, &[extends(name, &dolby)]);
        assert_eq!(made.entry().codec.0, *expected, "profile {profile}");
        assert_eq!(made.entry().get(Code(*name)), Some(&dolby[..]));
        assert_eq!(made.plan.caveats(), []);
    }

    // Its frames may have parameter sets as well.
    let frame = [sized(4, &[0x42, 1, 9]), sized(4, &[0x26, 1])].concat();
    let made = coded(h265, &hevc, &[extends(b"dvcC", &dolby(5, 0))], &[frame]);
    assert_eq!(made.expect("it can be converted").0, *b"dvhe");
    // The second view of a film in 3D has its own setup.
    let made = convert(
        AVC,
        &avc(4, &[&[0x67]], &[&[0x68]]),
        &[extends(b"avcE", &[1, 2])],
    );
    assert_eq!(made.entry().get(Code(*b"avcE")), Some(&[1, 2][..]));
    assert_eq!(made.plan.caveats(), []);

    // The setup of a second layer goes with that of the first. HDR10+ is beside each frame, where MP4 has no
    // room for it, and there is not enough of the last.
    let extensions = [
        extends(b"dvcC", &dolby(7, 6)),
        extends(b"hvcE", &hevc),
        extends(&[4], &[]),
        extends(b"dvvC", &[1, 0, 16, 0]),
    ];
    let made = convert(h265, &hevc, &extensions);
    assert_eq!(made.entry().get(Code(*b"hvcE")), Some(&hevc[..]));
    let lost = Caveat::NotCopied {
        name: "BlockAdditionMapping".into(),
        count: 2,
    };
    assert_eq!(made.plan.caveats(), [lost]);
}

/// The colors of a track with these numbers, and what else is said of them.
fn colors(rest: &[Vec<u8>]) -> Vec<u8> {
    let numbers = [0xB1, 0xBA, 0xBB].map(|id| element(&[0x55, id], &[1]));
    element(&[0x55, 0xB0], &[numbers.concat(), rest.concat()].concat())
}

/// An MP4 file can't leave open which values stand for black and white.
#[test]
fn a_range_that_is_not_stated() {
    let nclx = |range: u8| [&b"nclx"[..], &[0, 1, 0, 1, 0, 1, range]].concat();
    let range = |stored: u8| element(&[0x55, 0xB9], &[stored]);
    let assumed = Caveat::RangeAssumed { track: 0 };
    let made = |codec: &str, setup: &[u8], look: &[u8], head: &[u8]| {
        convert(&alike(video_as(codec, setup, look, &[]), head))
    };
    for (stored, expected, caveats) in [
        (vec![], 0, vec![assumed]),
        (range(1), 0, vec![]),
        (range(2), 0x80, vec![]),
    ] {
        let made = made("V_AV1", AV1, &colors(&[stored]), &[]);
        assert_eq!(made.entry().get(Code(*b"colr")), Some(&nclx(expected)[..]));
        assert_eq!(made.plan.caveats(), caveats);
    }
    // The frames of VP9 say it, here of all values and then not.
    for (last, expected) in [(0x50, 0x80), (0x40, 0)] {
        let head = [0x82, 0x49, 0x83, 0x42, last];
        let made = made("V_VP9", &[], &colors(&[]), &head);
        assert_eq!(made.entry().get(Code(*b"colr")), Some(&nclx(expected)[..]));
        let format = made.entry().get(Code(*b"vpcC")).expect("a setup")[6];
        assert_eq!(format, 0x82 | (expected >> 7));
        assert_eq!(made.plan.caveats(), []);
    }
}

/// The samples of color may be between those of brightness, which only the setup of VP9 has a number for.
#[test]
fn vp9_says_where_its_colors_are() {
    let chroma = |across: u8, down: u8| {
        let siting = [
            element(&[0x55, 0xB7], &[across]),
            element(&[0x55, 0xB8], &[down]),
            element(&[0x55, 0xB9], &[1]),
        ];
        let look = colors(&siting);
        let head = [0x82, 0x49, 0x83, 0x42, 0x40];
        let made = convert(&alike(video_as("V_VP9", &[], &look, &[]), &head));
        let format = made.entry().get(Code(*b"vpcC")).expect("a setup")[6];
        ((format & 0b1110) >> 1, made.plan.caveats().to_vec())
    };
    assert_eq!(chroma(0, 0), (1, vec![]));
    assert_eq!(chroma(1, 1), (1, vec![]));
    assert_eq!(chroma(1, 2), (0, vec![]));
    let lost = Caveat::NotCopied {
        name: "ChromaSitingHorz".into(),
        count: 1,
    };
    assert_eq!(chroma(2, 2), (1, vec![lost]));

    // Some files list what players have to know, which is what their setup said before. That stays, whatever
    // else is said of the colors.
    let halfway = [
        element(&[0x55, 0xB7], &[1]),
        element(&[0x55, 0xB8], &[2]),
        element(&[0x55, 0xB9], &[1]),
    ];
    let look = colors(&halfway);
    // This frame says that it uses all values, and the track says that it does not.
    let head = [0x82, 0x49, 0x83, 0x42, 0x50];
    let made = convert(&alike(video_as("V_VP9", &[4, 1, 1], &look, &[]), &head));
    let format = made.entry().get(Code(*b"vpcC")).expect("a setup")[6];
    assert_eq!(format, 0x82);
    assert_eq!(made.plan.caveats(), []);

    // An MP4 file says it in its setup only.
    for (chroma, expected) in [(0, Siting::Half), (1, Siting::Unspecified)] {
        let setup = [1, 0, 0, 0, 0, 10, 0x80 | (chroma << 1), 1, 1, 1, 0, 0];
        let mut strip = codings::video(*b"vp09", &[]);
        strip.samples[0].body[..5].copy_from_slice(&[0x82, 0x49, 0x83, 0x42, 0x40]);
        let strip = strip.with_codec(*b"vp09", &atom(*b"vpcC", &setup));
        let [there, back] = there_and_back(strip);
        let Stored::Matroska(stored) = there.new.stored() else {
            panic!("it is not a Matroska file");
        };
        let video = stored.tracks[0].video.as_ref();
        let color = video.and_then(|video| video.color);
        assert_eq!(color.expect("colors").down, expected);
        assert_eq!(back.entry().get(Code(*b"vpcC")), Some(&setup[..]));
    }
}

/// The other direction was compared with what ffmpeg reads of both.
#[test]
fn pictures_look_the_same_there_and_back() {
    let float = |id: u8, value: f32| element(&[0x76, id], &value.to_be_bytes());
    let turned = |yaw, roll| {
        element(
            &[0x76, 0x70],
            &[float(0x73, yaw), float(0x75, roll)].concat(),
        )
    };
    let shown = |width: u16, height: u16| {
        [
            element(&[0x54, 0xB0], &width.to_be_bytes()),
            element(&[0x54, 0xBA], &height.to_be_bytes()),
        ]
        .concat()
    };
    let crop: Vec<_> = [(0xAA, 4), (0xBB, 6), (0xCC, 3), (0xDD, 7)].into();
    let crop: Vec<_> = crop
        .iter()
        .flat_map(|&(id, by)| element(&[0x54, id], &[by]))
        .collect();
    let part = |id: u8, value: f32| element(&[0x55, id], &value.to_be_bytes());
    let light = [
        part(0xD1, 0.68),
        part(0xD2, 0.32),
        part(0xD3, 0.265),
        part(0xD4, 0.69),
        part(0xD5, 0.15),
        part(0xD6, 0.06),
        part(0xD7, 0.3127),
        part(0xD8, 0.329),
        part(0xD9, 1000.0),
        part(0xDA, 0.005),
    ];
    let colors = [
        element(&[0x55, 0xB1], &[9]),
        element(&[0x55, 0xB9], &[1]),
        element(&[0x55, 0xBA], &[16]),
        element(&[0x55, 0xBB], &[9]),
        element(&[0x55, 0xBC], &[3, 0xE8]),
        element(&[0x55, 0xBD], &[1, 0x90]),
        element(&[0x55, 0xD0], &light.concat()),
    ];
    let looks = [
        vec![],
        shown(213, 90),
        shown(160, 120),
        [crop.clone(), shown(150, 80)].concat(),
        [crop, shown(300, 80), turned(0.0, 90.0)].concat(),
        turned(0.0, -90.0),
        turned(0.0, 180.0),
        turned(180.0, 0.0),
        element(&[0x55, 0xB0], &colors.concat()),
    ];
    for look in looks {
        let clip = film(&[video_as("V_AV1", AV1, &look, &[])], &[Put::new(1, 0, 0)]);
        let made = convert(&clip);
        assert_eq!(made.plan.caveats(), []);
        let back = Made::try_to("new.mkv", &Clip(made.bytes.clone()), all).expect("it can be made");
        let Stored::Matroska(source) = made.source.stored() else {
            panic!("it is Matroska");
        };
        let [before, after] = [source.tracks[0].video, back.matroska()[0].video];
        let [before, after] = [before, after].map(|video| video.expect("it is video"));
        assert_eq!((before.width, before.crop), (after.width, after.crop));
        assert_eq!(before.projection, after.projection);
        assert_eq!(
            before.display.filter(
                |_| before.cropped() != before.display.map(|shown| (shown.width, shown.height))
            ),
            after.display
        );
        // What is stored in 50,000ths is not the same to the last digit.
        let numbers = |video: &Video| {
            let mut color = video.color?;
            let near = |number: &mut f64| *number = (*number * 20_000.0).round() / 20_000.0;
            let gamut = color.gamut.as_mut()?;
            for point in [
                &mut gamut.red,
                &mut gamut.green,
                &mut gamut.blue,
                &mut gamut.white,
            ] {
                point.iter_mut().for_each(near);
            }
            let luminance = color.luminance.as_mut()?;
            near(&mut luminance.min);
            Some(color)
        };
        assert_eq!(numbers(&before), numbers(&after));
        assert_eq!(before.color.is_some(), after.color.is_some());
    }

    // An aspect ratio has no size, so the height stays.
    let ratio = [shown(4, 3), element(&[0x54, 0xB2], &[3])].concat();
    let made = convert(&film(
        &[video_as("V_AV1", AV1, &ratio, &[])],
        &[Put::new(1, 0, 0)],
    ));
    let track = made.mp4(0);
    assert_eq!((track.width, track.height), (120.0, 90.0));
    assert_eq!(made.entry().get(Code(*b"pasp")), Some(&words(&[3, 4])[..]));
}

#[test]
fn everything_that_is_lost_is_named() {
    let float = |value: f32| value.to_be_bytes();
    let info = [
        element(&[0x7B, 0xA9], b"Holidays"),
        element(&[0x44, 0x61], &[0; 8]),
        element(&[0x73, 0xA4], &[7; 16]),
        element(&[0x42, 0x01], b"?"),
    ];
    // Turned by an eighth of a circle.
    let turn = element(&[0x76, 0x70], &element(&[0x76, 0x75], &float(45.0)));
    let look = [turn, element(&[0x53, 0xC0], &[1])].concat();
    let of_track = [
        element(&[0x55, 0xAA], &[1]),
        element(&[0x22, 0xB5, 0x9C], b"english"),
        element(&[0x42, 0x02], b"?"),
    ];
    let mut invisible = Put::new(1, 40, 1).stored();
    // The flags follow the ID, the size, the number of the track and the time.
    invisible[9 + 3] |= 0x08;
    let blocks = [Put::new(1, 0, 0).stored(), invisible].concat();
    let rest = [
        element(&[0x10, 0x43, 0xA7, 0x70], &[]),
        element(
            &[0x1F, 0x43, 0xB6, 0x75],
            &[element(&[0xE7], &[0]), blocks].concat(),
        ),
        element(&[0x12, 0x54, 0xC3, 0x67], &[]),
    ];
    let entry = video_as("V_AV1", AV1, &look, &of_track);
    let made = convert(&matroska_about(
        "matroska",
        &info.concat(),
        &[entry],
        &rest.concat(),
    ));
    let caveats = made.plan.caveats().iter();
    let names = caveats.map(|caveat| match caveat {
        Caveat::NotCopied { name, count: 1 } => name.clone(),
        other => panic!("{other:?}"),
    });
    let mut names: Vec<_> = names.collect();
    names.sort();
    let expected = [
        "AlphaMode",
        "Chapters",
        "DateUTC",
        "FlagForced",
        "Language",
        "Projection",
        "Tags",
        "Title",
        "element 0x4201",
        "element 0x4202",
        "marks of invisible frames",
    ];
    assert_eq!(names, expected);
}

/// What is said to be done to all frames of a track.
fn packed(kind: u8, by: &[u8]) -> Vec<u8> {
    let parts = [element(&[0x50, 0x33], &[kind]), by.to_vec()].concat();
    element(&[0x6D, 0x80], &element(&[0x62, 0x40], &parts))
}

#[test]
fn files_that_can_not_be_converted() {
    let puts = frames_of_aac(1, 3);
    let refused = |entry: Vec<u8>| {
        let (track, reason) = refusal(&film(&[entry], &puts));
        assert_eq!(track, Some(0));
        reason
    };
    let stripped = element(&[0x42, 0x54], &[3]);
    let stripped = element(
        &[0x50, 0x34],
        &[stripped, element(&[0x42, 0x55], b"\0")].concat(),
    );
    assert_eq!(refused(aac(&[packed(0, &stripped)])), Refusal::Packed);
    let zlib = element(&[0x50, 0x34], &element(&[0x42, 0x54], &[0]));
    assert_eq!(refused(aac(&[packed(0, &zlib)])), Refusal::Packed);
    let aes = element(&[0x50, 0x35], &element(&[0x47, 0xE1], &[5]));
    assert_eq!(refused(aac(&[packed(1, &aes)])), Refusal::Encrypted);

    let codec = |name: &str| Refusal::Codec(name.into());
    assert_eq!(refused(sound("A_WHAT", &[], &[])), codec("A_WHAT"));
    assert_eq!(
        refused(video_as("V_VP8", &[], &[], &[])),
        codec("VP8 (V_VP8)")
    );
    let text = refused(entry(17, "S_TEXT/UTF8"));
    assert_eq!(text, codec("SubRip (S_TEXT/UTF8)"));

    // Setups that are missing or damaged, or frames that do not say what is missing.
    for (name, setup) in [
        ("A_AAC", &[][..]),
        ("A_OPUS", b"OpusHead\x01\x02"),
        ("A_OPUS", b"OpusHead\x10\x02\x38\x01\x80\xBB\0\0\0\0\0"),
        // Three channels without a mapping.
        ("A_OPUS", b"OpusHead\x01\x03\x38\x01\x80\xBB\0\0\0\0\0"),
        ("A_FLAC", b"fLaC"),
        // The first block is as long as it has to be, but says that it is not.
        ("A_FLAC", &[&b"fLaC\0\0\0\x23"[..], &[0x0A; 40]].concat()),
        ("A_AC3", &[]),
        ("A_MPEG/L3", &[]),
    ] {
        let reason = refused(sound(name, setup, &[]));
        assert!(matches!(reason, Refusal::Setup(_)), "{name}: {reason:?}");
    }
    for name in ["V_AV1", "V_VP9", "V_MPEG4/ISO/AVC", "V_MPEGH/ISO/HEVC"] {
        let reason = refused(video_as(name, &[], &[], &[]));
        assert!(matches!(reason, Refusal::Setup(_)), "{name}: {reason:?}");
    }

    let pictures = |name: &str, setup: &[u8]| {
        let made = Made::try_to(
            "new.mp4",
            &film(&[video_as(name, setup, &[], &[])], &puts),
            all,
        );
        made.map(|_| ())
    };
    let avc = [1, 66, 0, 30, 0xFF, 0xE1, 0, 2, 0x67, 66, 1, 0, 1, 0x68];
    let hevc = hevc(4, &[(0xA0, true), (0xA1, true), (0xA2, true)]);
    // A sequence header of three bytes.
    let av1 = [AV1, &[0x0A, 3, 1, 2, 3]].concat();
    // One with an extension and a size of two bytes, then one that goes to the end.
    let long = [AV1, &[0x0E, 0, 0x82, 0, 1, 2, 0x08, 1]].concat();
    assert!(pictures("V_AV1", &long).is_ok());
    assert!(pictures("V_AV1", &long[..9]).is_err());

    // A copy has to preserve every unit, including those after the first sequence header.
    for tail in [&[0x0C][..], &[0xAA, 0], &[0x2A, 1]] {
        let malformed = [&av1[..], tail].concat();
        let problem = pictures("V_AV1", &malformed).expect_err("broken unit");
        assert!(is_setup::<()>(&Err(problem)));
    }
    for (name, setup) in [
        ("V_MPEG4/ISO/AVC", &avc[..]),
        ("V_MPEGH/ISO/HEVC", &hevc),
        ("V_AV1", AV1),
        ("V_AV1", &av1),
    ] {
        assert!(pictures(name, setup).is_ok(), "{name}");
        // Another version, and one that is cut short.
        let other = [&[setup[0] ^ 2], &setup[1..]].concat();
        for bad in [&other, &setup[..setup.len() - 1]] {
            let refused = pictures(name, bad).expect_err(name);
            assert!(is_setup::<()>(&Err(refused)), "{name}");
        }
    }
    // Start codes instead of sizes, and a unit that is no parameter set.
    let start_codes = [0, 0, 0, 1, 0x67, 66, 0, 30, 0, 0, 0, 1, 0x68, 1];
    let mut no_set = avc;
    no_set[8] = 0x65;
    for bad in [start_codes, no_set] {
        assert!(pictures("V_MPEG4/ISO/AVC", &bad).is_err());
    }

    // A block that says how all later ones are coded.
    let mut group = element(&[0xA1], &[0x81, 0, 0, 0, 1, 2, 3, 4]);
    group.extend(element(&[0xA4], AAC));
    let blocks = [element(&[0xE7], &[0]), element(&[0xA0], &group)].concat();
    let cluster = element(&[0x1F, 0x43, 0xB6, 0x75], &blocks);
    let state = matroska_with("matroska", &[aac(&[])], &cluster);
    let expected = Refusal::Matroska(WriteError::CodecState);
    assert_eq!(refusal(&state), (Some(0), expected));
    let nothing = Made::try_to("new.mp4", &film(&[aac(&[])], &[]), all);
    assert!(matches!(nothing.err(), Some(ErrorKind::NoFrames)));
}

/// Those that are neither pictures nor sound are left out for now, and so are those without frames.
#[test]
fn tracks_that_are_left_out_are_named() {
    let entries = [aac(&[]), entry(17, "S_TEXT/UTF8"), aac(&[])];
    let mut puts = frames_of_aac(1, 3);
    puts.push(Put::new(2, 0, 0));
    let made = convert(&film(&entries, &puts));
    assert_eq!((made.new.tracks().len(), made.plan.tracks()), (1, &[0][..]));
    let codec = String::from("SubRip (S_TEXT/UTF8)");
    let expected = [
        Caveat::LeftOut { track: 2 },
        Caveat::Unsupported { track: 1, codec },
    ];
    assert_eq!(made.plan.caveats(), expected);
}

/// The track, the time in milliseconds and the number of each frame of `strip`, as a program would store them.
fn puts_of(strip: &Strip, track: u8, late: i64) -> Vec<Put> {
    let mut dts = 0;
    let mut times = Vec::new();
    for sample in &strip.samples {
        times.push(dts + i64::from(sample.shift));
        dts += i64::from(sample.duration);
    }
    let first = times.iter().copied().min().unwrap_or(0);
    let clock = i64::from(strip.clock);
    let puts = (0..)
        .zip(times)
        .zip(&strip.samples)
        .map(|((id, pts), sample)| {
            let time = ((pts - first) * 1000 + clock / 2) / clock + late;
            Put {
                key: sample.is_key,
                ..Put::new(track, i16::try_from(time).expect("small"), id)
            }
        });
    puts.collect()
}

/// Sound in pieces: how many milliseconds there are before each, and how many frames of 10 ms it has.
fn pieces() -> impl Strategy<Value = Vec<(i16, u32)>> {
    collection::vec((prop_oneof![Just(0), 30..400_i16], 1..60_u32), 1..5)
}

fn puts_of_pieces(track: u8, pieces: &[(i16, u32)]) -> Vec<Put> {
    let mut start = 0;
    let mut puts = Vec::new();
    for &(gap, count) in pieces {
        start += gap;
        for _ in 0..count {
            let id = u32::try_from(puts.len()).expect("few");
            puts.push(Put::new(track, start, id));
            start += 10;
        }
    }
    puts
}

/// Which frame of a track of the source started last at a time in milliseconds. Several can start at once, and any
/// of them will do.
fn latest(puts: &[Put], time: f64) -> Vec<&Put> {
    let starts = puts.iter().map(|put| put.time);
    let latest = starts.filter(|&start| f64::from(start) <= time).max();
    let puts = puts.iter().filter(|put| Some(put.time) == latest);
    puts.collect()
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// Every picture and all sound is on when it was in the source, whatever part of that is taken.
    #[test]
    fn a_converted_file_plays_like_the_source(
        video_strip in pictures(),
        pieces in pieces(),
        late in [0..500_i16, 0..500_i16],
        range in option::of((0..1500_u64, option::of(1..1500_u64))),
    ) {
        let video_puts = puts_of(&vp8(video_strip), 1, late[0].into());
        let mut sound_puts = puts_of_pieces(2, &pieces);
        for put in &mut sound_puts {
            put.time += late[1];
        }
        // The first 6.5 ms are never heard.
        let delay = element(&[0x56, 0xAA], &6_500_000_u32.to_be_bytes());
        let entries = [video(&[]), sound("A_OPUS", OPUS, &[delay])];
        let mut puts = [video_puts.clone(), sound_puts.clone()].concat();
        puts.sort_by_key(|put| put.time);
        // The order of the pictures is that of decoding.
        let mut next = video_puts.iter();
        for put in puts.iter_mut().filter(|put| put.track == 1) {
            put.clone_from(next.next().expect("as many"));
        }
        let clip = film(&entries, &puts);
        let made = Made::try_to("new.mp4", &clip, |source| match range {
            None => all(source),
            Some((from, length)) => select(source, Some(from), length),
        });
        let made = match made {
            Ok(made) => made,
            Err(ErrorKind::NothingPlays | ErrorKind::NothingStarts) if range.is_some() => return Ok(()),
            Err(error) => panic!("{error:?}"),
        };

        let first = |puts: &[Put]| puts.iter().map(|put| put.time).min().expect("some");
        // The time of a block is that of its first sample, plus the 6.5 ms. So the first that is heard has the
        // time of the first block.
        let zero = f64::from(first(&video_puts).min(first(&sound_puts)));
        let whole = Duration::ZERO..Duration::from_secs(20);
        let taken = made.plan.range().cloned().unwrap_or(whole);
        if let Some((from, length)) = range {
            let near = |found: Duration, asked: u64| found.abs_diff(millis(asked)) <= Duration::from_millis(1);
            prop_assert!(near(taken.start, from), "{taken:?}");
            prop_assert!(length.is_none_or(|length| taken.end <= millis(from + length + 1)), "{taken:?}");
        }
        for index in 0..2_u32 {
            let Some(place) = made.plan.tracks().iter().position(|&track| track == index) else {
                let left_out = Caveat::LeftOut { track: index };
                prop_assert!(made.plan.caveats().contains(&left_out));
                continue;
            };
            let place = u32::try_from(place).expect("few");
            let player = Player::new(&made.new, &made.bytes, place);
            let puts = [&video_puts, &sound_puts][index as usize];
            let start = taken.start.as_secs_f64() * 1000.0;
            let end = taken.end.as_secs_f64() * 1000.0;
            let last = puts.iter().map(|put| f64::from(put.time)).fold(0.0, f64::max);
            for step in 0..400 {
                let time = start + f64::from(step) * 7.3;
                let near = [time - 1.6, time, time + 1.6];
                // The time of the block that is on.
                let near = near.map(|time| time + zero + if index == 0 { 0.0 } else { 6.5 });
                let is_out = time - 1.6 < start || time + 1.6 > end;
                // The first 6.5 ms are not heard, which is as long as the times of blocks are later.
                let is_dropped = index == 1 && time + zero < f64::from(first(puts)) + 1.6;
                let [before, on, after] = near.map(|time| latest(puts, time));
                let ids = |puts: &[&Put]| puts.iter().map(|put| put.id()).collect::<Vec<_>>();
                if is_out || is_dropped || ids(&before) != ids(&on) || ids(&on) != ids(&after) {
                    continue;
                }
                let found = player.on((time - start) / 1000.0);
                // Nothing says how long the last picture stays. Sound is over after 10 ms, but a file may say
                // that it lasts until the next.
                let is_over = match on.first() {
                    None => true,
                    Some(put) if index == 1 => near[2] > f64::from(put.time) + 10.0,
                    Some(put) => f64::from(put.time) >= last,
                };
                let is_right = found.map_or(is_over, |found| ids(&on).contains(&found));
                prop_assert!(is_right, "track {} at {}: {:?}, not {:?}, of {:?}", index, time, found, on, made.edits(place));
            }
        }
    }

    /// Whatever plays in an MP4 file at a time does so after it was made a Matroska file and that an MP4 one.
    #[test]
    fn a_file_plays_the_same_there_and_back(
        video in pictures(),
        other in prop_oneof![(1..200_u32).prop_map(opus), pictures().prop_map(vp8)],
        edits in [edit(), edit()],
    ) {
        let av1 = |strip: Strip| strip.with_codec(*b"av01", &atom(*b"av1C", AV1));
        let is_sound = format!("{other:?}").starts_with("Opus");
        // A decoder drops the first 6.5 ms of sound even if no edit says so, and the file then starts later.
        let heard = edits[1].map_or((0, 7, 2500), |(wait, start, length)| (wait, start.max(7), length));
        let other = if is_sound {
            with_edit(other, Some(heard))
        } else {
            with_edit(av1(other), edits[1])
        };
        let tracks = [with_edit(av1(vp8(video)), edits[0]), other];
        let clip = Movie::new(1000, tracks).clip();
        let Ok(there) = Made::try_to("new.mkv", &clip, all) else {
            return Ok(());
        };
        // It can't hide pictures, and then has more than the source plays.
        if !there.plan.caveats().is_empty() {
            return Ok(());
        }
        let back = again(&there);
        // A track of which nothing is ever on is not needed.
        let left_out = back.plan.caveats().iter().all(|caveat| matches!(caveat, Caveat::LeftOut { .. }));
        prop_assert!(left_out, "{:?}", back.plan.caveats());
        let starts = there.source.tracks().iter().filter_map(|track| track.start);
        let start = starts.map(|at| float(at.ticks) / f64::from(at.clock.ticks_per_second()));
        let start = start.fold(f64::INFINITY, f64::min);
        for index in 0..2 {
            let before = Player::new(&there.source, &clip.0, index);
            let frames = frames(&there.source, &clip.0, index);
            let clock = f64::from(there.stored_mp4().tracks[index as usize].timing.clock.ticks_per_second());
            let start_of = |id: u32| Some(float(frames.get(id as usize)?.pts) / clock);
            // Those that start in the same millisecond do so at once in Matroska, and any may be on.
            let is_near = |shown: [Option<f64>; 2]| match shown {
                [Some(found), Some(expected)] => (found - expected).abs() < 0.001,
                _ => false,
            };
            let mut places = (0..).zip(back.plan.tracks());
            let place = places.find(|&(_, &track)| track == index);
            let after = place.map(|(place, _)| Player::new(&back.new, &back.bytes, place));
            for step in 0..400 {
                let time = f64::from(step) * 0.0073;
                let around = [time - 0.0021, time, time + 0.0021].map(|time| before.on(start + time));
                if around[0] == around[1] && around[1] == around[2] && around[1].is_some() {
                    let found = after.as_ref().and_then(|after| after.on(time));
                    let shown = [found, around[1]].map(|id| start_of(id?));
                    prop_assert!(is_near(shown), "track {} at {}: {:?}, not {:?}", index, time, found, around[1]);
                }
            }
        }
    }

    /// Whatever a damaged file says, it is refused, or the new file is what the plan says it is.
    #[test]
    fn damaged_files_are_converted_or_refused(
        is_talk in any::<bool>(),
        patches in collection::vec((any::<Index>(), prop_oneof![any::<u8>(), Just(0), Just(0xFF)]), 1..6),
        range in option::of((0..2500_u64, option::of(1..2500_u64))),
    ) {
        let mut clip = if is_talk { Clip::load("talk.mkv") } else { talk() };
        for (at, byte) in patches {
            let at = at.index(clip.0.len());
            clip.0[at] = byte;
        }
        if clip.open().is_ok() {
            let _ = Made::try_to("new.mp4", &clip, |source| match range {
                None => all(source),
                Some((from, length)) => select(source, Some(from), length),
            });
        }
    }
}
