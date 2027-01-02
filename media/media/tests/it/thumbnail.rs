//! Pictures that are made of a video. What they show is known from how [`Stills`] are put together.

mod av1;
mod h265;
mod vp9;

use std::fs::{self, OpenOptions};
use std::io::Cursor;
use std::time::Duration;

use media::{
    Action, Caveat, Error, ErrorKind, Image, Kind, Refusal, Shot, Shown, Source, Stored, Thumbnail,
};
use media_h264::Units;
use media_isobmff::Code;
use media_picture::{Color, Edges, Format, Frame, Layout, Rendering};
use png::{BitDepth, ColorType, Decoder};

use crate::clip::{Clip, TABLES, atom, element, entry, matroska_with, words};
use crate::codings::{OPUS, sound};
use crate::cut::millis;
use crate::movie::{Movie, Player, Strip};
use crate::plan::Folder;
use crate::stills::Stills;

/// What a file of a picture has in it.
struct Pixels {
    size: (u32, u32),
    values: Vec<[u8; 3]>,
}

impl Pixels {
    fn of(bytes: &[u8]) -> Self {
        let mut reader = Decoder::new(Cursor::new(bytes)).read_info().expect("PNG");
        let mut values = vec![0; reader.output_buffer_size().expect("small")];
        let info = reader.next_frame(&mut values).expect("a picture");
        assert_eq!(
            (info.color_type, info.bit_depth),
            (ColorType::Rgb, BitDepth::Eight)
        );
        let (values, []) = values.as_chunks() else {
            panic!("three each");
        };
        Self {
            size: (info.width, info.height),
            values: values.to_vec(),
        }
    }

    fn at(&self, (x, y): (u32, u32)) -> [u8; 3] {
        self.values[(y * self.size.0 + x) as usize]
    }
}

/// Where a pixel of a picture ends up, in parts of its size from the left and top, given the same before.
type Way = fn(f64, f64) -> (f64, f64);

const UPRIGHT: Way = |x, y| (x, y);

/// Which of the first pictures of [`Stills`] it is, whose edges are cut off by this much from the left, right, top and
/// bottom before it goes this way.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "they are within the picture"
)]
fn find(bytes: &[u8], [left, right, top, bottom]: [u32; 4], way: Way) -> Option<u32> {
    let pixels = Pixels::of(bytes);
    let (width, height) = (160 - left - right, 90 - top - bottom);
    let is_right = |id| {
        let blocks = (0..Stills::BLOCKS.1).flat_map(|y| (0..Stills::BLOCKS.0).map(move |x| (x, y)));
        let mut seen = 0;
        for block in blocks {
            // The last row of blocks is cut off below its middle.
            let (x, y) = (block.0 * 16 + 8, block.1 * 16 + 5);
            let is_shown = (left..160 - right).contains(&x) && (top..90 - bottom).contains(&y);
            if !is_shown {
                continue;
            }
            let part = |at: u32, all: u32| (f64::from(at) + 0.5) / f64::from(all);
            let (across, down) = way(part(x - left, width), part(y - top, height));
            let at = |part: f64, all: u32| (part * f64::from(all)) as u32;
            let place = (at(across, pixels.size.0), at(down, pixels.size.1));
            let gray = (f64::from(Stills::luma(id, block)) - 16.0) * 255.0 / 219.0;
            let is_same = |value: u8| (f64::from(value) - gray).abs() < 1.5;
            if !pixels.at(place).into_iter().all(is_same) {
                return false;
            }
            seen += 1;
        }
        assert!(seen > 20, "too little of it is shown");
        true
    };
    (0..40).find(|&id| is_right(id))
}

/// Pictures of 100 ms each, of which these are keyframes.
fn film(count: usize, keys: &[usize]) -> Strip {
    let strip = Strip::video(1000, vec![100; count]).with_keys(keys);
    Stills::GRAY.of(strip, &[])
}

/// A source whose file is there as long as this is.
struct Film {
    source: Source,
    _folder: Folder,
}

impl Film {
    fn of(clip: &Clip) -> Self {
        let folder = Folder::with("film", clip);
        Self {
            source: folder.open("film"),
            _folder: folder,
        }
    }

    fn load(name: &str) -> Self {
        Self::of(&Clip::load(name))
    }

    fn thumbnail(&self) -> Shot<'_> {
        self.source.thumbnail()
    }
}

fn open(strip: Strip) -> Film {
    Film::of(&Movie::new(1000, [strip]).clip())
}

/// Leave the shape to the stream unless a pixel aspect ratio is given in the entry.
fn without_display_size(strip: Strip) -> Film {
    let clip = Movie::new(1000, [strip]).clip();
    let clip = clip.rewrite(&[b"moov", b"trak", b"tkhd"], |header| {
        header.last_chunk_mut::<8>().unwrap().fill(0);
    });
    Film::of(&clip)
}

fn take(shot: Shot<'_>) -> Result<Thumbnail<Image>, ErrorKind> {
    let taken = shot.plan_as(Image::Png);
    taken.map_err(|Error { action, kind, .. }| {
        assert_eq!(action, Action::Picture);
        kind
    })
}

/// What it says about why there is no picture.
#[track_caller]
fn refusal(shot: Shot<'_>) -> Refusal {
    match take(shot) {
        Err(ErrorKind::NoPicture {
            track: Some(0),
            reason,
        }) => reason,
        other => panic!("{other:?}"),
    }
}

/// When the picture comes on.
fn at(taken: &Thumbnail<Image>) -> Duration {
    let Shown::Video { at, .. } = taken.shown() else {
        panic!("it is of a video");
    };
    at
}

/// What was asked for if that is something else.
fn instead_of(taken: &Thumbnail<Image>) -> Option<Duration> {
    let Shown::Video { instead_of, .. } = taken.shown() else {
        panic!("it is of a video");
    };
    instead_of
}

/// Which picture it is of, when that comes on, and what was asked for if that is something else.
fn taken(shot: Shot<'_>) -> (u32, Duration, Option<Duration>) {
    let taken = take(shot).expect("a picture");
    let id = find(taken.bytes(), [0; 4], UPRIGHT).expect("it is one of them");
    (id, at(&taken), instead_of(&taken))
}

#[test]
fn the_last_keyframe_before_a_time() {
    let source = open(film(20, &[0, 5, 9]));
    let shot = source.thumbnail();
    assert_eq!(taken(shot), (0, millis(0), None));
    assert_eq!(taken(shot.at(millis(560))), (5, millis(500), None));
    let micros = Duration::from_micros;
    for (at, id) in [(499_000, 0), (499_100, 5), (899_100, 9), (1_999_000, 9)] {
        let (found, on, instead_of) = taken(shot.at(micros(at)).keyframe());
        assert_eq!((found, on), (id, millis(100 * u64::from(id))), "{at}");
        // What comes on within a millisecond is the one that was asked for.
        let is_it = [499_100, 899_100].contains(&at);
        assert_eq!(instead_of, (!is_it).then_some(micros(at)), "{at}");
    }
    for shot in [shot, shot.keyframe()] {
        let kind = take(shot.at(millis(2000))).expect_err("it is over");
        assert_eq!(kind.to_string(), "its pictures end at 0:02.000");
    }

    // The last one starts when the track ends.
    let mut strip = film(3, &[0, 2]);
    strip.samples[2].duration = 0;
    let source = open(strip);
    let shot = source.thumbnail();
    assert_eq!(taken(shot.at(millis(200))), (2, millis(200), None));
    let kind = take(shot.at(millis(202))).expect_err("it is over");
    assert_eq!(kind.to_string(), "its pictures end at 0:00.200");

    // A tenth of ten seconds is after the second keyframe.
    let source = open(film(100, &[0, 9, 11]));
    assert_eq!(taken(source.thumbnail()), (9, millis(900), None));
}

