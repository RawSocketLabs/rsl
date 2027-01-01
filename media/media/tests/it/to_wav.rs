//! Makes WAV files of FLAC ones. The expected samples are those that the frames were built of, or have the MD5
//! checksum that ffmpeg put into a clip.

use std::fs;
use std::io::{self, BufWriter, Write};
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use crypto_legacy::digest::md5::Md5;
use media::media_types::{Clock, Span};
use media::{
    Action, Caveat, Codec, Container, Conversion, ErrorKind, Kind, Length, Note, Refusal, Source,
    Stored,
};
use proptest::prelude::*;

use crate::clip::Clip;
use crate::cut::millis;
use crate::flac::{COMMENT, clip_path, comment};
use crate::flac_file::{FlacFile, Number, count};
use crate::plan::Folder;

/// What a WAV file holds.
pub(crate) struct Wav {
    /// The content of its `fmt ` chunk.
    pub(crate) format: Vec<u8>,

    pub(crate) data: Vec<u8>,
}

impl Wav {
    /// Takes apart a file of nothing but these two chunks.
    fn read(bytes: &[u8]) -> Self {
        let size = |at: usize| {
            let size = bytes[at..][..4].try_into().expect("four bytes");
            u32::from_le_bytes(size) as usize
        };
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(size(4), bytes.len() - 8);
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        let data = 20 + size(16);
        assert_eq!(&bytes[data..][..4], b"data");
        let end = data + 8 + size(data + 4);
        assert_eq!(bytes[end..], [0][..size(data + 4) % 2]);
        Self {
            format: bytes[20..data].to_vec(),
            data: bytes[data + 8..end].to_vec(),
        }
    }

    /// The samples of a mono file of 16 bits.
    fn samples(&self) -> Vec<i32> {
        // Plain numbers, one channel.
        assert_eq!(self.format[..4], [1, 0, 1, 0]);
        let (samples, []) = self.data.as_chunks::<2>() else {
            panic!("half a sample");
        };
        let samples = samples.iter().map(|&sample| i16::from_le_bytes(sample));
        samples.map(i32::from).collect()
    }
}

/// Writes it, which has to give as much as was said.
#[track_caller]
pub(crate) fn written(conversion: &Conversion<Container>) -> Wav {
    let mut out = Vec::new();
    conversion.write(&mut out).expect("written");
    assert_eq!(conversion.size(), Some(out.len() as u64));
    Wav::read(&out)
}

#[track_caller]
pub(crate) fn converted(source: &Source) -> Conversion<Container> {
    source.convert_as(Container::Wav).expect("it can be done")
}

/// The samples and caveats of a mono file with these bytes.
#[track_caller]
fn of_clip(clip: &Clip) -> (Vec<i32>, Vec<Caveat>) {
    let folder = Folder::with("clip.flac", clip);
    let source = folder.open("clip.flac");
    let conversion = converted(&source);
    let samples = written(&conversion).samples();
    (samples, conversion.caveats().to_vec())
}

#[track_caller]
pub(crate) fn refusal(clip: &Clip) -> Refusal {
    let folder = Folder::with("clip.flac", clip);
    let error = folder.open("clip.flac").convert_as(Container::Wav);
    let error = error.expect_err("it can't be done");
    assert_eq!(error.action, Action::Convert);
    match error.kind {
        ErrorKind::Refused {
            track: None,
            reason,
        } => reason,
        kind => panic!("not refused: {kind:?}"),
    }
}

pub(crate) fn silence(at: u64, length: u64) -> Caveat {
    let (at, length) = (millis(at), millis(length));
    Caveat::Silence { at, length }
}

/// Samples of these runs, one after another: from which on, and how many. Those from `None` are silent.
fn runs(runs: &[(Option<u32>, u32)]) -> Vec<i32> {
    let run = |&(from, len): &(Option<u32>, u32)| match from {
        Some(from) => count(from, len),
        None => vec![0; len as usize],
    };
    runs.iter().flat_map(run).collect()
}

/// The MD5 checksum in a FLAC file is one of the same bytes that a WAV file has, if samples take whole bytes.
#[test]
fn every_sample_is_as_it_was() {
    for (name, format) in [
        ("stereo16.flac", &[1, 0, 2, 0, 0x80, 0xBB, 0, 0][..]),
        ("stereo24.flac", &[0xFE, 0xFF, 2, 0, 0x80, 0xBB, 0, 0]),
        ("stereo32.flac", &[0xFE, 0xFF, 2, 0, 0x80, 0xBB, 0, 0]),
        ("surround.flac", &[0xFE, 0xFF, 6, 0, 0x34, 0x30, 0, 0]),
    ] {
        let source = media::open(clip_path(name)).expect("it opens");
        let conversion = converted(&source);
        let named = |caveat: &Caveat| matches!(caveat, Caveat::NotCopied { name, .. } if name == "Vorbis comment");
        assert!(conversion.caveats().iter().all(named), "{name}");
        assert_eq!(conversion.range(), None);
        let wav = written(&conversion);
        assert_eq!(wav.format[..8], *format, "{name}");
        let Stored::Flac(stored) = source.stored() else {
            panic!("not FLAC");
        };
        let mut md5 = Md5::new();
        md5.update(&wav.data).expect("short");
        assert_eq!(Some(md5.finalize().into_bytes()), stored.info.md5, "{name}");
        // Speakers: left and right, or 5.1 with two at the back, as a tag of the clip says.
        if wav.format.len() == 40 {
            let expected = if name == "surround.flac" { 0x3F } else { 0x3 };
            assert_eq!(wav.format[20..24], u32::to_le_bytes(expected), "{name}");
        }
    }
}