/// Which picture each column is of, if these are [`Stills::chained`].
fn columns(bytes: &[u8], ids: &[u32]) -> Vec<Option<u32>> {
    let pixels = Pixels::of(bytes);
    let is_of = |id, column| {
        // The last row of blocks is cut off below its middle.
        (0..Stills::BLOCKS.1).all(|row| {
            let [value, ..] = pixels.at((column * 16 + 8, row * 16 + 5));
            let luma = Stills::luma(id, (column, row));
            let gray = (f64::from(luma) - 16.0) * 255.0 / 219.0;
            (f64::from(value) - gray).abs() < 1.5
        })
    };
    let of = |column| ids.iter().copied().find(|&id| is_of(id, column));
    (0..Stills::BLOCKS.0).map(of).collect()
}

/// Each picture changes a part of the one before, so all of them show whether any was left out.
#[test]
fn a_picture_that_depends_on_others() {
    let strip = || Strip::video(1000, [100; 25]).with_keys(&[1, 20]);
    let unneeded = [4, 6, 7, 18];
    let chained = Stills::GRAY.chained(strip(), &unneeded);
    let source = open(chained.clone());
    let ids = Vec::from_iter(0..25);
    for id in 1..25 {
        let time = millis(100 * id);
        let taken = take(source.thumbnail().at(time)).expect("a picture");
        let expected = Stills::columns(&chained, &unneeded, usize::try_from(id).expect("few"));
        let expected: Vec<_> = expected.into_iter().map(Some).collect();
        assert_eq!(columns(taken.bytes(), &ids), expected, "{id}");
        assert_eq!((at(&taken), instead_of(&taken)), (time, None));
        assert_eq!(taken.caveats(), [], "{id}");
    }
    // There is no keyframe before it.
    let reason = refusal(source.thumbnail().at(millis(0)));
    assert_eq!(reason, Refusal::H264(media_h264::Error::NoReference));

    // One that is not needed is not read.
    let mut broken = chained.clone();
    broken.samples[6].body = Stills::sized(&[1, 0xFF]);
    let taken = take(open(broken).thumbnail().at(millis(900))).expect("a picture");
    let expected = Stills::columns(&chained, &unneeded, 9);
    let expected: Vec<_> = expected.into_iter().map(Some).collect();
    assert_eq!(columns(taken.bytes(), &ids), expected);
    assert_eq!(taken.caveats(), []);
}

/// A Matroska file with these pictures of 100 ms, in one cluster for each of `groups`. Each has them up to this number, and
/// is whole or not. This many bytes at the start of all pictures are only stored once.
fn clustered(strip: &Strip, groups: &[(usize, bool)], shared: usize) -> Clip {
    let start = &strip.samples[0].body[..shared];
    let method = [element(&[0x42, 0x54], &[3]), element(&[0x42, 0x55], start)];
    let encoding = element(&[0x62, 0x40], &element(&[0x50, 0x34], &method.concat()));
    let track = [
        entry(1, "V_MPEG4/ISO/AVC"),
        element(&[0x63, 0xA2], &Stills::GRAY.setup()),
        element(
            &[0xE0],
            &[element(&[0xB0], &[160]), element(&[0xBA], &[90])].concat(),
        ),
        if shared > 0 {
            element(&[0x6D, 0x80], &encoding)
        } else {
            Vec::new()
        },
    ];
    let mut clusters = Vec::new();
    let mut from = 0;
    for &(to, is_whole) in groups {
        let start = u16::try_from(100 * from).expect("short").to_be_bytes();
        let mut content = element(&[0xE7], &start);
        if !is_whole {
            // One block that has no end, so all of the cluster is lost.
            content.extend([0xA3, 0]);
        }
        for (id, sample) in (0_i16..).zip(&strip.samples[from..to]) {
            assert!(sample.body.starts_with(&strip.samples[0].body[..shared]));
            let flags = if sample.is_key { 0x80 } else { 0 };
            let [high, low] = (100 * id).to_be_bytes();
            let block = [&[0x81, high, low, flags], &sample.body[shared..]].concat();
            content.extend(element(&[0xA3], &block));
        }
        clusters.extend(element(&[0x1F, 0x43, 0xB6, 0x75], &content));
        from = to;
    }
    matroska_with("matroska", &[track.concat()], &clusters)
}

/// Each group of blocks has one frame, and only says how many ticks of 1 ms it lasts if it is no keyframe.
#[test]
fn a_picture_of_matroska_that_depends_on_others() {
    let unneeded = [3];
    let strip = Strip::video(1000, [100; 12]).with_keys(&[0, 8]);
    let chained = Stills::GRAY.chained(strip, &unneeded);
    for shared in [0, 1] {
        let source = Film::of(&clustered(&chained, &[(12, true)], shared));
        for id in 0..12 {
            let time = millis(100 * id);
            let taken = take(source.thumbnail().at(time)).expect("a picture");
            let expected = Stills::columns(&chained, &unneeded, usize::try_from(id).expect("few"));
            let expected: Vec<_> = expected.into_iter().map(Some).collect();
            assert_eq!(columns(taken.bytes(), &Vec::from_iter(0..12)), expected);
            assert_eq!((at(&taken), taken.caveats()), (time, &[][..]), "{id}");
        }
    }
}

/// The numbers of pictures start over after 16, so if just as many are lost the decoder can't tell.
#[test]
fn a_picture_after_some_that_are_lost() {
    let strip = Strip::video(1000, [100; 40]).with_keys(&[0, 30]);
    let chained = Stills::GRAY.chained(strip, &[]);
    let groups = [
        (4, true),
        (20, false),
        (30, true),
        (32, true),
        (34, false),
        (40, true),
    ];
    let source = Film::of(&clustered(&chained, &groups, 0));
    let damaged = [Caveat::Damaged, Caveat::DamagedPicture { track: Some(0) }];
    for (id, is_whole) in [
        (0, true),
        (3, true),
        (20, false),
        (29, false),
        (31, true),
        (34, false),
    ] {
        let taken = take(source.thumbnail().at(millis(100 * id))).expect("a picture");
        assert_eq!(
            taken.caveats(),
            &damaged[..if is_whole { 1 } else { 2 }],
            "{id}"
        );
    }
    let taken = take(source.thumbnail().at(millis(2900)).keyframe()).expect("a picture");
    assert_eq!(taken.caveats(), [Caveat::Damaged]);
}

/// Some encoders make no keyframes after the first, but mark where decoding could start and be right after a while.
#[test]
fn a_keyframe_that_is_none() {
    let strip = Strip::video(1000, [100; 12]).with_keys(&[0]);
    let chained = Stills::GRAY.chained(strip, &[]);
    let mut marked = chained.clone();
    for id in [5, 10] {
        marked.samples[id].is_key = true;
    }
    let source = open(marked);
    let shot = source.thumbnail();
    for (shot, id) in [
        (shot, 4),
        (shot, 5),
        (shot, 8),
        (shot, 11),
        (shot.keyframe(), 5),
    ] {
        let taken = take(shot.at(millis(100 * id))).expect("a picture");
        let expected = Stills::columns(&chained, &[], usize::try_from(id).expect("few"));
        let expected: Vec<_> = expected.into_iter().map(Some).collect();
        assert_eq!(columns(taken.bytes(), &Vec::from_iter(0..12)), expected);
        assert_eq!(taken.caveats(), [], "{id}");
    }
}

#[test]
fn what_is_between_a_keyframe_and_the_picture() {
    let strip = || Strip::video(1000, [100; 9]).with_keys(&[0, 6]);
    let chained = Stills::GRAY.chained(strip(), &[]);
    // The pictures from the fourth on use a parameter set that only the second setup has.
    let other = Stills {
        set: 1,
        ..Stills::GRAY
    };
    let (mut first, mut second) = (chained.clone(), other.chained(strip(), &[]));
    second.samples.drain(..3);
    first.samples.truncate(3);
    let taken = take(open(first.followed_by(second)).thumbnail().at(millis(500)));
    let expected = Stills::columns(&chained, &[], 5);
    let expected: Vec<_> = expected.into_iter().map(Some).collect();
    let taken = taken.expect("a picture");
    assert_eq!(columns(taken.bytes(), &Vec::from_iter(0..9)), expected);
    assert_eq!(taken.caveats(), []);

    // Nothing depends on this, and it is not the wanted one.
    let mut spare = chained.clone();
    spare.samples[3].body.extend(Stills::sized(&[0x02, 0x80]));
    let taken = take(open(spare).thumbnail().at(millis(500))).expect("a picture");
    assert_eq!(
        (
            columns(taken.bytes(), &Vec::from_iter(0..9)),
            taken.caveats()
        ),
        (expected, &[][..])
    );

    // Something that can't be decoded matters only to those that come after it.
    let mut refused = chained;
    refused.samples[3].body = Stills::sized(&[0x42, 0x80]);
    let source = open(refused);
    for id in [2, 7] {
        let taken = take(source.thumbnail().at(millis(100 * id)));
        assert_eq!(taken.expect("a picture").caveats(), [], "{id}");
    }
    for id in [3, 5] {
        let reason = refusal(source.thumbnail().at(millis(100 * id)));
        let partitions = media_h264::Error::Unsupported(media_h264::Feature::Partitions);
        assert_eq!(reason, Refusal::H264(partitions), "{id}");
    }
}

#[test]
fn a_picture_that_depends_on_a_damaged_one() {
    let chained = Stills::GRAY.chained(Strip::video(1000, [100; 9]).with_keys(&[0, 6]), &[]);
    let caveats = |strip: &Strip, id: u64| {
        let taken = take(open(strip.clone()).thumbnail().at(millis(100 * id)));
        taken
            .unwrap_or_else(|kind| panic!("{id}: {kind:?}"))
            .caveats()
            .to_vec()
    };
    let damaged = [Caveat::DamagedPicture { track: Some(0) }];
    // A part of it, none of it, and a unit that is longer than the frame.
    let part = Stills::GRAY.picture_until(0, 23);
    let none = [&words(&[2])[..], &[9, 0xF0]].concat();
    // It may have been meant to change how all that follow are read.
    let nameless = [Stills::sized(&[0x68, 0]), chained.samples[2].body.clone()].concat();
    for (id, body) in [(0, part), (2, none), (2, vec![0, 0, 1]), (2, nameless)] {
        let mut strip = chained.clone();
        strip.samples[id].body = body;
        assert_eq!(caveats(&strip, 5), damaged, "{id}");
        assert_eq!(caveats(&strip, 7), [], "{id}");
        assert_eq!(caveats(&strip, 1), &damaged[..usize::from(id == 0)], "{id}");
    }
}

/// As a cut leaves it: what comes before is there to be decoded, and not shown.
#[test]
fn a_video_that_shows_no_keyframe() {
    let strip = Stills::GRAY.chained(Strip::video(1000, [100; 25]).with_keys(&[0]), &[]);
    let edited = strip.clone().with_edits(&[[2000, 300, 0x1_0000]]);
    let source = open(edited);
    let taken = take(source.thumbnail()).expect("a picture");
    assert_eq!(at(&taken), millis(200));
    let expected = Stills::columns(&strip, &[], 5);
    let expected: Vec<_> = expected.into_iter().map(Some).collect();
    assert_eq!(columns(taken.bytes(), &Vec::from_iter(0..25)), expected);
    let kind = take(source.thumbnail().keyframe()).expect_err("no keyframe");
    assert!(matches!(kind, ErrorKind::NoKeyframe), "{kind:?}");

    let nothing = open(strip.with_edits(&[[2000, u32::MAX, 0x1_0000]]));
    let reason = refusal(nothing.thumbnail());
    assert_eq!(reason, Refusal::NothingShown);
}

/// Its pictures are not stored in the order they are shown, and depend on ones before and after them.
#[test]
fn every_picture_of_a_video() {
    let clip = Clip::load("x264.mp4");
    let source = Film::of(&clip);
    let Stored::Mp4(stored) = source.source.stored() else {
        panic!("it is MP4");
    };
    let setup = stored.tracks[0].entries[0].get(Code(*b"avcC"));
    let setup = media_h264::Setup::new(setup.expect("a setup")).expect("whole");
    let mut sets = media_h264::Sets::new();
    for set in &setup.sets {
        sets.add(set).expect("whole");
    }
    // All of them, in their order.
    let mut decoder = media_h264::Decoder::new(sets, 1 << 24);
    for packet in stored.samples.iter().flat_map(|samples| samples.packets()) {
        let range = packet.payload.ranges().next().expect("bytes");
        let place = |at: u64| usize::try_from(at).expect("small");
        let frame = &clip.0[place(range.start)..place(range.end)];
        for unit in Units::sized(frame, setup.size_len) {
            decoder.push(&unit.expect("whole"), None).expect("whole");
        }
    }
    decoder.finish();
    let mut count = 0;
    while let Some(shown) = decoder.next_picture() {
        let format = shown.picture.format();
        let same = Rendering::new(format.width, format.height);
        let picture = shown.picture.rendered(Color::UNKNOWN, &same);
        let expected = media_png::Encoder::new().encode(&picture.expect("sRGB"));
        let time = Duration::from_secs(count).div_f64(24.0);
        let taken = take(source.thumbnail().at(time)).expect("a picture");
        assert!(taken.bytes() == expected.expect("PNG"), "{count}");
        assert_eq!(instead_of(&taken), None, "{count}");
        count += 1;
    }
    assert_eq!(count, 24);
}

/// The file is what the encoder makes of the very pixels that a PNG file has.
#[test]
fn pictures_as_jpeg() {
    let folder = Folder::with("film.mp4", &Movie::new(1000, [film(3, &[0])]).clip());
    let source = folder.open("film.mp4");
    let shot = source.thumbnail().width(100);
    let pixels = Pixels::of(take(shot).expect("a picture").bytes());
    let format = Format::new(pixels.size.0, pixels.size.1, Layout::Rgb, 8);
    let mut frame = Frame::<u8>::new(format, Edges::default(), 1 << 20).expect("small");
    for plane in 0..3 {
        let samples = frame.stored_mut(plane).into_samples();
        for (sample, pixel) in samples.iter_mut().zip(&pixels.values) {
            *sample = pixel[plane];
        }
    }
    let picture = frame.into();
    for (shot, quality) in [
        (shot, 90),
        (shot.quality(1), 1),
        (shot.quality(100), 100),
        (shot.quality(1).quality(75), 75),
    ] {
        let expected = media_jpeg::Encoder::new(quality).and_then(|made| made.encode(&picture));
        let expected = expected.expect("JPEG");
        let taken = shot.plan_as(Image::Jpeg).expect("a picture");
        assert!(taken.bytes() == expected, "{quality}");
        for name in ["new.jpg", "new.Jpeg"] {
            let taken = shot.plan(folder.path(name)).expect("a picture");
            assert!(taken.bytes() == expected, "{quality}, {name}");
            assert!(taken.to_string().contains("  JPEG  100x56  "), "{taken}");
        }
    }

    // This is said first, whatever else is wrong.
    let shot = shot.track(7);
    for quality in [0, 101, 255] {
        let error = shot.quality(quality).plan_as(Image::Jpeg);
        let error = error.expect_err("no such quality");
        assert!(matches!(error.kind, ErrorKind::Quality(it) if it == quality));
    }
    let kind = take(shot.quality(90)).expect_err("PNG has none");
    assert!(matches!(kind, ErrorKind::NoQuality(Image::Png)), "{kind:?}");
}