#[test]
fn the_new_file_is_described() {
    let path = clip_path("stereo24.flac");
    let source = media::open(&path).expect("it opens");
    let conversion = converted(&source);
    let track = conversion.track();
    assert_eq!((track.index, track.kind), (0, Kind::Audio));
    let length = Span::new(1920, Clock::per_second(48000));
    assert_eq!(track.length, Some(Length::Counted(length)));
    assert_eq!(track.setups[0].codec, Codec::Pcm);
    let expected = format!(
        "new file  WAV  0:00.040  11.6 kB  2318 kb/s\n  \
         0  audio  PCM  48000 Hz, 2 channels, 24 bits  0:00.040\n\
         converts {}\n\
         not copied: Vorbis comment\n",
        path.display()
    );
    assert_eq!(conversion.to_string(), expected);
    let of_part = |to| {
        let part = source.range(millis(10)..millis(to));
        let part = part.convert_as(Container::Wav).expect("it can be done");
        part.to_string()
    };
    for to in [40, 50] {
        let part = of_part(to);
        let range = " from 0:00.010 to its end at 0:00.040\n";
        assert!(part.contains(range), "{part}");
    }
    // Within the last frame, which is still not the end.
    let part = of_part(39);
    assert!(part.contains(" from 0:00.010 to 0:00.039\n"), "{part}");
}

/// From one sample to another, wherever frames start and end.
#[test]
fn a_range_is_cut_to_the_sample() {
    let file = FlacFile::new();
    let folder = Folder::with("talk.flac", &file.of(&file.counting(10)));
    let source = folder.open("talk.flac");
    for (from, to) in [
        (0, 1000),
        (0, 1),
        (99, 101),
        (100, 200),
        (350, 777),
        (999, 1000),
    ] {
        let part = source.range(millis(from)..millis(to));
        let part = part.convert_as(Container::Wav).expect("it can be done");
        assert_eq!(part.range(), Some(&(millis(from)..millis(to))));
        assert_eq!(part.caveats(), []);
        let len = u32::try_from(to - from).expect("small");
        let from = u32::try_from(from).expect("small");
        assert_eq!(written(&part).samples(), count(from, len));
    }
    // To the nearest sample, half of one up.
    let micros = Duration::from_micros;
    let part = source.range(micros(499)..micros(2500));
    let part = part.convert_as(Container::Wav).expect("it can be done");
    assert_eq!(part.range(), Some(&(millis(0)..millis(3))));
    // An end after the end is the end.
    for to in [millis(5000), Duration::MAX] {
        let part = source.range(millis(900)..to).convert_as(Container::Wav);
        let part = part.expect("it can be done");
        assert_eq!(part.range(), Some(&(millis(900)..millis(1000))));
        assert_eq!(written(&part).samples(), count(900, 100));
    }
    let nothing = [
        millis(1000)..millis(2000),
        millis(500)..millis(500),
        Duration::MAX..Duration::MAX,
        micros(100)..micros(200),
        Range {
            start: millis(250),
            end: millis(210),
        },
    ];
    for range in nothing {
        let error = source.range(range.clone()).convert_as(Container::Wav);
        let error = error.expect_err("nothing plays");
        assert!(
            matches!(error.kind, ErrorKind::NothingPlays),
            "{range:?}: {error:?}"
        );
    }
}

/// Everything after a missing frame stays where it was.
#[test]
fn silence_stands_for_what_is_missing() {
    let file = FlacFile::new();
    let mut frames = file.counting(10);
    frames.drain(3..5);
    let expected = runs(&[(Some(0), 300), (None, 200), (Some(500), 500)]);
    let (samples, caveats) = of_clip(&file.of(&frames));
    assert_eq!(samples, expected);
    assert_eq!(caveats, [silence(300, 200)]);

    // The same if frames count samples. They can then be of any size.
    let frame = |at, len| file.frame(Number::Sample(at), &[&count(at, len)]);
    let frames = [
        frame(0, 250),
        frame(250, 50),
        frame(500, 499),
        frame(999, 1),
    ];
    let (samples, caveats) = of_clip(&file.of(&frames));
    assert_eq!(samples, expected);
    assert_eq!(caveats, [silence(300, 200)]);
}