/// Pictures that are shown in another order than they are stored in, and edits that show them in yet another.
#[test]
fn the_picture_that_a_player_shows() {
    let edits = [
        [130, u32::MAX, 0x1_0000],
        [250, 450, 0x1_0000],
        [100, 900, 0],
        [300, 0, 0x1_0000],
        [200, 200, 0x2_0000],
    ];
    let shifts = [100, 300, 0, 0].into_iter().cycle();
    let strip = Strip::video(1000, [100; 15]);
    let strip = strip.with_keys(&Vec::from_iter(0..15));
    let strip = strip.shifted(shifts).with_edits(&edits);
    let numbered = Movie::new(1000, [strip.clone()]).clip();
    let player = Player::new(&numbered.open().expect("it opens"), &numbered.0, 0);
    // Its sound starts at once, and the pictures later.
    let tracks = [Stills::GRAY.of(strip, &[]), Strip::pcm(100)];
    let source = Film::of(&Movie::new(1000, tracks).clip());
    let mut last = player.on(0.1301);
    for at in (0..980).step_by(11) {
        let shot = source.thumbnail().at(millis(at));
        // What comes on within the next millisecond is meant.
        let time = Duration::from_micros(at * 1000 + 999).as_secs_f64();
        // While nothing is on, it is the one before that, or else the first.
        last = player.on(time).or(last);
        let found = taken(shot);
        assert_eq!(Some(found.0), last, "at {at}");
        assert_eq!(taken(shot.keyframe()), found, "at {at}");
    }
}

/// Matrices as MP4 has them, and the way that each takes a picture.
#[test]
fn pictures_are_turned() {
    const ONE: i32 = 0x1_0000;
    let ways: [([i32; 4], Way); 8] = [
        ([ONE, 0, 0, ONE], UPRIGHT),
        ([0, ONE, -ONE, 0], |x, y| (1.0 - y, x)),
        ([-ONE, 0, 0, -ONE], |x, y| (1.0 - x, 1.0 - y)),
        ([0, -ONE, ONE, 0], |x, y| (y, 1.0 - x)),
        ([-ONE, 0, 0, ONE], |x, y| (1.0 - x, y)),
        ([ONE, 0, 0, -ONE], |x, y| (x, 1.0 - y)),
        ([0, ONE, ONE, 0], |x, y| (y, x)),
        ([0, -ONE, -ONE, 0], |x, y| (1.0 - y, 1.0 - x)),
    ];
    for (matrix, way) in ways {
        let source = open(film(1, &[0]).with_matrix(matrix));
        let taken = take(source.thumbnail()).expect("a picture");
        let is_on_side = matrix[0] == 0;
        let size = if is_on_side { (90, 160) } else { (160, 90) };
        assert_eq!((taken.width(), taken.height()), size, "{matrix:?}");
        assert_eq!(find(taken.bytes(), [0; 4], way), Some(0), "{matrix:?}");

        // The bounds are for what comes out.
        let small = take(source.thumbnail().width(80)).expect("a picture");
        let size = if is_on_side { (80, 142) } else { (80, 45) };
        assert_eq!((small.width(), small.height()), size, "{matrix:?}");
        assert_eq!(find(small.bytes(), [0; 4], way), Some(0), "{matrix:?}");
    }
    let half = open(film(1, &[0]).with_matrix([46_341, 46_341, -46_341, 46_341]));
    assert_eq!(refusal(half.thumbnail()), Refusal::Placement);
}

#[test]
fn pictures_fit_into_what_was_asked_for() {
    let source = open(film(1, &[0]));
    let size = |shot| take(shot).map(|taken| (taken.width(), taken.height()));
    let size = |shot| size(shot).expect("a picture");
    let shot = source.thumbnail();
    assert_eq!(size(shot.width(100)), (100, 56));
    assert_eq!(size(shot.height(45)), (80, 45));
    assert_eq!(size(shot.width(100).height(45)), (80, 45));
    assert_eq!(size(shot.width(80).height(80)), (80, 45));
    assert_eq!(size(shot.width(1000)), (160, 90));
    assert_eq!(size(shot.height(1000)), (160, 90));
    assert_eq!(size(shot.width(1)), (1, 1));
    assert_eq!(size(shot.height(0)), (2, 1));
    // Its pixels are so wide that not even one row would be left.
    let pasp = atom(*b"pasp", &words(&[1000, 1]));
    let source = open(Stills::GRAY.of(Strip::video(1000, [100]), &pasp));
    assert_eq!(size(source.thumbnail()), (160, 1));
}

/// The container says it, or else the stream.
#[test]
fn pixels_that_are_not_square() {
    let pasp = |across, down| atom(*b"pasp", &words(&[across, down]));
    let ways = [
        (pasp(4, 3), None, (160, 68)),
        (pasp(1, 2), None, (80, 90)),
        // 142.2, but 142.6 of a size in whole pixels, 160x101.
        (pasp(8, 9), None, (142, 90)),
        (Vec::new(), Some([4, 3]), (160, 68)),
        (Vec::new(), Some([1, 2]), (80, 90)),
        (pasp(1, 2), Some([4, 3]), (80, 90)),
        (pasp(1, 1), Some([4, 3]), (160, 90)),
        (Vec::new(), Some([0, 3]), (160, 90)),
    ];
    for (atoms, aspect, size) in ways {
        let stills = Stills {
            aspect,
            ..Stills::GRAY
        };
        let source = open(stills.of(Strip::video(1000, [100]), &atoms));
        let taken = take(source.thumbnail()).expect("a picture");
        let case = format!("{atoms:?}, {aspect:?}");
        assert_eq!((taken.width(), taken.height()), size, "{case}");
        assert_eq!(find(taken.bytes(), [0; 4], UPRIGHT), Some(0), "{case}");
    }
}

#[test]
fn edges_that_are_not_to_be_shown() {
    // The middle of 129 by 70 pixels is 1.5 to the left and 1 below that of all.
    let left = (-3_i32).cast_unsigned();
    let clap = atom(*b"clap", &words(&[129, 1, 70, 1, left, 2, 1, 1]));
    let pasp = atom(*b"pasp", &words(&[1, 1]));
    let strip = Strip::video(1000, [100]);
    let strip = Stills::GRAY.of(strip, &[clap, pasp].concat());

    // They are those of a picture of another width.
    let movie = Movie::new(1000, [strip.clone()]).clip();
    let other = movie.rewrite(&[&TABLES[..], &[b"stsd"]].concat(), |entries| {
        assert_eq!(entries[40..44], [0, 160, 0, 90]);
        entries[41] = 150;
    });
    let source = Film::of(&other);
    let taken = take(source.thumbnail()).expect("a picture");
    assert_eq!((taken.width(), taken.height()), (160, 90));
    assert_eq!(taken.caveats(), [Caveat::Uncropped { track: 0 }]);

    let edges = [14, 17, 11, 9];
    for (matrix, size, way) in [
        ([1, 0, 0, 1], (129, 70), UPRIGHT),
        ([0, 1, -1, 0], (70, 129), |x, y| (1.0 - y, x)),
    ] {
        let matrix = matrix.map(|part: i32| part << 16);
        let source = open(strip.clone().with_matrix(matrix));
        let taken = take(source.thumbnail()).expect("a picture");
        assert_eq!((taken.width(), taken.height()), size);
        assert_eq!(find(taken.bytes(), edges, way), Some(0));
    }
}

/// The first two numbers are those of BT.709, but the last says how to make red, green and blue.
#[test]
fn colors_are_read_as_they_are_stored() {
    let colr = |numbers: [u8; 3]| {
        let numbers = numbers.map(|number| [0, number]).concat();
        atom(*b"colr", &[b"nclx", &numbers[..], &[0]].concat())
    };
    let chroma = [100, 170];
    let (high, low) = ((0.2126, 0.0722), (0.299, 0.114));
    let ways = [
        (Vec::new(), Some([1, 1, 1]), high, None),
        (Vec::new(), Some([1, 1, 6]), low, None),
        (colr([1, 1, 1]), Some([1, 1, 6]), high, None),
        (colr([1, 1, 6]), None, low, None),
        (colr([1, 1, 2]), Some([1, 1, 1]), high, None),
        // They are small enough to be of standard definition.
        (colr([1, 1, 2]), None, low, Some((None, Some(6)))),
        (Vec::new(), None, low, Some((Some(1), Some(6)))),
        (colr([2, 2, 6]), None, low, Some((Some(1), None))),
        // This says it all, whatever the size.
        (colr([2, 2, 1]), None, high, None),
    ];
    for (atoms, color, (red, blue), assumed) in ways {
        let stills = Stills {
            chroma,
            color,
            ..Stills::GRAY
        };
        let source = open(stills.of(Strip::video(1000, [100]), &atoms));
        let taken = take(source.thumbnail()).expect("a picture");
        let luma = f64::from(Stills::luma(0, (2, 3))) - 16.0;
        let [cb, cr] = chroma.map(|value| (f64::from(value) - 128.0) / 224.0);
        let luma = luma / 219.0;
        let r = luma + 2.0 * (1.0 - red) * cr;
        let b = luma + 2.0 * (1.0 - blue) * cb;
        let g = (luma - red * r - blue * b) / (1.0 - red - blue);
        let found = Pixels::of(taken.bytes()).at((40, 56));
        for (found, expected) in found.into_iter().zip([r, g, b]) {
            let distance = f64::from(found) - 255.0 * expected.clamp(0.0, 1.0);
            assert!(distance.abs() < 1.5, "{color:?}: {found}, not {expected}");
        }
        let assumed = assumed.map(|(primaries, matrix)| Caveat::ColorsAssumed {
            track: 0,
            primaries,
            matrix,
        });
        assert_eq!(taken.caveats(), Vec::from_iter(assumed), "{color:?}");
    }

    // The whole range is black to white, unless the file says otherwise.
    let full = Stills {
        is_full: true,
        ..Stills::GRAY
    };
    let stray = atom(*b"vpcC", &[1, 0, 0, 0, 0, 10, 0x82, 2, 2, 2, 0, 0]);
    for (atoms, white) in [
        (Vec::new(), 255.0),
        (stray, 255.0),
        (colr([1, 1, 1]), 219.0),
    ] {
        let source = open(full.of(Strip::video(1000, [100]), &atoms));
        let taken = take(source.thumbnail()).expect("a picture");
        let black = if white < 255.0 { 16.0 } else { 0.0 };
        let gray = (f64::from(Stills::luma(0, (2, 3))) - black) * 255.0 / white;
        let [found, ..] = Pixels::of(taken.bytes()).at((40, 56));
        assert!((f64::from(found) - gray).abs() < 1.5, "{found}, not {gray}");
    }

    let source = open(Stills::GRAY.of(Strip::video(1000, [100]), &colr([9, 16, 9])));
    let taken = take(source.thumbnail()).expect("an HDR PNG");
    let output = media_png::Decoder::new(160 * 90 * 6)
        .decode(taken.bytes())
        .expect("a valid HDR PNG");
    let format = output.picture.format();
    assert_eq!(format.luma_bits, 16);
    assert_eq!((format.color.primaries, format.color.transfer), (9, 16));
    let error = source
        .thumbnail()
        .plan_as(Image::Jpeg)
        .expect_err("HDR requires PNG");
    assert!(matches!(
        error.kind,
        ErrorKind::NoPicture {
            reason: Refusal::Render(media::media_picture::Error::Hdr),
            ..
        }
    ));
}

#[test]
fn what_no_picture_can_be_made_of() {
    let encrypted = Film::load("talk.enc.mp4");
    assert_eq!(refusal(encrypted.thumbnail()), Refusal::Encrypted);
    let clip = Movie::new(1000, [film(1, &[0])]).clip();
    let outside = clip.patch(b"url \0\0\0\x01", b"url \0\0\0\0");
    let reason = refusal(Film::of(&outside).thumbnail());
    assert_eq!(reason, Refusal::External);
    let vp8 = open(Strip::video(1000, [100]).with_codec(*b"vp08", &[]));
    let reason = refusal(vp8.thumbnail());
    assert_eq!(reason.to_string(), "VP8 (vp08) can't be decoded yet");
    for name in ["talk.flac", "talk.opus", "tone.mp3.mp4"] {
        let kind = take(Film::load(name).thumbnail()).expect_err(name);
        assert!(matches!(kind, ErrorKind::NoTrackOf(Kind::Video)), "{name}");
    }

    // One has a setup that is none, one has none, one has frames of nothing, and one refers to pictures that are not
    // there.
    let strip = || Strip::video(1000, [100]);
    let bad = strip().with_codec(*b"avc1", &atom(*b"avcC", &[1, 2]));
    let reason = refusal(open(bad).thumbnail());
    assert!(matches!(reason, Refusal::H264(_)), "{reason:?}");
    let none = open(strip().with_codec(*b"avc1", &[]));
    assert_eq!(
        refusal(none.thumbnail()).to_string(),
        "what a decoder needs to start with H.264 is missing or damaged"
    );
    let mut empty = film(1, &[0]);
    // A unit that says what comes next.
    empty.samples[0].body = [&words(&[2])[..], &[9, 0xF0]].concat();
    let reason = refusal(open(empty).thumbnail());
    assert_eq!(reason, Refusal::EmptyFrame);

    let none = open(Stills::GRAY.of(Strip::video(1000, []), &[]));
    let kind = take(none.thumbnail()).expect_err("no pictures");
    assert!(matches!(kind, ErrorKind::NoFrames), "{kind:?}");
    // It is before what is shown.
    let hidden = open(film(5, &[0]).with_edits(&[[300, 200, 0x1_0000]]));
    let kind = take(hidden.thumbnail().keyframe()).expect_err("no keyframe");
    assert!(matches!(kind, ErrorKind::NoKeyframe), "{kind:?}");
}

#[test]
fn one_of_several_tracks() {
    let codec = atom(*b"dOps", OPUS);
    let sound = sound(*b"Opus", &codec, [0xFC; 4]);
    let clip = Movie::new(1000, [film(2, &[0]), sound, film(3, &[1])]).clip();
    let source = Film::of(&clip);
    let shot = source.thumbnail();
    let kind = take(shot).expect_err("which one?");
    let said = "it has several video tracks, and the picture can only be of one: 0, 2";
    assert_eq!(kind.to_string(), said);
    assert_eq!(taken(shot.track(0)).0, 0);
    let second = take(shot.track(2)).expect("a picture");
    assert!(matches!(second.shown(), Shown::Video { track: 2, .. }));
    assert_eq!(find(second.bytes(), [0; 4], UPRIGHT), Some(1));
    let kind = take(shot.track(1)).expect_err("sound");
    let no_pictures = matches!(
        kind,
        ErrorKind::NoPicture {
            track: Some(1),
            reason: Refusal::NoPictures
        }
    );
    assert!(no_pictures, "{kind:?}");
    let kind = take(shot.track(3)).expect_err("not there");
    assert!(matches!(kind, ErrorKind::NoTrack(3)), "{kind:?}");
}