/// Before 2007, nothing said that numbers count samples.
#[test]
fn old_files_can_count_samples() {
    let mut file = FlacFile::new();
    file.blocks = (50, 250);
    let frame = |at, len| file.frame(Number::Frame(at), &[&count(at, len)]);
    let frames = [
        frame(0, 250),
        frame(250, 50),
        frame(500, 250),
        frame(750, 250),
    ];
    let (samples, caveats) = of_clip(&file.of(&frames));
    let expected = [(Some(0), 300), (None, 200), (Some(500), 500)];
    assert_eq!(samples, runs(&expected));
    assert_eq!(caveats, [silence(300, 200)]);
    // Where they start is only known from the second on.
    let (samples, caveats) = of_clip(&file.of(&frames[1..]));
    assert_eq!(samples, runs(&[(Some(250), 50), expected[1], expected[2]]));
    let late = Caveat::StartsLate {
        track: 0,
        by: millis(250),
    };
    assert_eq!(caveats, [late, silence(50, 200)]);
}

/// Even if more frames are missing than each has samples, which old files would mean another thing by.
#[test]
fn numbers_of_small_frames_count_frames() {
    let mut file = FlacFile::new();
    let frames = |numbers: Range<u32>| {
        let frames = numbers.map(|at| file.frame(Number::Frame(at), &[&count(at * 16, 16)]));
        frames.collect::<Vec<_>>()
    };
    let far = [frames(0..1), frames(20..60)].concat();
    let late = [frames(0..10), frames(30..60)].concat();
    file.samples = 960;
    for (blocks, frames, missing) in [((16, 16), far, 1..20), ((16, 20), late, 10..30)] {
        file.blocks = blocks;
        let Range { start, end } = missing;
        let expected = [
            (Some(0), start * 16),
            (None, (end - start) * 16),
            (Some(end * 16), (60 - end) * 16),
        ];
        assert_eq!(of_clip(&file.of(&frames)).0, runs(&expected));
    }
}

#[test]
fn damaged_frames_are_silent() {
    let file = FlacFile::new();
    let mut frames = file.counting(10);
    // One with a wrong sample, one with a wrong number, and one that lost some bytes.
    frames[2][50] ^= 1;
    frames[4][4] ^= 1;
    frames[6].truncate(60);
    let (samples, caveats) = of_clip(&file.of(&frames));
    let parts = (0..10).map(|frame| match frame {
        2 | 4 | 6 => (None, 100),
        frame => (Some(frame * 100), 100),
    });
    assert_eq!(samples, runs(&parts.collect::<Vec<_>>()));
    let gaps = [200, 400, 600].map(|at| silence(at, 100));
    assert_eq!(caveats, [&[Caveat::Damaged][..], &gaps].concat());
}

/// When a silence starts is said for the new file, and only what is in it counts.
#[test]
fn a_range_can_start_and_end_in_silence() {
    let file = FlacFile::new();
    let mut frames = file.counting(10);
    frames.remove(6);
    frames.remove(3);
    let folder = Folder::with("talk.flac", &file.of(&frames));
    let source = folder.open("talk.flac");
    let part = source.range(millis(350)..millis(620));
    let part = part.convert_as(Container::Wav).expect("it can be done");
    assert_eq!(part.range(), Some(&(millis(350)..millis(620))));
    assert_eq!(part.caveats(), [silence(0, 50), silence(250, 20)]);
    let expected = runs(&[(None, 50), (Some(400), 200), (None, 20)]);
    assert_eq!(written(&part).samples(), expected);
    // Mostly in it is still fine, as most of the file is there.
    let part = source.range(millis(310)..millis(450));
    let part = part.convert_as(Container::Wav).expect("it can be done");
    assert_eq!(part.caveats(), [silence(0, 90)]);
    let error = source.range(millis(300)..millis(400));
    let error = error.convert_as(Container::Wav).expect_err("nothing");
    assert!(matches!(error.kind, ErrorKind::NothingPlays), "{error:?}");
}

#[test]
fn a_missing_start_and_end_are_named() {
    let file = FlacFile::new();
    let frames = file.counting(10);
    let late = Caveat::StartsLate {
        track: 0,
        by: millis(200),
    };
    let short = Caveat::CutShort { track: 0 };
    let (samples, caveats) = of_clip(&file.of(&frames[2..9]));
    assert_eq!(samples, count(200, 700));
    assert_eq!(caveats, [late.clone(), short.clone()]);

    let mut damaged = frames;
    damaged[0][20] ^= 1;
    damaged[1][20] ^= 1;
    damaged[9][20] ^= 1;
    let (samples, caveats) = of_clip(&file.of(&damaged));
    assert_eq!(samples, count(200, 700));
    assert_eq!(caveats, [Caveat::Damaged, late, short.clone()]);

    // Cut off within its last frame, or that has a damaged header, or never came.
    let Clip(whole) = file.of(&file.counting(10));
    let last = whole.len() - file.counting(10)[9].len();
    let cut = whole[..whole.len() - 1].to_vec();
    let mut other = whole.clone();
    other[last + 1] ^= 1;
    let mut zeros = whole;
    zeros[last..].fill(0);
    for bytes in [cut, other, zeros] {
        let (samples, caveats) = of_clip(&Clip(bytes));
        assert_eq!(samples, count(0, 900));
        assert_eq!(caveats, [Caveat::Damaged, short.clone()]);
    }
}

/// A piece of a stream counts from when that began, and does not know how long it goes on.
#[test]
fn a_piece_of_a_stream_starts_at_zero() {
    let mut file = FlacFile::new();
    file.samples = 0;
    let (samples, caveats) = of_clip(&file.of(&file.counting(10)[5..]));
    assert_eq!(samples, count(500, 500));
    assert_eq!(caveats, []);

    // But not if it starts with something damaged.
    let mut frames = file.counting(10);
    frames[0][20] ^= 1;
    let (_, caveats) = of_clip(&file.of(&frames));
    let late = Caveat::StartsLate {
        track: 0,
        by: millis(100),
    };
    assert_eq!(caveats, [Caveat::Damaged, late]);

    // Nothing says what time this number is for.
    file.blocks = (50, 100);
    let (_, caveats) = of_clip(&file.of(&file.counting(10)[5..6]));
    assert_eq!(caveats, [Caveat::Damaged]);
}

#[test]
fn what_follows_the_sound_is_left_out() {
    let file = FlacFile::new();
    let Clip(bytes) = file.of(&file.counting(10));
    let end = bytes.len() as u64;
    let trailing = |at| [Caveat::Trailing { at }];
    // A tag as MP3 files have it, zeros, and another FLAC file.
    let tag = [&b"TAG"[..], &[0; 125]].concat();
    let long = vec![0; 3_000_000];
    let another = |at| Caveat::AnotherFile { at };
    let after_tag = [trailing(end)[0].clone(), another(end + 128)];
    for (rest, expected) in [
        (&tag, &trailing(end)[..]),
        (&long, &trailing(end)),
        (&bytes, &[another(end)]),
        (&[&tag[..], &bytes].concat(), &after_tag),
    ] {
        let (samples, caveats) = of_clip(&Clip([&bytes[..], rest].concat()));
        assert_eq!(samples, count(0, 1000));
        assert_eq!(caveats, expected);
    }
    // Without a length it is known all the same, but not if a frame is damaged.
    let mut file = file;
    file.samples = 0;
    let mut frames = file.counting(10);
    let Clip(first) = file.of(&frames);
    let (_, caveats) = of_clip(&Clip([&first[..], &tag].concat()));
    assert_eq!(caveats, trailing(end));
    frames[9][20] ^= 1;
    let Clip(damaged) = file.of(&frames);
    let (samples, caveats) = of_clip(&Clip([&damaged[..], &first].concat()));
    assert_eq!(samples, count(0, 900));
    assert_eq!(caveats, [Caveat::Damaged, another(end)]);
}

/// More samples than it says are there are still samples.
#[test]
fn a_wrong_length_does_not_matter() {
    let mut file = FlacFile::new();
    file.samples = 400;
    let (samples, caveats) = of_clip(&file.of(&file.counting(10)));
    assert_eq!(samples, count(0, 1000));
    assert_eq!(caveats, []);

    let mut frames = file.counting(10);
    frames[9][20] ^= 1;
    let (samples, caveats) = of_clip(&file.of(&frames));
    assert_eq!(samples, count(0, 900));
    assert_eq!(caveats, [Caveat::Damaged]);
}

/// A WAV file can't change, but a part of the source can be without a change.
#[test]
fn a_change_of_format_is_refused() {
    let first = FlacFile::new();
    let mut second = FlacFile::new();
    second.rate = 2000;
    second.bits = 24;
    let mut frames = first.counting(4);
    // Two channels of 24 bits from then on, twice as fast.
    frames.extend((4..10).map(|number| {
        let samples = count(number * 100, 100);
        second.frame(Number::Frame(number), &[&samples, &samples])
    }));
    let clip = first.of(&frames);
    let at = millis(400);
    assert_eq!(refusal(&clip), Refusal::Changes { at });

    let folder = Folder::with("talk.flac", &clip);
    let source = folder.open("talk.flac");
    let part = |from: u64, to: u64| {
        let part = source.range(millis(from)..millis(to));
        part.convert_as(Container::Wav).expect("it can be done")
    };
    assert_eq!(written(&part(100, 400)).samples(), count(100, 300));
    // 50 ms are 100 samples now.
    let later = part(450, 600);
    assert_eq!(later.range(), Some(&(millis(450)..millis(600))));
    let wav = written(&later);
    assert_eq!(wav.format[..8], [0xFE, 0xFF, 2, 0, 0xD0, 7, 0, 0]);
    assert_eq!(wav.data.len(), 300 * 2 * 3);
    assert_eq!(wav.data[..3], [0xF5, 1, 0]);
}