/// The file ends within the picture at 900 ms.
#[test]
fn a_file_that_ends_early() {
    let strip = film(12, &[0, 5, 9]);
    let clip = Movie::new(1000, [strip.clone()]).clip();
    let after: usize = strip.samples[9..].iter().map(|one| one.body.len()).sum();
    let size = clip.0.len() - after + 100;
    let source = Film::of(&Clip(clip.0[..size].to_vec()));
    let shot = source.thumbnail();
    let late = take(shot.at(millis(1000)).keyframe()).expect("the one before");
    assert_eq!(
        (at(&late), instead_of(&late)),
        (millis(500), Some(millis(1000)))
    );
    let caveats = [Caveat::Damaged, Caveat::MissingPicture { track: 0 }];
    assert_eq!(late.caveats(), caveats);
    let late = take(shot.at(millis(1200))).expect_err("it is over");
    let said = "the pictures that can be read end at 0:01.200";
    assert_eq!(late.to_string(), said);
    let missing = refusal(shot.at(millis(1000)));
    assert_eq!(missing.to_string(), "the picture at 0:01.000 is missing");
    let early = take(shot.at(millis(500))).expect("it is there");
    assert_eq!(early.caveats(), [Caveat::Damaged]);
}

/// Of the picture, the first 23 blocks are there.
#[test]
fn a_damaged_picture() {
    let mut strip = film(1, &[0]);
    strip.samples[0].body = Stills::GRAY.picture_until(0, 23);
    let taken = take(open(strip).thumbnail()).expect("a part of it");
    assert_eq!(taken.caveats(), [Caveat::DamagedPicture { track: Some(0) }]);
    let pixels = Pixels::of(taken.bytes());
    let block = |x: u32, y: u32| pixels.at((x * 16 + 8, y * 16 + 5))[0];
    let gray = |luma: u8| (f64::from(luma) - 16.0) * 255.0 / 219.0;
    assert!((f64::from(block(2, 2)) - gray(Stills::luma(0, (2, 2)))).abs() < 1.5);
    assert!((f64::from(block(3, 2)) - gray(128)).abs() < 1.5);
}

/// Which picture it is of if it is a [`Stills::jpeg`], whose samples go from 0 to 255.
fn find_jpeg(bytes: &[u8]) -> Option<u32> {
    let pixels = Pixels::of(bytes);
    assert_eq!(pixels.size, (160, 90));
    let is_right = |&id: &u32| {
        let mut blocks =
            (0..Stills::BLOCKS.1).flat_map(|y| (0..Stills::BLOCKS.0).map(move |x| (x, y)));
        blocks.all(|(x, y)| {
            let gray = Stills::luma(id, (x, y));
            let seen = pixels.at((x * 16 + 8, y * 16 + 5));
            seen.into_iter().all(|value| value.abs_diff(gray) <= 1)
        })
    };
    (0..40).find(is_right)
}

/// Each picture stands on its own, so none of the others is looked at, whatever the file says of keyframes.
#[test]
fn a_picture_of_motion_jpeg() {
    for codec in [*b"jpeg", *b"mjpa"] {
        let mut strip = Stills::jpegs(codec, Strip::video(1000, [100; 6]).with_keys(&[0, 4]));
        strip.samples[2].body = b"no image".to_vec();
        let source = open(strip);
        let shot = source.thumbnail();
        for (shot, id) in [
            (shot, 0),
            (shot.at(millis(350)), 3),
            (shot.at(millis(350)).keyframe(), 0),
            (shot.at(millis(550)), 5),
            (shot.at(millis(550)).keyframe(), 4),
        ] {
            let taken = take(shot).expect("a picture");
            assert_eq!(find_jpeg(taken.bytes()), Some(id));
            assert_eq!(at(&taken), millis(100 * u64::from(id)));
            // It always says how its colors are stored.
            assert_eq!(taken.caveats(), []);
        }
        let reason = refusal(shot.at(millis(250)));
        assert_eq!(reason, Refusal::JpegImage(media_jpeg::Error::NoStart));
    }

    // Not even the last keyframe can be decoded, which doesn't matter.
    let strip = |codec, keys| Stills::jpegs(codec, Strip::video(1000, [100; 5]).with_keys(keys));
    let source = open(strip(*b"mjpb", &[0]).followed_by(strip(*b"jpeg", &[])));
    let taken = take(source.thumbnail().at(millis(750))).expect("a picture");
    assert_eq!(find_jpeg(taken.bytes()), Some(2));
}

/// What one needs is looked for no further back than its own codec goes.
#[test]
fn a_track_of_two_codecs() {
    let strip = |keys| Strip::video(1000, [100; 5]).with_keys(keys);
    let jpeg = || Stills::jpegs(*b"jpeg", strip(&[0]));
    let find = |bytes: &[u8]| find(bytes, [0; 4], UPRIGHT);

    let source = open(jpeg().followed_by(Stills::GRAY.of(strip(&[0, 3]), &[])));
    let bytes = |source: &Film, at| {
        let taken = take(source.thumbnail().at(millis(at))).expect("a picture");
        taken.bytes().to_vec()
    };
    assert_eq!(find_jpeg(&bytes(&source, 350)), Some(3));
    assert_eq!(find(&bytes(&source, 550)), Some(0));
    assert_eq!(find(&bytes(&source, 850)), Some(3));

    let source = open(Stills::GRAY.of(strip(&[0, 3]), &[]).followed_by(jpeg()));
    assert_eq!(find(&bytes(&source, 350)), Some(3));
    assert_eq!(find_jpeg(&bytes(&source, 850)), Some(3));

    let mut film = Stills::GRAY.of(strip(&[]), &[]);
    for sample in &mut film.samples {
        sample.body = Stills::dependent();
    }
    let source = open(jpeg().followed_by(film));
    let reason = refusal(source.thumbnail().at(millis(750)));
    assert_eq!(reason, Refusal::H264(media_h264::Error::NoReference));
}

/// Files with Motion JPEG have nothing for a decoder to start with.
#[test]
fn a_picture_of_motion_jpeg_in_matroska() {
    let size = [element(&[0xB0], &[160]), element(&[0xBA], &[90])].concat();
    let track = [entry(1, "V_MJPEG"), element(&[0xE0], &size)].concat();
    let blocks = (0..3).flat_map(|id| {
        let block = [&[0x81, 0, 40 * id, 0x80], &Stills::jpeg(id.into())[..]].concat();
        element(&[0xA3], &block)
    });
    let content = [element(&[0xE7], &[0]), blocks.collect()].concat();
    let cluster = element(&[0x1F, 0x43, 0xB6, 0x75], &content);
    let source = Film::of(&matroska_with("matroska", &[track], &cluster));
    let taken = take(source.thumbnail().at(millis(50))).expect("a picture");
    assert_eq!(
        (find_jpeg(taken.bytes()), at(&taken)),
        (Some(1), millis(40))
    );
}