/// A range can end in what is missing before a frame of another format.
#[test]
fn frames_that_are_not_taken_can_be_anything() {
    let first = FlacFile::new();
    let mut frames = first.counting(4);
    let samples = count(0, 100);
    frames.push(first.frame(Number::Frame(5), &[&samples, &samples]));
    let folder = Folder::with("talk.flac", &first.of(&frames));
    let part = folder.open("talk.flac");
    let part = part.range(millis(300)..millis(450));
    let part = part.convert_as(Container::Wav).expect("it can be done");
    let expected = runs(&[(Some(300), 100), (None, 50)]);
    assert_eq!(written(&part).samples(), expected);
}

#[test]
fn what_can_not_be_told_is_refused() {
    let mut file = FlacFile::new();
    let frames = file.counting(10);
    let swapped = [&frames[5..], &frames[..5]].concat();
    assert_eq!(refusal(&file.of(&swapped)), Refusal::OutOfOrder);
    let twice = [&frames[..5], &frames[4..]].concat();
    assert_eq!(refusal(&file.of(&twice)), Refusal::OutOfOrder);
    let other = file.frame(Number::Sample(500), &[&count(500, 100)]);
    let mixed = [&frames[..5], &[other]].concat();
    assert_eq!(refusal(&file.of(&mixed)), Refusal::OutOfOrder);

    // Frames of various sizes that are only numbered.
    file.blocks = (50, 100);
    let frame = |number, len| file.frame(Number::Frame(number), &[&count(0, len)]);
    let various = [frame(0, 100), frame(1, 50), frame(3, 100)];
    let at = millis(150);
    assert_eq!(refusal(&file.of(&various)), Refusal::UnknownGap { at });
    let mut fixed = file.clone();
    fixed.blocks = (100, 100);
    let (samples, _) = of_clip(&fixed.of(&various));
    assert_eq!(
        samples,
        runs(&[(Some(0), 100), (Some(0), 50), (None, 100), (Some(0), 100)])
    );
    // What the frames are counts more than what the file says of them.
    let small = [frame(0, 50), frame(1, 50), frame(3, 50)];
    let (samples, _) = of_clip(&fixed.of(&small));
    assert_eq!(samples.len(), 200);
    let known = [frame(0, 100), frame(1, 50), frame(2, 100)];
    let (samples, _) = of_clip(&file.of(&known));
    assert_eq!(samples.len(), 250);

    file.rate = 0;
    let silent = [file.frame(Number::Frame(0), &[&count(0, 100)])];
    let expected = Refusal::Rate;
    assert_eq!(refusal(&file.of(&silent)), expected);
}

#[test]
fn a_ruin_is_refused() {
    let file = FlacFile::new();
    let mut frames = file.counting(20);
    // As much is missing as is there, and then more.
    let half = [&frames[..5], &frames[10..15]].concat();
    let (samples, _) = of_clip(&file.of(&half));
    assert_eq!(samples.len(), 1500);
    let more = [&frames[..5], &frames[16..]].concat();
    assert_eq!(refusal(&file.of(&more)), Refusal::TooDamaged);
    for frame in &mut frames {
        frame[20] ^= 1;
    }
    assert_eq!(refusal(&file.of(&frames)), Refusal::TooDamaged);
    for clip in [file.of(&[]), file.of(&[vec![0; 5000]])] {
        let folder = Folder::with("clip.flac", &clip);
        let error = folder.open("clip.flac").convert_as(Container::Wav);
        let error = error.expect_err("no frames");
        assert!(matches!(error.kind, ErrorKind::NoFrames), "{error:?}");
    }
}

#[test]
fn a_wrong_checksum_is_named() {
    let mut file = FlacFile::new();
    let frames = file.counting(10);
    let bytes = count(0, 1000);
    let bytes = bytes
        .iter()
        .flat_map(|sample| sample.to_le_bytes().into_iter().take(2));
    let mut md5 = Md5::new();
    md5.update(bytes.collect::<Vec<_>>()).expect("short");
    file.md5 = md5.finalize().into_bytes();
    let (_, caveats) = of_clip(&file.of(&frames));
    assert_eq!(caveats, []);
    file.md5[0] ^= 1;
    let (samples, caveats) = of_clip(&file.of(&frames));
    assert_eq!(samples, count(0, 1000));
    assert_eq!(caveats, [Caveat::OtherSound]);
    // It says nothing about a part, or if something is missing.
    let folder = Folder::with("talk.flac", &file.of(&frames));
    let part = folder.open("talk.flac");
    let part = part.range(..millis(500)).convert_as(Container::Wav);
    assert_eq!(part.expect("it can be done").caveats(), []);
    let (_, caveats) = of_clip(&file.of(&frames[..9]));
    assert_eq!(caveats, [Caveat::CutShort { track: 0 }]);
    let (_, caveats) = of_clip(&file.of(&[&frames[..5], &frames[6..]].concat()));
    assert_eq!(caveats, [silence(500, 100)]);
    // Without a length, a later start and a damaged end tell.
    file.samples = 0;
    let (_, caveats) = of_clip(&file.of(&frames[1..]));
    assert_eq!(caveats, []);
    let mut damaged = frames;
    damaged[9][20] ^= 1;
    let (_, caveats) = of_clip(&file.of(&damaged));
    assert_eq!(caveats, [Caveat::Damaged]);
}

/// Longer than what is read and written at once, with a frame that is damaged where two reads meet.
#[test]
fn long_files_are_whole() {
    let mut file = FlacFile::new();
    file.blocks = (60000, 60000);
    file.samples = 60000 * 30;
    let samples = |number: i32| -> Vec<i32> {
        (0..60000)
            .map(|at| (at * 7 + number * 13) % 60000 - 30000)
            .collect()
    };
    let frames = (0..)
        .zip(0..30)
        .map(|(number, seed)| file.frame(Number::Sample(number * 60000), &[&samples(seed)]));
    let mut frames: Vec<_> = frames.collect();
    // This one goes over the first MiB, and eight are missing after it, which is more than 2^18 samples.
    let at = 8;
    assert!((frames[0].len() * at..frames[0].len() * (at + 1)).contains(&(1 << 20)));
    frames[at][100_000] ^= 1;
    frames.drain(at + 1..at + 9);
    let (written, caveats) = of_clip(&file.of(&frames));
    let expected = (0..30).flat_map(|number| match number {
        8..17 => vec![0; 60000],
        number => samples(number),
    });
    let is_same = written.iter().copied().eq(expected);
    assert!(is_same, "another sample");
    assert_eq!(caveats, [Caveat::Damaged, silence(480_000, 540_000)]);
}

/// The file is read a MiB at a time, from the first frame on, and the header of a frame can go from one into the next.
#[test]
fn frames_are_found_wherever_they_start() {
    let file = FlacFile::new();
    let frames = file.counting(10);
    let Clip(start) = file.of(&frames[..5]);
    let end = 42 + (1 << 20);
    for at in end - 20..end + 2 {
        let mut bytes = start.clone();
        bytes.resize(at, 0);
        bytes.extend(frames[5..].concat());
        let (samples, caveats) = of_clip(&Clip(bytes));
        assert_eq!(samples, count(0, 1000), "{at}");
        assert_eq!(caveats, [Caveat::Damaged], "{at}");
    }
    // The marker of a FLAC file alone does not make one, whatever follows it.
    let other = b"fLaC\x81\0\0\x22".to_vec();
    let frames = [&frames[..5], &[other], &frames[5..]].concat();
    let (samples, caveats) = of_clip(&file.of(&frames));
    assert_eq!(samples, count(0, 1000));
    assert_eq!(caveats, [Caveat::Damaged]);
}

/// A few bytes can claim to be the longest of frames.
#[test]
fn the_search_for_frames_gives_up() {
    let file = FlacFile::new();
    let samples = vec![0; 65535];
    let mut long = file.frame(Number::Frame(1), &[&samples[..]; 8]);
    // Its header, and then no kind of subframe that there is.
    long.truncate(10);
    long.push(0xFF);
    let frames = file.counting(10);
    let with = |times| {
        let long = vec![long.clone(); times];
        file.of(&[&frames[..1], &long[..], &frames[1..]].concat())
    };
    // Each is 2^19 samples, and all may take 2^28 of them.
    let (samples, caveats) = of_clip(&with(500));
    assert_eq!(samples, count(0, 1000));
    assert_eq!(caveats, [Caveat::Damaged]);
    assert_eq!(refusal(&with(520)), Refusal::TooDamaged);
}

/// What is wrong before the frames is said too.
#[test]
fn notes_on_the_source_are_kept() {
    let file = FlacFile::new();
    // Only the first of them belongs there.
    let blocks = vec![(0, file.info()); 1200];
    let frames = file.counting(10).concat();
    let clip = Clip([FlacFile::start(&blocks), frames].concat());
    let folder = Folder::with("clip.flac", &clip);
    let source = folder.open("clip.flac");
    let Some(&Note::More { count }) = source.notes().last() else {
        panic!("all are named");
    };
    let conversion = converted(&source);
    let expected = [Caveat::Damaged, Caveat::More { count }];
    assert_eq!(conversion.caveats(), expected);
}

/// The speakers that a tag names are those of the stream, not of a frame with other channels.
#[test]
fn speakers_are_those_of_the_frames() {
    let mut file = FlacFile::new();
    file.channels = 3;
    let tag = "WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x103";
    let samples = count(0, 100);
    for (channels, speakers) in [(3, 0x103), (4, 0x33)] {
        let frame = file.frame(Number::Frame(0), &vec![&samples[..]; channels]);
        let blocks = [(0, file.info()), (COMMENT, comment(&[tag]))];
        let clip = Clip([FlacFile::start(&blocks), frame].concat());
        let folder = Folder::with("clip.flac", &clip);
        let source = folder.open("clip.flac");
        let wav = written(&converted(&source));
        assert_eq!(wav.format[20..24], u32::to_le_bytes(speakers));
    }
}