#[test]
fn what_no_picture_can_be_made_of_in_motion_jpeg() {
    let of = |codec, body: &[u8]| {
        let mut strip = Stills::jpegs(codec, Strip::video(1000, [100]));
        strip.samples[0].body = body.to_vec();
        open(strip)
    };
    let image = Stills::jpeg(0);
    let mut empty = Stills::jpegs(*b"jpeg", Strip::video(1000, [100; 3]));
    empty.samples[1].body.clear();
    let reason = refusal(open(empty).thumbnail().at(millis(150)));
    assert_eq!(reason, Refusal::EmptyFrame);
    // One for each half of the rows, with something between them or not. What is no image can follow.
    for between in [&[][..], &[0; 5]] {
        let both = of(*b"mjpa", &[&image, between, &image].concat());
        assert_eq!(refusal(both.thumbnail()), Refusal::SeveralImages);
        let one = of(*b"mjpa", &[&image, between].concat());
        let taken = take(one.thumbnail()).expect("a picture");
        assert_eq!(
            (find_jpeg(taken.bytes()), taken.caveats()),
            (Some(0), &[][..])
        );
    }

    // The other half is lost, or its start is.
    for (height, is_half) in [
        (180, true),
        (178, true),
        (160, true),
        (182, false),
        (90, false),
    ] {
        for rest in [&[][..], &image[2..]] {
            let mut strip = Stills::jpegs(*b"mjpa", Strip::video(1000, [100]));
            strip.samples[0].body = [&image, rest].concat();
            let source = open(strip.with_size(160, height));
            let taken = take(source.thumbnail()).map(|_| ());
            assert_eq!(taken.is_err(), is_half, "{height}: {taken:?}");
            if is_half {
                assert_eq!(refusal(source.thumbnail()), Refusal::SeveralImages);
            }
        }
    }

    let other = of(*b"mjpb", &image);
    let said = "Motion JPEG (mjpb) can't be decoded yet";
    assert_eq!(refusal(other.thumbnail()).to_string(), said);

    let part = of(*b"jpeg", &image[..image.len() - 40]);
    let taken = take(part.thumbnail()).expect("a part of it");
    assert_eq!(taken.caveats(), [Caveat::DamagedPicture { track: Some(0) }]);
}

/// What the file says of the colors counts more than what is usual for JPEG images.
#[test]
fn colors_of_motion_jpeg() {
    let brightest = |colors: &[u8]| {
        let strip = Stills::jpegs(*b"jpeg", Strip::video(1000, [100]));
        let source = open(strip.with_codec(*b"jpeg", &atom(*b"colr", colors)));
        let taken = take(source.thumbnail()).expect("a picture");
        let brightest = Pixels::of(taken.bytes()).values.into_iter().max();
        brightest.expect("many")[0]
    };
    let numbers = [0, 1, 0, 1, 0, 1];
    let full = brightest(&[&b"nclx"[..], &numbers, &[0x80]].concat());
    assert_eq!(brightest(&[&b"nclc"[..], &numbers].concat()), full);
    let limited = brightest(&[&b"nclx"[..], &numbers, &[0]].concat());
    assert!(limited > full + 5, "{limited} {full}");

    let green = [60, 200, 90];
    let shown = |primaries, matrix| {
        let mut strip = Stills::jpegs(*b"jpeg", Strip::video(1000, [100]));
        strip.samples[0].body = Stills::jpeg_of(|_, _| green);
        let colors = [&b"nclc"[..], &[0, primaries, 0, 1, 0, matrix]].concat();
        let source = open(strip.with_codec(*b"jpeg", &atom(*b"colr", &colors)));
        let taken = take(source.thumbnail()).expect("a picture");
        Pixels::of(taken.bytes()).at((80, 45)).map(f64::from)
    };
    let is_near = |one: [f64; 3], other: [f64; 3]| {
        let mut pairs = one.into_iter().zip(other);
        pairs.all(|(one, other)| (one - other).abs() <= 2.0)
    };
    // The image has them by BT.601.
    assert!(is_near(shown(1, 6), green.map(f64::from)));
    let [red, green, blue] = green.map(f64::from);
    let luma = 0.299 * red + 0.587 * green + 0.114 * blue;
    let (blue, red) = ((blue - luma) / 1.772, (red - luma) / 1.402);
    let by_709 = [
        luma + 1.5748 * red,
        luma - 0.1873 * blue - 0.4681 * red,
        luma + 1.8556 * blue,
    ];
    assert!(is_near(shown(1, 1), by_709), "{:?} {by_709:?}", shown(1, 1));
    // Green is a little further from red in PAL.
    assert!(shown(5, 6)[0] < shown(1, 6)[0] - 2.0);
}

/// They should not be, as each picture has a time of its own.
#[test]
fn several_pictures_in_one_frame() {
    let picture = |id| Stills::GRAY.picture(id);
    let part = Stills::GRAY.picture_until(0, 23);
    let delimiter = Stills::sized(&[9, 0xF0]);
    let of = |units: &[&[u8]]| {
        let mut strip = film(1, &[0]);
        strip.samples[0].body = units.concat();
        open(strip)
    };
    // What comes after the first is not looked at.
    let next = Stills::dependent();
    for units in [
        &[&picture(0)[..], &next][..],
        &[&picture(0), &picture(5), &next],
    ] {
        let source = of(units);
        assert_eq!(taken(source.thumbnail()), (0, millis(0), None));
        assert_eq!(take(source.thumbnail()).expect("whole").caveats(), []);
    }
    let first = take(of(&[&part, &delimiter, &picture(5)]).thumbnail());
    let first = first.expect("a part of it");
    assert_eq!(first.caveats(), [Caveat::DamagedPicture { track: Some(0) }]);

    let reason = refusal(of(&[&next]).thumbnail());
    assert_eq!(reason, Refusal::H264(media_h264::Error::NoReference));
}

/// Each has another shape of its pixels, in the file and in the stream.
#[test]
fn a_track_that_changes_halfway() {
    let strip = || Strip::video(1000, [100; 5]);
    let wide = Stills {
        aspect: Some([4, 3]),
        ..Stills::GRAY
    };
    let high = atom(*b"pasp", &words(&[1, 2]));
    let track = |other| open(Stills::GRAY.of(strip(), &[]).followed_by(other));
    let size = |source: &Film, at| {
        let taken = take(source.thumbnail().at(millis(at))).expect("a picture");
        (taken.width(), taken.height())
    };
    let source = track(wide.of(strip(), &[]));
    assert_eq!(
        (size(&source, 0), size(&source, 500)),
        ((160, 90), (160, 68))
    );
    let source = track(wide.of(strip(), &high));
    assert_eq!(
        (size(&source, 0), size(&source, 500)),
        ((160, 90), (80, 90))
    );

    // Only what is needed has to be H.264.
    let other = || strip().with_codec(*b"mp4v", &[]);
    let source = track(other());
    assert_eq!(size(&source, 0), (160, 90));
    let reason = refusal(source.thumbnail().at(millis(500)));
    assert!(matches!(reason, Refusal::Undecoded(_)), "{reason:?}");
    let source = open(other().followed_by(Stills::GRAY.of(strip(), &[])));
    assert_eq!(size(&source, 500), (160, 90));
    let reason = refusal(source.thumbnail());
    assert!(matches!(reason, Refusal::Undecoded(_)), "{reason:?}");
}

/// The times of its second edit have no common clock that is small enough. The first one has a keyframe as well, but not
/// the one that was asked for.
#[test]
fn times_that_can_not_be_counted() {
    let (movie, track) = (100_003, 99_991);
    let each = track / 10;
    let strip = Strip::video(track, vec![each; 12]).with_keys(&[0, 3, 6, 9]);
    let edits = [
        [movie / 10 * 7, 0, 0x1_0000],
        [movie / 2, each * 4, 0x1_0000],
    ];
    let strip = Stills::GRAY.of(strip, &[]).with_edits(&edits);
    let source = Film::of(&Movie::new(movie, [strip]).clip());
    let shot = source.thumbnail().keyframe();
    let kind = take(shot.at(Duration::from_nanos(1_001_234_567))).expect_err("too fine");
    assert!(matches!(kind, ErrorKind::TimeRange), "{kind:?}");
}