#[test]
fn a_new_file_appears_when_it_is_complete() {
    let folder = Folder::with("talk.flac", &{
        let file = FlacFile::new();
        file.of(&file.counting(10))
    });
    let source = folder.open("talk.flac");
    let to = folder.path("talk.wav");
    let conversion = source.convert(&to).expect("it can be done");
    assert!(!to.exists());
    let text = conversion.to_string();
    let first = format!("{}  WAV  0:01.000  2.0 kB  16 kb/s\n", to.display());
    assert!(text.starts_with(&first), "{text}");
    conversion.run().expect("it runs");
    let wav = Wav::read(&fs::read(&to).expect("it is there"));
    assert_eq!(wav.samples(), count(0, 1000));

    let error = conversion.run().expect_err("it is there");
    assert!(matches!(error.kind, ErrorKind::Exists), "{error:?}");
    let error = source.convert(&to).expect_err("it is there");
    assert!(matches!(error.kind, ErrorKind::Exists), "{error:?}");
    assert_eq!(error.action, Action::Write);
}

#[test]
fn a_source_that_changes_is_noticed() {
    let file = FlacFile::new();
    let folder = Folder::with("talk.flac", &file.of(&file.counting(10)));
    let source = folder.open("talk.flac");
    let to = folder.path("talk.wav");
    let conversion = source.convert(&to).expect("it can be done");
    let Clip(shorter) = file.of(&file.counting(9));
    fs::write(folder.path("talk.flac"), shorter).expect("written");
    let error = conversion.run().expect_err("it changed");
    assert!(matches!(error.kind, ErrorKind::Changed), "{error:?}");
    let expected = "it was changed after it was opened";
    assert_eq!(error.kind.to_string(), expected);
    let error = source.convert(&to).expect_err("it changed");
    assert!(matches!(error.kind, ErrorKind::Changed), "{error:?}");
    assert!(!to.exists());
}

/// Changes a file once it is written to.
struct Meddler {
    path: PathBuf,
    new: Option<Vec<u8>>,
}