/// A film of three pictures, with this after the setup and size of its track and in each of its groups.
fn matroska_film(of_track: &[u8], of_video: &[u8], of_group: &[u8]) -> Clip {
    let size = [element(&[0xB0], &[160]), element(&[0xBA], &[90])].concat();
    let track = [
        entry(1, "V_MPEG4/ISO/AVC"),
        element(&[0x63, 0xA2], &Stills::GRAY.setup()),
        element(&[0xE0], &[&size, of_video].concat()),
        of_track.to_vec(),
    ];
    let groups = (0..3).flat_map(|id| {
        let block = [&[0x81, 0, 40 * id, 0], &Stills::GRAY.picture(id.into())[..]].concat();
        element(&[0xA0], &[&element(&[0xA1], &block)[..], of_group].concat())
    });
    let content = [element(&[0xE7], &[0]), groups.collect()].concat();
    let cluster = element(&[0x1F, 0x43, 0xB6, 0x75], &content);
    matroska_with("matroska", &[track.concat()], &cluster)
}

#[test]
fn what_matroska_says_of_the_shape() {
    let display = |width, height, unit| {
        let display = [
            element(&[0x54, 0xB0], &[width]),
            element(&[0x54, 0xBA], &[height]),
            element(&[0x54, 0xB2], &[unit]),
        ];
        Film::of(&matroska_film(&[], &display.concat(), &[]))
    };
    // Pixels, and what is only the shape. The last unit is that of no one.
    for (source, size) in [
        (display(120, 90, 0), (120, 90)),
        (display(4, 3, 3), (120, 90)),
        (display(4, 3, 4), (160, 90)),
    ] {
        let taken = take(source.thumbnail()).expect("a picture");
        assert_eq!((taken.width(), taken.height()), size);
    }
}

#[test]
fn what_can_not_be_read_of_matroska() {
    // Its setup changes at a frame, and its times go at half the speed of all others.
    let state = matroska_film(&[], &[], &element(&[0xA4], b"x"));
    let scale = element(&[0x23, 0x31, 0x4F], &0.5_f32.to_be_bytes());
    for clip in [state, matroska_film(&scale, &[], &[])] {
        let reason = refusal(Film::of(&clip).thumbnail());
        assert!(!reason.to_string().contains("new"), "{reason}");
    }

    // The second picture has lost its size, which shows when the frames are read.
    let clip = matroska_film(&[], &[], &[]);
    let whole = take(Film::of(&clip).thumbnail()).expect("a picture");
    assert_eq!(whole.caveats(), []);
    let mut damaged = clip.0.clone();
    let groups = damaged.windows(4).enumerate();
    let mut groups = groups.filter(|(_, bytes)| bytes[..3] == [0x81, 0, 40]);
    let (at, _) = groups.next().expect("a block");
    damaged[at - 18..at].fill(0);
    let taken = take(Film::of(&Clip(damaged)).thumbnail()).expect("the first");
    assert_eq!(taken.caveats(), [Caveat::Damaged]);
}

/// Each says the same of its pictures in its own way.
#[test]
fn the_same_picture_from_each_container() {
    let taken = |name| {
        let source = Film::load(name);
        let last = source.thumbnail().at(millis(1700)).keyframe();
        let taken = take(last.width(64)).expect(name);
        (taken.bytes().to_vec(), at(&taken))
    };
    let (bytes, at) = taken("talk.mp4");
    // Its first picture is on from the start.
    assert_eq!(at, Duration::from_micros(1_501_500));
    // Its times are rounded to milliseconds, but it says how long a picture lasts.
    assert_eq!(taken("talk.mkv"), (bytes.clone(), at));
    // This one has no edit that takes away the time before it.
    let late = Duration::from_nanos(1_501_500_000 + 66_733_333);
    assert_eq!(taken("talk.frag.mp4"), (bytes, late));
}

#[test]
fn how_a_file_says_that_pictures_are_shown_is_kept_in_matroska() {
    let clap = atom(*b"clap", &words(&[130, 1, 70, 1, 1, 1, 1, 1]));
    let pasp = atom(*b"pasp", &words(&[3, 4]));
    let strip = Strip::video(1000, [100; 12]).with_matrix([0, 1 << 16, 1 << 16, 0]);
    let strip = Stills::GRAY.of(strip, &[clap, pasp].concat());
    let folder = Folder::with("film.mp4", &Movie::new(1000, [strip]).clip());
    let source = folder.open("film.mp4");
    let new = folder.path("film.mkv");
    source.plan(&new).expect("a plan").run().expect("written");
    for at in [0, 500, 1000] {
        let taken = |source: &Source| {
            let taken = take(source.thumbnail().at(millis(at))).expect("a picture");
            let edges = [16, 14, 11, 9];
            assert_eq!((taken.width(), taken.height()), (70, 98));
            let id = u32::try_from(at / 100).expect("small");
            assert_eq!(find(taken.bytes(), edges, |x, y| (y, x)), Some(id));
            taken.bytes().to_vec()
        };
        assert_eq!(taken(&source), taken(&folder.open("film.mkv")));
    }
}

#[test]
fn the_new_file() {
    let folder = Folder::with("film.mp4", &Movie::new(1000, [film(20, &[0, 5])]).clip());
    let source = folder.open("film.mp4");
    let shot = source.thumbnail().at(millis(800)).keyframe();
    let new = folder.path("new.PNG");
    let taken = shot.plan(&new).expect("a plan");
    let said = format!(
        "{}  PNG  160x90  {}\nshows {} at 0:00.500, the last keyframe before 0:00.800\n",
        new.display(),
        said_size(taken.bytes().len()),
        folder.path("film.mp4").display(),
    );
    assert_eq!(taken.to_string(), said);
    assert!(!new.exists(), "nothing is written before it is run");
    taken.run().expect("written");
    assert_eq!(fs::read(&new).expect("it is there"), taken.bytes());

    let mut out = Vec::new();
    taken.write(&mut out).expect("written");
    assert_eq!(out, taken.bytes());
    let error = taken.run().expect_err("it is there");
    assert_eq!(error.action, Action::Write);
    let error = shot.plan(&new).expect_err("it is there");
    assert!(matches!(error.kind, ErrorKind::Exists), "{error:?}");
    let named = take(shot).expect("a picture").named(&new);
    let error = named.expect_err("it is there");
    assert!(matches!(error.kind, ErrorKind::Exists), "{error:?}");
    for name in ["new", ".png", "new.jpe", "new.png.part"] {
        let error = shot.plan(folder.path(name)).expect_err(name);
        assert!(matches!(error.kind, ErrorKind::UnknownImageName), "{name}");
        assert_eq!(
            (error.action, error.path),
            (Action::Write, folder.path(name))
        );
    }
}

/// As kilobytes with one digit after the point.
fn said_size(bytes: usize) -> String {
    let tenths = (bytes + 50) / 100;
    if bytes < 1000 {
        format!("{bytes} bytes")
    } else {
        format!("{}.{} kB", tenths / 10, tenths % 10)
    }
}

/// It may no longer be the picture that was chosen, or no picture at all.
#[test]
fn a_source_that_was_changed() {
    let folder = Folder::with("film.mp4", &Movie::new(1000, [film(3, &[0])]).clip());
    let source = folder.open("film.mp4");
    fs::write(folder.path("film.mp4"), b"something else").expect("written");
    let kind = take(source.thumbnail()).expect_err("it is another");
    assert!(matches!(kind, ErrorKind::Changed), "{kind:?}");
}

/// The file is as large as it says, and takes no space.
#[test]
fn a_frame_that_is_too_large() {
    let clip = Movie::new(1000, [film(1, &[0])]).clip();
    let path = [&TABLES[..], &[b"stsz"]].concat();
    let clip = clip.rewrite(&path, |sizes| {
        sizes[4..8].copy_from_slice(&(300_u32 << 20).to_be_bytes());
    });
    let folder = Folder::with("film.mp4", &clip);
    let file = OpenOptions::new().write(true).open(folder.path("film.mp4"));
    file.and_then(|file| file.set_len(400 << 20)).expect("long");
    let reason = refusal(folder.open("film.mp4").thumbnail());
    assert_eq!(reason.to_string(), "a frame of 314.6 MB is too large");
}