impl Write for Meddler {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(new) = self.new.take() {
            fs::write(&self.path, new)?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_source_that_changes_meanwhile_is_noticed() {
    let mut file = FlacFile::new();
    file.blocks = (50000, 50000);
    file.samples = 50000 * 40;
    let samples = vec![1; 50000];
    let frames: Vec<_> = (0..40)
        .map(|number| file.frame(Number::Frame(number), &[&samples]))
        .collect();
    let Clip(whole) = file.of(&frames);
    let shorter = whole[..100_000].to_vec();
    let mut damaged = whole.clone();
    damaged[3_000_000] ^= 1;
    for new in [whole.clone(), shorter, damaged] {
        let folder = Folder::with("talk.flac", &Clip(whole.clone()));
        let source = folder.open("talk.flac");
        let path = folder.path("talk.flac");
        let out = Meddler {
            path,
            new: Some(new),
        };
        let error = converted(&source).write(out).expect_err("it changed");
        assert!(matches!(error.kind, ErrorKind::Changed), "{error:?}");
        assert_eq!(error.action, Action::Convert);
    }
}

#[test]
fn a_pipe_can_be_converted() {
    let file = FlacFile::new();
    let Clip(bytes) = file.of(&file.counting(10));
    let source = media::spool(&bytes[..]).expect("it opens");
    let conversion = converted(&source);
    assert_eq!(written(&conversion).samples(), count(0, 1000));
    assert!(conversion.to_string().contains("\nconverts piped input\n"));
    // Nothing is left behind in what it is written through.
    let mut out = BufWriter::new(Vec::new());
    conversion.write(&mut out).expect("written");
    assert_eq!(out.get_ref().len(), 44 + 2000);
}

#[test]
fn only_what_is_possible_is_done() {
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let error = source.plan(folder.path("new.wav")).expect_err("a copy");
    assert!(
        matches!(error.kind, ErrorKind::NeedsConversion),
        "{error:?}"
    );
    let error = source.convert(folder.path("new.mkv")).expect_err("no WAV");
    assert!(
        matches!(error.kind, ErrorKind::OtherConversion),
        "{error:?}"
    );
    let expected = "for audio conversion choose .wav, .flac, .opus or .ogg";
    assert_eq!(error.kind.to_string(), expected);

    let file = FlacFile::new();
    let folder = Folder::with("talk.flac", &file.of(&file.counting(10)));
    let source = folder.open("talk.flac");
    let error = source.plan(folder.path("new.wav")).expect_err("a copy");
    assert!(
        matches!(error.kind, ErrorKind::NeedsConversion),
        "{error:?}"
    );
    let error = source.convert(folder.path("new.mkv")).expect_err("no WAV");
    assert!(
        matches!(error.kind, ErrorKind::OtherConversion),
        "{error:?}"
    );
    let error = source.keep([1]).convert_as(Container::Wav);
    let error = error.expect_err("no such track");
    assert!(matches!(error.kind, ErrorKind::NoTrack(1)), "{error:?}");
    let error = source.only(Kind::Video).convert_as(Container::Wav);
    let error = error.expect_err("no such track");
    assert!(matches!(error.kind, ErrorKind::NoTrackOf(Kind::Video)));
}

/// Only the first few are named one by one.
#[test]
fn many_silences_are_summed_up() {
    let file = FlacFile::new();
    let mut frames = file.counting(30);
    let mut number = 0;
    frames.retain(|_| {
        number += 1;
        number % 2 == 1
    });
    let folder = Folder::with("talk.flac", &file.of(&frames));
    let text = converted(&folder.open("talk.flac")).to_string();
    let lines = text.lines().filter(|line| line.starts_with("silence: "));
    let lines: Vec<_> = lines.collect();
    let first = "silence: 0:00.100 at 0:00.100, for what is missing or damaged in the source";
    assert_eq!((lines.len(), lines[0]), (11, first), "{text}");
    assert_eq!(lines[10], "silence: 4 more times");

    // Beyond a thousand, they are only counted.
    let numbers = (0..2010).filter(|number| number % 2 == 0 || *number > 2006);
    let frames: Vec<_> = numbers
        .map(|number| file.frame(Number::Sample(number * 16), &[&count(0, 16)]))
        .collect();
    let mut file = file;
    file.samples = 0;
    let (_, caveats) = of_clip(&file.of(&frames));
    assert_eq!(caveats.len(), 1001);
    assert_eq!(caveats[1000], Caveat::More { count: 3 });
}

/// Two changes in the same frame can leave its CRC unchanged. Rebuild
/// the frame independently to verify that this is valid verbatim PCM.
#[test]
fn two_changed_samples_can_still_make_a_valid_frame() {
    let file = FlacFile::new();
    let original = file.counting(1);
    let mut frames = original.clone();
    frames[0][37] = 6;
    frames[0][67] = 18;
    let mut expected = count(0, 100);
    expected[13] = 1550;
    expected[28] = 4637;
    assert_eq!(frames[0], file.frame(Number::Frame(0), &[&expected]));
    assert_eq!(
        &counting_samples(&file, &original, &frames[0])[..100],
        expected
    );
    let (actual, _) = of_clip(&file.of(&frames));
    assert_eq!(actual, expected);
}

/// The fixture contains verbatim frames, each with 100 big-endian
/// samples followed by a two-byte CRC. If the changed bytes encode a
/// different valid frame at that position, those are now its samples.
fn counting_samples(file: &FlacFile, frames: &[Vec<u8>], changed: &[u8]) -> Vec<i32> {
    let mut expected = count(0, file.samples);
    let altered = changed.chunks_exact(frames[0].len());
    for (i, (original, frame)) in frames.iter().zip(altered).enumerate() {
        if original == frame {
            continue;
        }
        let end = frame.len() - 2;
        let values = frame[end - 200..end].as_chunks::<2>().0;
        let values: Vec<_> = values
            .iter()
            .map(|&v| i32::from(i16::from_be_bytes(v)))
            .collect();
        let number = Number::Frame(u32::try_from(i).expect("ten frames"));
        if frame == file.frame(number, &[&values]) {
            expected[i * 100..(i + 1) * 100].copy_from_slice(&values);
        }
    }
    expected
}

proptest! {
    /// Whatever is wrong, there is an answer, and what is written is what was promised. Samples that are there are in
    /// their place.
    #[test]
    fn damage_never_moves_a_sample(
        changes in prop::collection::vec((0..2500_usize, any::<u8>()), 1..12),
        cut in 100..2500_usize,
        from in 0..1000_u64,
    ) {
        let file = FlacFile::new();
        let frames = file.counting(10);
        let Clip(mut bytes) = file.of(&frames);
        for (at, change) in changes {
            // Only frames, and the numbers in their checked headers.
            let at = 42 + at % (bytes.len() - 42);
            bytes[at] = change;
        }
        let expected = counting_samples(&file, &frames, &bytes[42..]);
        bytes.truncate(cut);
        let folder = Folder::with("clip.flac", &Clip(bytes));
        let source = folder.open("clip.flac");
        let Ok(conversion) = source.range(millis(from)..).convert_as(Container::Wav) else {
            return Ok(());
        };
        let late = conversion.caveats().iter().find_map(|caveat| match caveat {
            Caveat::StartsLate { by, .. } => Some(*by),
            _ => None,
        });
        let start = u32::try_from(late.unwrap_or_default().as_millis()).expect("small");
        let start = start + u32::try_from(from).expect("small");
        let samples = written(&conversion).samples();
        let start = usize::try_from(start).expect("small");
        prop_assert!(start + samples.len() <= expected.len());
        for (sample, &expected) in samples.iter().zip(&expected[start..]) {
            prop_assert!(*sample == expected || *sample == 0);
        }
    }
}
