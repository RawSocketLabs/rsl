//! Makes WAV files of tracks with sound in MP4, `QuickTime` and Matroska files. The expected samples are worked out
//! here from the times that the files were given.

use std::ops::Range;
use std::time::{Duration, SystemTime};
use std::{fs, iter};

use crypto_legacy::digest::md5::Md5;
use media::media_types::{Clock, Span};
use media::{Caveat, Codec, Container, Conversion, Error, ErrorKind, Kind, Length, Refusal};
use proptest::prelude::*;

use crate::clip::{Clip, TABLES, atom, element, entry, matroska_with, words};
use crate::cut::millis;
use crate::flac::{COMMENT, comment};
use crate::flac_file::{FlacFile, Number, count};
use crate::movie::{Movie, Sample, Strip};
use crate::plan::Folder;
use crate::to_wav::{converted, silence, written};

/// Where an edit starts that shows nothing.
const EMPTY: u32 = u32::MAX;

/// Normal speed.
const SPEED: u32 = 0x1_0000;

/// A file with stereo sound of 16 bits, where each sample is its own position plus one on the left, and the negative
/// of that on the right.
const fn stereo() -> FlacFile {
    let mut file = FlacFile::new();
    file.channels = 2;
    file
}

/// A frame of such a file.
fn frame(file: &FlacFile, number: u32, samples: Range<u32>) -> Vec<u8> {
    let left = count(samples.start, samples.end - samples.start);
    let right: Vec<_> = left.iter().map(|sample| -sample).collect();
    file.frame(Number::Frame(number), &[&left, &right])
}

/// Ten frames of a hundred samples each.
fn frames(file: &FlacFile) -> Vec<Vec<u8>> {
    let numbers = 0..10;
    let frames = numbers.map(|number| frame(file, number, number * 100..(number + 1) * 100));
    frames.collect()
}

/// The atom that says how such frames are decoded.
fn setup(file: &FlacFile) -> Vec<u8> {
    let blocks = FlacFile::start(&[(0, file.info())]);
    atom(*b"dfLa", &[&[0; 4], &blocks[4..]].concat())
}

/// The same in a Matroska file.
fn private(file: &FlacFile) -> Vec<u8> {
    let setup = FlacFile::start(&[(0, file.info())]);
    element(&[0x63, 0xA2], &setup)
}

/// A track of these packets, each with how long it lasts, whose clock counts samples.
fn flac_strip(file: &FlacFile, packets: impl IntoIterator<Item = (u32, Vec<u8>)>) -> Strip {
    let samples = packets.into_iter().map(|(duration, body)| Sample {
        body,
        ..Sample::new(0, duration, 4)
    });
    let strip = Strip::sound(*b"fLaC", file.rate, samples.collect());
    strip.with_codec(*b"fLaC", &setup(file))
}

/// The same sound without compression.
fn pcm_strip(samples: u32) -> Strip {
    let samples = count(0, samples).into_iter().map(|sample| {
        let sample = i16::try_from(sample).expect("small");
        let body = [sample.to_le_bytes(), (-sample).to_le_bytes()].concat();
        Sample {
            body,
            ..Sample::new(0, 1, 4)
        }
    });
    Strip::sound(*b"sowt", 1000, samples.collect())
}

/// The left side of stereo sound, once it was compared with the right one.
#[track_caller]
fn left(conversion: &Conversion<Container>) -> Vec<i32> {
    let wav = written(conversion);
    assert_eq!(wav.format[..4], [1, 0, 2, 0]);
    let (samples, []) = wav.data.as_chunks::<4>() else {
        panic!("half a sample");
    };
    let samples = samples.iter().map(|&[a, b, c, d]| {
        let (left, right) = (i16::from_le_bytes([a, b]), i16::from_le_bytes([c, d]));
        assert_eq!(left, -right);
        i32::from(left)
    });
    samples.collect()
}

/// The samples and caveats of a file with these bytes.
#[track_caller]
fn of_clip(clip: &Clip) -> (Vec<i32>, Vec<Caveat>) {
    let folder = Folder::with("clip", clip);
    let conversion = converted(&folder.open("clip"));
    (left(&conversion), conversion.caveats().to_vec())
}

fn attempt(clip: &Clip) -> Result<Conversion<Container>, Error> {
    let folder = Folder::with("clip", clip);
    folder.open("clip").convert_as(Container::Wav)
}

/// Why it can't be done, and of which track that is.
#[track_caller]
fn refusal(clip: &Clip) -> (Option<u32>, Refusal) {
    match attempt(clip).expect_err("it can't be done").kind {
        ErrorKind::Refused { track, reason } => (track, reason),
        kind => panic!("not refused: {kind:?}"),
    }
}

fn pause(at: u64, length: u64) -> Caveat {
    let (at, length) = (millis(at), millis(length));
    Caveat::Pause { at, length }
}

fn silent(samples: usize) -> Vec<i32> {
    vec![0; samples]
}

/// A Matroska file with one track of sound: its codec and other elements about it, its rate and depth, and when each
/// packet starts.
fn matroska(codec: &str, about: &[u8], (rate, bits): (f64, u8), blocks: &[(u16, &[u8])]) -> Clip {
    let audio = [
        element(&[0xB5], &rate.to_be_bytes()),
        element(&[0x9F], &[2]),
        element(&[0x62, 0x64], &[bits]),
    ];
    let audio = element(&[0xE1], &audio.concat());
    let track = [entry(2, codec), about.to_vec(), audio];
    let clusters = blocks.iter().map(|(time, frame)| {
        // The time is that of the cluster.
        let block = [&[0x81, 0, 0, 0x80], *frame].concat();
        let block = element(&[0xA3], &block);
        let time = element(&[0xE7], &time.to_be_bytes());
        element(&[0x1F, 0x43, 0xB6, 0x75], &[time, block].concat())
    });
    let clusters: Vec<_> = clusters.collect();
    matroska_with("matroska", &[track.concat()], &clusters.concat())
}

#[test]
fn uncompressed_sound_is_as_it_was() {
    // The clip has 24 bits, first byte last as in a WAV file, and nothing but them in its `mdat`.
    let Clip(bytes) = Clip::load("tone.pcm.mp4");
    let at = bytes.windows(4).position(|name| name == b"mdat");
    let at = at.expect("it is there") + 4;
    let folder = Folder::with_clip("tone.pcm.mp4");
    let conversion = converted(&folder.open("tone.pcm.mp4"));
    let wav = written(&conversion);
    assert_eq!(wav.data.len(), 480 * 3);
    assert_eq!(wav.data, bytes[at..][..480 * 3]);
    let format = [0xFE, 0xFF, 1, 0, 0x80, 0xBB, 0, 0];
    assert_eq!(wav.format[..8], format);

    // The same numbers from other ways to store them. WAV has those of 8 bits from 0 to 255.
    let packet = [0x80, 0x01, 0x7F, 0xFE, 0x00, 0x02, 0xFF, 0x03];
    let swapped = |size: usize| {
        let samples = packet.chunks(size);
        samples.flat_map(|one| one.iter().rev().copied()).collect()
    };
    for (codec, bits, expected) in [
        ("A_PCM/INT/LIT", 16, packet.to_vec()),
        ("A_PCM/INT/BIG", 16, swapped(2)),
        ("A_PCM/INT/LIT", 32, packet.to_vec()),
        ("A_PCM/INT/BIG", 32, swapped(4)),
        ("A_PCM/INT/LIT", 8, packet.to_vec()),
    ] {
        let clip = matroska(codec, &[], (1000.0, bits), &[(0, &packet)]);
        let folder = Folder::with("clip", &clip);
        let wav = written(&converted(&folder.open("clip")));
        assert_eq!(wav.data, expected, "{codec}, {bits}");
        assert_eq!(wav.format[14..16], [bits, 0], "{codec}, {bits}");
    }
}

#[test]
fn the_new_file_is_described() {
    let file = stereo();
    let packets = frames(&file).into_iter().map(|frame| (100, frame));
    let strip = flac_strip(&file, packets).with_edits(&[[250, EMPTY, SPEED], [1000, 0, SPEED]]);
    let video = Strip::video(1000, [100; 10]);
    let folder = Folder::with("talk.mp4", &Movie::new(1000, [video, strip]).clip());
    let source = folder.open("talk.mp4");
    let conversion = source
        .convert(folder.path("talk.wav"))
        .expect("it can be done");
    let expected = format!(
        "{}  WAV  0:01.250  5.0 kB  32 kb/s\n  \
         0  audio  PCM  1000 Hz, 2 channels, 16 bits  0:01.250\n\
         converts {}\n\
         left out: track 0 (video), as the new file only has sound\n\
         pause: 0:00.250 at 0:00.000, where the source plays nothing either\n",
        folder.path("talk.wav").display(),
        folder.path("talk.mp4").display(),
    );
    assert_eq!(conversion.to_string(), expected);
    let track = conversion.track();
    assert_eq!((track.index, track.setups[0].codec), (0, Codec::Pcm));
    let length = Span::new(1250, Clock::per_second(1000));
    assert_eq!(track.length, Some(Length::Counted(length)));
    conversion.run().expect("written");
    let size = fs::metadata(folder.path("talk.wav")).expect("a file").len();
    assert_eq!(Some(size), conversion.size());

    // Whoever asks for sound alone knows that pictures are left out.
    let conversion = source.only(Kind::Audio).convert_as(Container::Wav);
    let conversion = conversion.expect("it can be done");
    assert_eq!(conversion.caveats(), [pause(0, 250)]);
    assert_eq!(left(&conversion), [silent(250), count(0, 1000)].concat());
}

/// Times of the new file are those of the source, so that the sound can be put next to a cut of the pictures.
#[test]
fn a_range_counts_from_the_start_of_the_file() {
    let file = stereo();
    let packets = frames(&file).into_iter().map(|frame| (100, frame));
    let strip = flac_strip(&file, packets).with_edits(&[[250, EMPTY, SPEED], [1000, 0, SPEED]]);
    let video = Strip::video(1000, [100; 13]);
    let folder = Folder::with("talk.mp4", &Movie::new(1000, [video, strip]).clip());
    let source = folder.open("talk.mp4");
    let part = |from, to| {
        let part = source.range(millis(from)..millis(to));
        part.convert_as(Container::Wav)
    };
    for (from, to, expected) in [
        (200, 300, [silent(50), count(0, 50)].concat()),
        (300, 500, count(50, 200)),
        (1200, 1300, count(950, 50)),
    ] {
        let conversion = part(from, to).expect("it can be done");
        assert_eq!(left(&conversion), expected, "{from} to {to}");
        let end = to.min(1250);
        assert_eq!(conversion.range(), Some(&(millis(from)..millis(end))));
    }
    let text = part(1200, 1300).expect("it can be done").to_string();
    assert!(
        text.contains(" from 0:01.200 to its end at 0:01.250\n"),
        "{text}"
    );
    for (from, to) in [(0, 250), (1250, 1300)] {
        let error = part(from, to).expect_err("there is no sound");
        assert!(matches!(error.kind, ErrorKind::NothingPlays), "{error:?}");
    }
}

/// A file that says when to play what in milliseconds can't say it to the sample.
#[test]
fn rounded_lengths_drop_nothing() {
    let mut file = stereo();
    file.rate = 44_100;
    let packets = || frames(&file).into_iter().map(|frame| (100, frame));
    // These 1000 samples take 22.68 ms.
    for length in [22, 23] {
        let strip = flac_strip(&file, packets()).with_edits(&[[length, 0, SPEED]]);
        let (samples, caveats) = of_clip(&Movie::new(1000, [strip]).clip());
        assert_eq!((samples, caveats), (count(0, 1000), Vec::new()), "{length}");
    }
    // An edit that ends earlier is meant.
    let strip = flac_strip(&file, packets()).with_edits(&[[20, 0, SPEED]]);
    let (samples, caveats) = of_clip(&Movie::new(1000, [strip]).clip());
    assert_eq!((samples, caveats), (count(0, 882), Vec::new()));
    // What comes next follows on the last sample.
    for length in [22, 23] {
        let edits = [[length, 0, SPEED], [length, 0, SPEED]];
        let strip = flac_strip(&file, packets()).with_edits(&edits);
        let (samples, caveats) = of_clip(&Movie::new(1000, [strip]).clip());
        assert_eq!(caveats, [], "{length}");
        assert_eq!(
            samples,
            [count(0, 1000), count(0, 1000)].concat(),
            "{length}"
        );
    }
}

/// The same with more after it, or less asked for.
#[test]
fn what_follows_a_rounded_length_is_whole() {
    let mut file = stereo();
    file.rate = 44_100;
    let packets = || frames(&file).into_iter().map(|frame| (100, frame));
    let source = |strip: Strip, edits: &[[u32; 3]]| {
        Folder::with("clip", &Movie::new(1000, [strip.with_edits(edits)]).clip())
    };
    // The first plays 30 samples more than in 22 ms. The second lasts 441, from the 81st on.
    let folder = source(
        flac_strip(&file, packets()),
        &[[22, 0, SPEED], [10, 80, SPEED], [5, 0, SPEED]],
    );
    let samples = left(&converted(&folder.open("clip")));
    let expected = [count(0, 1000), count(80, 441), count(0, 221)];
    assert_eq!(samples, expected.concat());

    let folder = source(
        flac_strip(&file, packets()),
        &[[22, 0, SPEED], [22, 0, SPEED]],
    );
    let part = folder.open("clip");
    let part = part.range(..millis(40)).convert_as(Container::Wav);
    let samples = left(&part.expect("it can be done"));
    assert_eq!(samples, [count(0, 1000), count(0, 764)].concat());

    // Each is 30 samples late, or all but as much, and then nothing plays for 44. That is what is left of it.
    let last = [22, 0, SPEED];
    for (edits, expected) in [
        (vec![last; 4], vec![count(0, 1000); 4]),
        (
            vec![last, [1, EMPTY, SPEED], last],
            vec![count(0, 1000), silent(14), count(0, 1000)],
        ),
        (
            vec![last, last, [1, EMPTY, SPEED], last],
            vec![count(0, 1000); 3],
        ),
    ] {
        let folder = source(flac_strip(&file, packets()), &edits);
        let samples = left(&converted(&folder.open("clip")));
        assert_eq!(samples, expected.concat(), "{edits:?}");
    }

    // The first ends in a pause, which is as long as it says.
    let mut strip = flac_strip(&file, packets());
    strip.samples[0].duration = 200;
    let folder = source(strip, &[[3, 0, SPEED], [10, 200, SPEED]]);
    let samples = left(&converted(&folder.open("clip")));
    let expected = [count(0, 100), silent(32), count(100, 441)];
    assert_eq!(samples, expected.concat());

    // Both clocks are coarse: the track is said to end after 14 of its ticks, or 1029 samples.
    let mut strip = flac_strip(&file, packets());
    strip.clock = 600;
    for (sample, place) in strip.samples.iter_mut().zip(0_u32..) {
        let time = |samples: u32| (samples * 600).div_ceil(44_100);
        sample.duration = time((place + 1) * 100) - time(place * 100);
    }
    let folder = source(strip, &[[22, 0, SPEED]]);
    let conversion = converted(&folder.open("clip"));
    assert_eq!(left(&conversion), count(0, 1000));
    assert_eq!(conversion.caveats(), []);
}

/// The last packet has more than it says. That does not push out what comes next.
#[test]
fn a_packet_does_not_reach_into_the_next_edit() {
    let file = stereo();
    let strip = || {
        let mut strip = flac_strip(&file, frames(&file).into_iter().map(|frame| (100, frame)));
        strip.samples[9].duration = 50;
        strip
    };
    let edits = [[950, 0, SPEED], [950, 0, SPEED]];
    let clip = Movie::new(1000, [strip().with_edits(&edits)]).clip();
    let (samples, caveats) = of_clip(&clip);
    assert_eq!(samples, [count(0, 950), count(0, 1000)].concat());
    assert_eq!(caveats, []);
}

/// One entry of a track can say something else of its samples than the one before.
#[test]
fn a_change_within_the_sound_is_refused() {
    let file = stereo();
    let mut other = file.clone();
    other.rate = 2000;
    let first = flac_strip(&file, frames(&file).into_iter().map(|frame| (100, frame)));
    let second = flac_strip(&other, frames(&other).into_iter().map(|frame| (50, frame)));
    let clip = Movie::new(1000, [first.clone().followed_by(second)]).clip();
    let at = millis(1000);
    assert_eq!(refusal(&clip), (Some(0), Refusal::Changes { at }));
    let folder = Folder::with("clip", &clip);
    let source = folder.open("clip");
    // Each of them can be had alone.
    for (range, rate) in [(0..1000, 1000.0), (1000..1500, 2000.0)] {
        let part = source.range(millis(range.start)..millis(range.end));
        let conversion = part.convert_as(Container::Wav).expect("it can be done");
        assert_eq!(left(&conversion), count(0, 1000));
        let sound = conversion.track().setups[0].sound.expect("sound");
        assert_eq!(sound.rate, Some(rate));
    }
    // Another way to store the same does not matter.
    let second = pcm_strip(1000).with_codec(*b"twos", &[]);
    let clip = Movie::new(1000, [pcm_strip(1000).followed_by(second)]).clip();
    let swapped = |sample: &i32| i16::try_from(*sample).expect("small").swap_bytes().into();
    let folder = Folder::with("clip", &clip);
    let wav = written(&converted(&folder.open("clip")));
    let (samples, _) = wav.data.as_chunks::<2>();
    let samples = samples
        .iter()
        .step_by(2)
        .map(|&sample| i32::from(i16::from_le_bytes(sample)));
    let expected = count(0, 1000).iter().map(swapped).collect::<Vec<i32>>();
    assert_eq!(
        samples.collect::<Vec<_>>(),
        [count(0, 1000), expected].concat()
    );
}

#[test]
fn of_what_plays_twice_the_first_is_kept() {
    let file = stereo();
    let packets = frames(&file)
        .into_iter()
        .zip([100, 90, 100, 60, 100, 100, 100, 100, 100, 100]);
    let strip = flac_strip(&file, packets.map(|(frame, duration)| (duration, frame)));
    let (samples, caveats) = of_clip(&Movie::new(1000, [strip]).clip());
    let expected = [count(0, 200), count(210, 190), count(440, 560)];
    assert_eq!(samples, expected.concat());
    let overlaps = Caveat::Overlaps {
        track: 0,
        count: 2,
        longest: millis(40),
    };
    let line = "overlaps: 2 in track 0 of up to 0:00.040, where only what comes first is kept";
    assert_eq!(overlaps.to_string(), line);
    assert_eq!(caveats, [overlaps]);

    // One that is over before the one before it.
    let packets = [
        (30, frame(&file, 0, 0..100)),
        (60, frame(&file, 1, 100..140)),
        (100, frame(&file, 2, 200..300)),
    ];
    let (samples, caveats) = of_clip(&Movie::new(1000, [flac_strip(&file, packets)]).clip());
    assert_eq!(samples, [count(0, 100), count(210, 90)].concat());
    let overlaps = Caveat::Overlaps {
        track: 0,
        count: 2,
        longest: millis(40),
    };
    assert_eq!(caveats, [overlaps]);
}

/// Everything after a damaged frame stays where it was.
#[test]
fn damaged_frames_are_silent() {
    let file = stereo();
    let mut all = frames(&file);
    for place in [3, 6] {
        *all[place].last_mut().expect("a byte") ^= 1;
    }
    // One of the lost ones is longer than it says, and one can't even say it.
    all[6][..4].fill(0);
    let expected = [
        count(0, 300),
        silent(100),
        count(400, 200),
        silent(100),
        count(700, 300),
    ];
    let packets = all.iter().map(|frame| (100, frame.clone()));
    let clip = Movie::new(1000, [flac_strip(&file, packets)]).clip();
    let (samples, caveats) = of_clip(&clip);
    assert_eq!(samples, expected.concat());
    let expected = [Caveat::Damaged, silence(300, 100), silence(600, 100)];
    assert_eq!(caveats, expected);

    // In Matroska too, where the next one says how long they last.
    let blocks: Vec<_> = (0..)
        .step_by(100)
        .zip(all.iter().map(Vec::as_slice))
        .collect();
    let clip = matroska("A_FLAC", &private(&file), (1000.0, 16), &blocks);
    let of_matroska = of_clip(&clip);
    assert_eq!(of_matroska, (samples, caveats));

    // Two of them in a row are one silence, and nothing but itself says how long the last one is.
    let mut all = frames(&file);
    for place in [3, 4, 9] {
        *all[place].last_mut().expect("a byte") ^= 1;
    }
    let blocks: Vec<_> = (0..)
        .step_by(100)
        .zip(all.iter().map(Vec::as_slice))
        .collect();
    let clip = matroska("A_FLAC", &private(&file), (1000.0, 16), &blocks);
    let (samples, caveats) = of_clip(&clip);
    let expected = [count(0, 300), silent(200), count(500, 400), silent(100)];
    assert_eq!(samples, expected.concat());
    let expected = [Caveat::Damaged, silence(300, 200), silence(900, 100)];
    assert_eq!(caveats, expected);

    // Nothing but the last one says how long it is.
    let packets = (0..10).map(|place| (if place == 9 { 0 } else { 100 }, all[place].clone()));
    let clip = Movie::new(1000, [flac_strip(&file, packets)]).clip();
    assert_eq!(of_clip(&clip), (samples, caveats));

    // With more lost than left, there is no new file.
    let bad = |place: usize| {
        if place < 6 {
            vec![0; 50]
        } else {
            frame(&file, 6, 600..700)
        }
    };
    let strip = flac_strip(&file, (0..10).map(|place| (100, bad(place))));
    let refused = refusal(&Movie::new(1000, [strip]).clip());
    assert_eq!(refused, (Some(0), Refusal::TooDamaged));
}

/// A file that ends early still has the sound until then.
#[test]
fn a_cut_short_file_says_so() {
    let Clip(mut bytes) = Movie::new(1000, [pcm_strip(1000)]).clip();
    bytes.truncate(bytes.len() - 1000);
    let (samples, caveats) = of_clip(&Clip(bytes));
    assert_eq!(samples, count(0, 750));
    assert_eq!(caveats, [Caveat::Damaged, Caveat::CutShort { track: 0 }]);

    // Nothing is missing of what is asked for here.
    let Clip(mut bytes) = Movie::new(1000, [pcm_strip(1000)]).clip();
    bytes.truncate(bytes.len() - 1000);
    let folder = Folder::with("clip", &Clip(bytes));
    let source = folder.open("clip");
    let part = source.range(..millis(500)).convert_as(Container::Wav);
    let part = part.expect("it can be done");
    assert_eq!(left(&part), count(0, 500));
    assert_eq!(part.caveats(), [Caveat::Damaged]);

    let blocks = [(0, &[1; 400][..]), (100, &[1; 400])];
    let Clip(mut bytes) = matroska("A_PCM/INT/LIT", &[], (1000.0, 16), &blocks);
    bytes.truncate(bytes.len() - 100);
    let folder = Folder::with("clip", &Clip(bytes));
    let conversion = converted(&folder.open("clip"));
    assert_eq!(written(&conversion).data, [1; 400]);
    assert_eq!(conversion.caveats(), [Caveat::Damaged]);
}

#[test]
fn the_checksum_is_compared_if_everything_plays() {
    let mut file = stereo();
    let mut bytes = Vec::new();
    for sample in count(0, 1000) {
        let sample = i16::try_from(sample).expect("small");
        bytes.extend(sample.to_le_bytes());
        bytes.extend((-sample).to_le_bytes());
    }
    let mut md5 = Md5::new();
    md5.update(&bytes).expect("short");
    file.md5 = md5.finalize().into_bytes();
    let strip = |file: &FlacFile, packets: usize| {
        let packets = frames(file).into_iter().take(packets);
        flac_strip(file, packets.map(|frame| (100, frame)))
    };
    let clip = |file: &FlacFile, packets| Movie::new(1000, [strip(file, packets)]).clip();
    // As many samples as it is of, in another order.
    let edits = [[500, 500, SPEED], [500, 0, SPEED]];
    let turned = Movie::new(1000, [strip(&file, 10).with_edits(&edits)]).clip();
    assert_eq!(of_clip(&turned).1, []);
    assert_eq!(of_clip(&clip(&file, 10)).1, []);
    file.md5[3] ^= 1;
    assert_eq!(of_clip(&clip(&file, 10)).1, [Caveat::OtherSound]);
    // It says nothing about a part, whether that is all the file has or all that was asked for.
    assert_eq!(of_clip(&clip(&file, 9)).1, []);
    let folder = Folder::with("clip", &clip(&file, 10));
    let source = folder.open("clip");
    let part = source.range(..millis(500)).convert_as(Container::Wav);
    assert_eq!(part.expect("it can be done").caveats(), []);
}

#[test]
fn only_one_track_of_sound_can_be_converted() {
    let video = || Strip::video(1000, [100; 10]);
    let mut quiet = pcm_strip(500);
    quiet.is_enabled = false;
    let movie = Movie::new(1000, [video(), pcm_strip(1000), quiet]);
    let folder = Folder::with("clip", &movie.clip());
    let source = folder.open("clip");
    let error = source
        .convert_as(Container::Wav)
        .expect_err("there are two");
    let ErrorKind::SeveralTracks(tracks) = &error.kind else {
        panic!("{error:?}");
    };
    assert_eq!(tracks, &[1, 2]);
    let expected = "it has several tracks of sound, of which a .wav file can only have one: 1, 2";
    assert_eq!(error.kind.to_string(), expected);
    // One that is not played by default is there for whoever asks for it.
    for (index, len, caveats) in [
        (1, 1000, vec![]),
        (2, 500, vec![Caveat::Disabled { track: 2 }]),
    ] {
        let conversion = source.keep([index]).convert_as(Container::Wav);
        let conversion = conversion.expect("it can be done");
        assert_eq!(left(&conversion), count(0, len));
        assert_eq!(conversion.caveats(), caveats);
    }
    let error = source.keep([0]).convert_as(Container::Wav);
    let error = error.expect_err("only pictures");
    assert!(matches!(error.kind, ErrorKind::NoSound), "{error:?}");
    let error = attempt(&Movie::new(1000, [video()]).clip()).expect_err("no sound");
    let is_none = matches!(error.kind, ErrorKind::NoTrackOf(Kind::Audio));
    assert!(is_none, "{error:?}");
}

/// More than is decoded at once, whether it is stored in one piece or not.
#[test]
fn long_sound_is_put_together() {
    let (samples, caveats) = of_clip(&Movie::new(1000, [pcm_strip(30_000)]).clip());
    assert_eq!(samples, count(0, 30_000));
    assert_eq!(caveats, []);
    let quiet = Strip::video(1000, [500; 60]);
    let folder = Folder::with("clip", &Movie::new(1000, [quiet, pcm_strip(30_000)]).clip());
    let sound = folder.open("clip");
    let sound = sound.only(Kind::Audio).convert_as(Container::Wav);
    assert_eq!(left(&sound.expect("it can be done")), count(0, 30_000));
}

/// A packet can end within a sample, which can't be played.
#[test]
fn half_a_sample_is_damage() {
    let clip = matroska("A_PCM/INT/LIT", &[], (1000.0, 16), &[(0, &[1; 403])]);
    let folder = Folder::with("clip", &clip);
    let conversion = converted(&folder.open("clip"));
    assert_eq!(written(&conversion).data, [1; 400]);
    assert_eq!(conversion.caveats(), [Caveat::Damaged]);
}

/// Where each channel belongs is said if it is known.
#[test]
fn speakers_are_as_the_source_says() {
    let mask = |clip: &Clip| {
        let folder = Folder::with("clip", clip);
        let wav = written(&converted(&folder.open("clip")));
        let mask = wav.format.get(20..24)?;
        Some(u32::from_le_bytes(mask.try_into().expect("four bytes")))
    };
    // Four channels without a word about them.
    let clip = matroska("A_PCM/INT/LIT", &[], (1000.0, 24), &[(0, &[1; 600])]);
    assert_eq!(mask(&clip), Some(0x3));
    let clip = clip.patch(&element(&[0x9F], &[2]), &element(&[0x9F], &[4]));
    assert_eq!(mask(&clip), Some(0));

    let file = stereo();
    for (tag, expected) in [
        ("WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x600", Some(0x600)),
        // Three speakers for two channels.
        ("WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x700", None),
        ("TITLE=0x600", None),
    ] {
        let blocks = FlacFile::start(&[(0, file.info()), (COMMENT, comment(&[tag]))]);
        let private = element(&[0x63, 0xA2], &blocks);
        let frame = frame(&file, 0, 0..100);
        let clip = matroska("A_FLAC", &private, (1000.0, 16), &[(0, &frame)]);
        assert_eq!(mask(&clip), expected, "{tag}");
    }
}

/// The clock of a track need not be the rate of its sound, and only what the packets last tells.
#[test]
fn the_rate_is_that_of_the_samples() {
    // The entry says 48 kHz. A hundred samples last 200 ticks of half that.
    let packets = (0..4).map(|_| Sample::new(1, 200, 400)).collect();
    let clip = Movie::new(1000, [Strip::sound(*b"sowt", 96_000, packets)]).clip();
    let folder = Folder::with("clip", &clip);
    let conversion = converted(&folder.open("clip"));
    let sound = conversion.track().setups[0].sound.expect("sound");
    assert_eq!(sound.rate, Some(48_000.0));
    assert_eq!(written(&conversion).data.len(), 1600);
    assert_eq!(conversion.caveats(), []);
}

/// What is not known to the new file is named.
#[test]
fn what_is_left_out_is_said() {
    let caveats = |clip: &Clip| {
        let folder = Folder::with("clip", clip);
        converted(&folder.open("clip")).caveats().to_vec()
    };
    let not_copied = |name: &str| Caveat::NotCopied {
        name: name.into(),
        count: 1,
    };
    let mut movie = Movie::new(1000, [pcm_strip(100)]);
    movie.extra = atom(*b"udta", &[0; 8]);
    let Clip(mut bytes) = movie.clip();
    let at = bytes.len() as u64;
    bytes.extend([0; 3]);
    let trailing = Caveat::Trailing { at };
    assert_eq!(caveats(&Clip(bytes)), [trailing, not_copied("udta")]);

    // More than a thousand names are only counted.
    let names = (0..1003_u16).map(|number| {
        let [high, low] = number.to_be_bytes();
        atom([b'x', b'x', b'a' + high, low], &[])
    });
    movie.extra = names.collect::<Vec<_>>().concat();
    let all = caveats(&movie.clip());
    assert_eq!(all.len(), 1001);
    assert_eq!(all[1000], Caveat::More { count: 3 });

    let Clip(mut bytes) = matroska("A_PCM/INT/LIT", &[], (1000.0, 16), &[(0, &[1; 400])]);
    let at = bytes.len() as u64;
    bytes.extend([0; 20]);
    assert_eq!(caveats(&Clip(bytes)), [Caveat::Trailing { at }]);
    // Tags, and then a cluster that ends too early.
    let audio = [
        element(&[0xB5], &1000_f64.to_be_bytes()),
        element(&[0x62, 0x64], &[16]),
    ];
    let audio = element(&[0xE1], &audio.concat());
    let track = [entry(2, "A_PCM/INT/LIT"), audio].concat();
    let cluster = |size: usize| {
        let block = [&[0x81, 0, 0, 0x80][..], &vec![1; size]].concat();
        let time = element(&[0xE7], &[0]);
        element(
            &[0x1F, 0x43, 0xB6, 0x75],
            &[time, element(&[0xA3], &block)].concat(),
        )
    };
    let tags = element(&[0x12, 0x54, 0xC3, 0x67], &[]);
    let rest = [tags, cluster(200)].concat();
    let clip = matroska_with("matroska", &[track], &rest);
    assert_eq!(caveats(&clip), [not_copied("Tags")]);
}

/// Only the first few pauses are named one by one.
#[test]
fn many_pauses_are_summed_up() {
    let file = stereo();
    let numbers = 0..14;
    let packets =
        numbers.map(|number| (110, frame(&file, number, number * 100..(number + 1) * 100)));
    let folder = Folder::with(
        "clip",
        &Movie::new(1000, [flac_strip(&file, packets)]).clip(),
    );
    let text = converted(&folder.open("clip")).to_string();
    let lines: Vec<_> = text
        .lines()
        .filter(|line| line.starts_with("pause: "))
        .collect();
    assert_eq!(lines.len(), 11, "{text}");
    assert_eq!(lines[10], "pause: 3 more times");
}

/// What it is called is not in the new file, and that is said.
#[test]
fn names_are_not_copied() {
    let names = [
        element(&[0x53, 0x6E], b"Voice"),
        element(&[0x22, 0xB5, 0x9C], b"ger"),
    ];
    let clip = matroska(
        "A_PCM/INT/LIT",
        &names.concat(),
        (1000.0, 16),
        &[(0, &[1; 400])],
    );
    let folder = Folder::with("clip", &clip);
    let text = converted(&folder.open("clip")).to_string();
    assert!(
        text.ends_with("not copied: track name, track language\n"),
        "{text}"
    );
}

#[test]
fn what_can_not_be_converted_is_refused() {
    let movie = |strip: Strip| Movie::new(1000, [strip]).clip();
    let (track, reason) = refusal(&Clip::load("talk.mp4"));
    assert_eq!(track, Some(1));
    assert_eq!(reason.to_string(), "AAC (mp4a) can't be converted yet");
    assert_eq!(refusal(&Clip::load("talk.enc.mp4")).1, Refusal::Encrypted);

    // Slower, and a picture that is held.
    for speed in [SPEED / 2, 0] {
        let strip = pcm_strip(1000).with_edits(&[[500, 0, speed]]);
        assert_eq!(refusal(&movie(strip)), (Some(0), Refusal::Speed));
    }
    // It does not matter where nobody asked for it.
    let strip = pcm_strip(1000).with_edits(&[[500, 0, SPEED], [500, 0, SPEED / 2]]);
    let folder = Folder::with("clip", &movie(strip));
    let source = folder.open("clip");
    let part = source.range(..millis(500)).convert_as(Container::Wav);
    assert_eq!(left(&part.expect("it can be done")), count(0, 500));

    let file = stereo();
    let bare = Strip::sound(*b"fLaC", 1000, vec![Sample::new(0, 100, 40)]);
    let expected = Refusal::Setup("FLAC".into());
    assert_eq!(refusal(&movie(bare)), (Some(0), expected));

    // In another file, too late for the one after it, and with a point.
    let address = [words(&[12]), b"url ".to_vec()].concat();
    let clip = movie(pcm_strip(100));
    let clip = clip.patch(
        &[&address[..], &words(&[1])].concat(),
        &[&address[..], &words(&[0])].concat(),
    );
    assert_eq!(refusal(&clip), (Some(0), Refusal::External));
    let packets = frames(&file).into_iter().map(|frame| (100, frame));
    let late =
        flac_strip(&file, packets).shifted((0..10).map(|place| if place == 4 { 300 } else { 0 }));
    assert_eq!(refusal(&movie(late)), (Some(0), Refusal::OutOfOrder));
    let clip = matroska("A_PCM/FLOAT/IEEE", &[], (1000.0, 32), &[(0, &[0; 400])]);
    let (track, reason) = refusal(&clip);
    assert_eq!(track, Some(0));
    assert_eq!(
        reason.to_string(),
        "PCM (A_PCM/FLOAT/IEEE) can't be converted yet"
    );

    // Frames of another rate, from 0.2 seconds on.
    let mut other = file.clone();
    other.rate = 2000;
    let mut all = frames(&file);
    all[2] = frame(&other, 2, 200..300);
    let strip = flac_strip(&file, all.into_iter().map(|frame| (100, frame)));
    let at = millis(200);
    assert_eq!(refusal(&movie(strip)), (Some(0), Refusal::Changes { at }));
}

/// A few bytes can't stand for hours of work.
#[test]
fn the_same_frame_can_not_be_many() {
    let file = stereo();
    let packets = frames(&file).into_iter().map(|frame| (100, frame));
    let clip = Movie::new(1000, [flac_strip(&file, packets)]).clip();
    let path = [&TABLES[..], &[b"stco"]].concat();
    let clip = clip.rewrite(&path, |table| {
        let first = table[8..12].to_vec();
        for place in table[8..].chunks_mut(4) {
            place.copy_from_slice(&first);
        }
    });
    // The rest of the file is about as large as two of them.
    let (_, reason) = refusal(&Clip(clip.0[..clip.0.len() - 8 * 400].to_vec()));
    assert_eq!(reason, Refusal::TooDamaged);
}

#[test]
fn a_source_that_changes_is_noticed() {
    let folder = Folder::with("clip", &Movie::new(1000, [pcm_strip(1000)]).clip());
    let source = folder.open("clip");
    let conversion = converted(&source);
    let mut bytes = fs::read(folder.path("clip")).expect("read");
    *bytes.last_mut().expect("a byte") ^= 1;
    fs::write(folder.path("clip"), bytes).expect("written");
    let file = fs::File::options()
        .write(true)
        .open(folder.path("clip"))
        .expect("a file");
    file.set_modified(SystemTime::UNIX_EPOCH).expect("its time");
    let error = conversion.write(Vec::new()).expect_err("it changed");
    assert!(matches!(error.kind, ErrorKind::Changed), "{error:?}");
    let error = source.convert_as(Container::Wav).expect_err("it changed");
    assert!(matches!(error.kind, ErrorKind::Changed), "{error:?}");
}

/// What plays when: for each sample of the new file, which one of the source, if any.
struct Model(Vec<Option<u32>>);

impl Model {
    /// The source plays the packets of a hundred samples one after another, each with this much time after it. Edits
    /// have where they start in that, or `EMPTY`, and how long they last.
    fn new(gaps: &[u32], edits: &[(u32, u32)]) -> Self {
        let packets = (0..).step_by(100).zip(gaps);
        let track = packets.flat_map(|(first, &gap)| {
            let nothing = iter::repeat_n(None, gap as usize);
            (first..first + 100).map(Some).chain(nothing)
        });
        let track: Vec<_> = track.collect();
        if edits.is_empty() {
            return Self(track);
        }
        // The file starts when its only track does.
        let edits = edits.iter().skip_while(|(start, _)| *start == EMPTY);
        let played = edits.flat_map(|&(start, length)| {
            let at = move |sample: u32| start.checked_add(sample).filter(|_| start != EMPTY);
            let track = &track;
            (0..length).map(move |sample| *track.get(at(sample)? as usize)?)
        });
        Self(played.collect())
    }

    /// From one sample to another, without the silence after the last that plays. Nothing if that is all silence.
    fn cut(mut self, range: Option<(usize, usize)>) -> Self {
        let end = self.0.iter().rposition(Option::is_some);
        self.0.truncate(end.map_or(0, |last| last + 1));
        if let Some((from, to)) = range {
            self.0.truncate(to);
            self.0.drain(..from.min(self.0.len()));
        }
        if self.0.iter().all(Option::is_none) {
            self.0.clear();
        }
        self
    }

    fn samples(&self) -> Vec<i32> {
        let value = |sample: &Option<u32>| sample.map_or(0, |sample| sample + 1);
        self.0
            .iter()
            .map(|one| i32::try_from(value(one)).expect("small"))
            .collect()
    }

    fn pauses(&self) -> Vec<Caveat> {
        let mut at = 0;
        let mut pauses = Vec::new();
        for run in self.0.chunk_by(|one, next| one.is_some() == next.is_some()) {
            if run[0].is_none() {
                pauses.push(pause(at, run.len() as u64));
            }
            at += run.len() as u64;
        }
        pauses
    }
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever plays when in the source is where it belongs in the new file, to the sample.
    #[test]
    fn every_sample_is_in_its_place(
        gaps in prop::collection::vec(prop_oneof![3 => Just(0_u32), 1 => 1..150_u32], 1..8),
        edits in prop::collection::vec(
            (prop_oneof![3 => 0..900_u32, 1 => Just(EMPTY)], 1..600_u32), 0..5,
        ),
        range in prop::option::of((0..900_usize, 1..900_usize)),
        is_flac in any::<bool>(),
    ) {
        let file = stereo();
        let packets = (0..).zip(&gaps);
        let strip = if is_flac {
            let packets = packets.map(|(number, gap)| {
                (100 + gap, frame(&file, number, number * 100..(number + 1) * 100))
            });
            flac_strip(&file, packets)
        } else {
            let mut strip = pcm_strip(100 * u32::try_from(gaps.len()).expect("few"));
            for (last, gap) in strip.samples.iter_mut().skip(99).step_by(100).zip(&gaps) {
                last.duration += gap;
            }
            strip
        };
        let stored: Vec<_> = edits.iter().map(|&(start, length)| [length, start, SPEED]).collect();
        let clip = Movie::new(1000, [strip.with_edits(&stored)]).clip();
        let folder = Folder::with("clip", &clip);
        let source = folder.open("clip");
        let range = range.map(|(from, len)| (from, from + len));
        let expected = Model::new(&gaps, &edits).cut(range);
        let conversion = match range {
            Some((from, to)) => {
                let part = source.range(millis(from as u64)..millis(to as u64));
                part.convert_as(Container::Wav)
            }
            None => source.convert_as(Container::Wav),
        };
        if expected.0.is_empty() {
            let kind = conversion.expect_err("nothing plays").kind;
            let is_told = matches!(kind, ErrorKind::NothingPlays | ErrorKind::NoFrames);
            prop_assert!(is_told, "{:?}", kind);
            return Ok(());
        }
        let conversion = conversion.expect("something plays");
        prop_assert_eq!(left(&conversion), expected.samples());
        prop_assert_eq!(conversion.caveats(), expected.pauses());
    }

    /// Matroska files have times in milliseconds, and an MP4 file can have any clock. That is no reason for a gap, or
    /// to leave a sample out.
    #[test]
    fn rounded_times_split_nothing(
        rate in 200..=65_535_u32,
        sizes in prop::collection::vec(16..600_u32, 1..12),
        clock in prop::option::of(prop::sample::select(vec![600, 1000, 90_000])),
        is_nearest in any::<bool>(),
        gap in prop::option::of(1..200_u32),
    ) {
        let mut file = stereo();
        file.rate = rate;
        file.samples = 0;
        file.blocks = (16, 600);
        let ticks = clock.unwrap_or(1000);
        let rounded = |at: u32| (at * ticks + if is_nearest { rate / 2 } else { 0 }) / rate;
        let (mut at, mut packets) = (0, Vec::new());
        // A gap that is before the last, and too long for rounding.
        let gap = gap.map_or(0, |gap| gap + 4 * rate.div_ceil(ticks) + 4);
        let last = sizes.len() - 1;
        for (place, &size) in sizes.iter().enumerate() {
            let is_after = place == last && place > 0;
            let time = rounded(at + if is_after { gap } else { 0 });
            packets.push((time, frame(&file, u32::try_from(place).expect("few"), at..at + size)));
            at += size;
        }
        let clip = if clock.is_some() {
            let ends = packets.iter().skip(1).map(|(time, _)| *time);
            // One without a length does not play.
            let end = rounded(at + if last > 0 { gap } else { 0 }).max(1);
            let ends: Vec<_> = ends.chain([end]).collect();
            let packets = iter::zip(ends, packets).map(|(end, (time, frame))| (end - time, frame));
            let mut strip = flac_strip(&file, packets);
            strip.clock = ticks;
            Movie::new(1000, [strip]).clip()
        } else {
            let blocks = packets.iter().map(|(time, frame)| {
                (u16::try_from(*time).expect("small"), &frame[..])
            });
            matroska("A_FLAC", &private(&file), (rate.into(), 16), &blocks.collect::<Vec<_>>())
        };
        let (samples, caveats) = of_clip(&clip);
        if gap == 0 || last == 0 {
            prop_assert_eq!(samples, count(0, at));
            prop_assert_eq!(caveats, []);
            return Ok(());
        }
        let before = at - sizes[last];
        let found = u32::try_from(samples.len()).expect("few") - at;
        prop_assert!(found.abs_diff(gap) <= rate.div_ceil(ticks), "{} for {}", found, gap);
        let expected = [count(0, before), silent(found as usize), count(before, sizes[last])];
        prop_assert_eq!(samples, expected.concat());
        prop_assert!(matches!(caveats[..], [Caveat::Pause { .. }]), "{:?}", caveats);
    }

    /// Whatever is wrong, there is an answer, and what is written is what was promised.
    #[test]
    fn damage_is_never_a_surprise(
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
        len in prop::option::of(any::<prop::sample::Index>()),
        is_flac in any::<bool>(),
        is_matroska in any::<bool>(),
        range in prop::option::of((0..1100_u64, 1..1100_u64)),
    ) {
        let file = stereo();
        let all = frames(&file);
            let raw = [1; 400];
        let blocks = (0..).step_by(100).zip(&all);
        let blocks = blocks.map(|(time, frame)| (time, if is_flac { &frame[..] } else { &raw }));
        let blocks: Vec<_> = blocks.collect();
        let edits = [[100, EMPTY, SPEED], [300, 200, SPEED], [800, 0, SPEED]];
        let Clip(mut bytes) = match (is_matroska, is_flac) {
            (true, true) => matroska("A_FLAC", &private(&file), (1000.0, 16), &blocks),
            (true, false) => matroska("A_PCM/INT/LIT", &[], (1000.0, 16), &blocks),
            (false, true) => {
                let strip = flac_strip(&file, all.iter().map(|frame| (100, frame.clone())));
                Movie::new(1000, [strip.with_edits(&edits)]).clip()
            }
            (false, false) => Movie::new(1000, [pcm_strip(1000).with_edits(&edits)]).clip(),
        };
        for (at, byte) in changes {
            // Half of them where everything but sound is.
            let end = if byte % 2 == 0 { 700 } else { bytes.len() };
            let at = at.index(end);
            bytes[at] = byte;
        }
        if let Some(len) = len {
            bytes.truncate(len.index(bytes.len()));
        }
        let folder = Folder::with("clip", &Clip(bytes));
        let Ok(source) = media::open(folder.path("clip")) else {
            return Ok(());
        };
        let conversion = match range {
            Some((from, len)) => source.range(millis(from)..millis(from + len)).convert_as(Container::Wav),
            None => source.convert_as(Container::Wav),
        };
        // An hour of silence is not worth writing.
        if let Ok(conversion) = conversion && conversion.size() < Some(1 << 24) {
            let mut out = Vec::new();
            conversion.write(&mut out).expect("written");
            prop_assert_eq!(conversion.size(), Some(out.len() as u64));
        }
    }
}

/// In Matroska the length of a frame is only in its header, and in MP4 it can be rounded.
#[test]
fn a_damaged_header_costs_its_own_frame() {
    let file = stereo();
    let expected = |damaged: usize| {
        let mut expected = count(0, 1000);
        expected[damaged * 100..][..100].fill(0);
        let (at, length) = (millis(100 * damaged as u64), millis(100));
        (
            expected,
            vec![Caveat::Damaged, Caveat::Silence { at, length }],
        )
    };
    // Five times as long, half as long, and no header at all.
    let changes: [(usize, &[u8]); 3] = [(5, &[1, 243]), (5, &[0, 49]), (0, &[0])];
    for (at, bytes) in changes {
        for damaged in [0, 3, 9] {
            let mut frames = frames(&file);
            frames[damaged][at..][..bytes.len()].copy_from_slice(bytes);
            let blocks: Vec<_> = (0..).step_by(100).zip(&frames).collect();
            let blocks: Vec<_> = blocks.iter().map(|&(at, frame)| (at, &frame[..])).collect();
            let clip = matroska("A_FLAC", &private(&file), (1000.0, 16), &blocks);
            assert_eq!(of_clip(&clip), expected(damaged), "{bytes:?} in {damaged}");
            let strip = flac_strip(&file, frames.into_iter().map(|frame| (100, frame)));
            let clip = Movie::new(1000, [strip]).clip();
            assert_eq!(of_clip(&clip), expected(damaged), "{bytes:?} in {damaged}");
        }
    }
}

#[test]
fn a_shorter_last_frame_stays_short_if_damaged() {
    let mut file = stereo();
    file.samples = 950;
    let mut frames = frames(&file);
    frames[9] = frame(&file, 9, 900..950);
    // The header, and then what follows it.
    for at in [0, 20] {
        let mut frames = frames.clone();
        frames[9][at] ^= 1;
        let packets = iter::repeat_n(100, 9).chain([50]).zip(frames);
        let clip = Movie::new(1000, [flac_strip(&file, packets)]).clip();
        let expected = [count(0, 900), silent(50)].concat();
        assert_eq!(of_clip(&clip).0, expected, "at {at}");
    }
}

/// Then they are only in the setup of the track.
#[test]
fn frames_need_not_say_their_rate() {
    let mut file = stereo();
    file.is_in_frames = false;
    let frames = frames(&file);
    let blocks: Vec<_> = (0..).step_by(100).zip(&frames).collect();
    let blocks: Vec<_> = blocks.iter().map(|&(at, frame)| (at, &frame[..])).collect();
    let clip = matroska("A_FLAC", &private(&file), (1000.0, 16), &blocks);
    assert_eq!(of_clip(&clip), (count(0, 1000), Vec::new()));
}

/// 1000 samples at 44.1 kHz are 13.6 ticks of the first clock. Those of a damaged frame can still be known: from its
/// header, or as all others have as many.
#[test]
fn damage_moves_nothing_with_a_coarse_clock() {
    let mut file = stereo();
    file.rate = 44_100;
    file.samples = 0;
    file.blocks = (1000, 1000);
    for clock in [600, 1000] {
        // The first byte is part of the header, and the last one of the checksum. If only that is wrong, the header
        // still says it, whatever others have.
        for (is_header, fewest) in [(true, 1000), (false, 1000), (false, 500)] {
            file.blocks = (fewest, 1000);
            let tick = |number: u32| (number * 1000 * clock + 22_050) / 44_100;
            let packets = (0..10).map(|number| {
                let mut frame = frame(&file, number, number * 1000..(number + 1) * 1000);
                if number == 3 {
                    let at = if is_header { 0 } else { frame.len() - 1 };
                    frame[at] ^= 1;
                }
                (tick(number + 1) - tick(number), frame)
            });
            let mut strip = flac_strip(&file, packets);
            strip.clock = clock;
            let (samples, caveats) = of_clip(&Movie::new(1000, [strip]).clip());
            let mut expected = count(0, 10_000);
            expected[3000..4000].fill(0);
            assert!(samples == expected, "clock {clock}, header {is_header}");
            assert_eq!(caveats.len(), 2, "{caveats:?}");
        }
    }
}

/// Frames of FLAC at 44.1 kHz in a Matroska file, whose times are rounded down to milliseconds: what each says of how
/// many samples come before it, and how many it has. Those that are `damaged` don't say either, and those that are
/// `missing` are not in the file. Gives all samples too, with silence for these.
fn numbered(
    file: &FlacFile,
    frames: &[(u32, u32)],
    damaged: &[usize],
    missing: &[usize],
) -> (Clip, Vec<i32>) {
    let (mut at, mut blocks, mut expected) = (0, Vec::new(), Vec::new());
    for (place, &(number, size)) in frames.iter().enumerate() {
        let left = count(at, size);
        let right: Vec<_> = left.iter().map(|sample| -sample).collect();
        let mut frame = file.frame(Number::Sample(number), &[&left, &right]);
        let is_damaged = damaged.contains(&place);
        if is_damaged {
            // The size is not to be believed, as the checksum of the header is wrong.
            frame[2] ^= 0x10;
        }
        let is_missing = missing.contains(&place);
        if !is_missing {
            blocks.push((u16::try_from(at * 1000 / 44_100).expect("small"), frame));
        }
        expected.extend(if is_damaged || is_missing {
            silent(left.len())
        } else {
            left
        });
        at += size;
    }
    let blocks: Vec<_> = blocks.iter().map(|(at, frame)| (*at, &frame[..])).collect();
    let clip = matroska("A_FLAC", &private(file), (44_100.0, 16), &blocks);
    (clip, expected)
}

/// The sound that such files are of.
const fn varying() -> FlacFile {
    let mut file = stereo();
    file.rate = 44_100;
    file.samples = 0;
    file.blocks = (576, 4096);
    file
}

/// Frames of various lengths say where they start, to the sample. That tells how long a damaged one is.
#[test]
fn damage_moves_nothing_if_lengths_differ() {
    let file = varying();
    for sizes in [
        [1000, 1040, 960, 1000, 1060, 1000, 1010, 1000],
        [4096, 1152, 4096, 576, 4096, 1152, 1152, 4096],
        [1152, 576, 1152, 1152, 576, 576, 1152, 1152],
    ] {
        // Part of a longer file counts from the start of that.
        for (damaged, first) in [
            (vec![0], 0),
            (vec![1], 0),
            (vec![2], 0),
            (vec![2], 70_000),
            (vec![4], 0),
            (vec![3, 4], 0),
            (vec![3, 4], 70_000),
            (vec![6], 0),
        ] {
            let mut number = first;
            let frames = sizes.map(|size| {
                number += size;
                (number - size, size)
            });
            let (clip, expected) = numbered(&file, &frames, &damaged, &[]);
            let (samples, caveats) = of_clip(&clip);
            assert!(samples == expected, "{damaged:?} of {sizes:?}, {first}");
            assert!(
                matches!(caveats[..], [Caveat::Damaged, Caveat::Silence { .. }]),
                "{caveats:?}"
            );
        }
    }
}

/// That tells how long a pause is too, and what is missing is not damaged.
#[test]
fn missing_frames_are_a_pause_as_long_as_they_were() {
    let mut file = varying();
    file.blocks = (576, 1100);
    let sizes = [1000, 1040, 960, 1000, 1060, 1000];
    let mut number = 0;
    let frames = sizes.map(|size| {
        number += size;
        (number - size, size)
    });
    let (clip, expected) = numbered(&file, &frames, &[], &[2]);
    let (samples, caveats) = of_clip(&clip);
    assert_eq!(samples, expected);
    assert!(matches!(caveats[..], [Caveat::Pause { .. }]), "{caveats:?}");

    // The damaged one before them is as long as the last that says it.
    let (clip, expected) = numbered(&file, &frames, &[1], &[2, 3]);
    let (samples, caveats) = of_clip(&clip);
    assert_eq!(samples, expected);
    let time = |samples| Span::new(samples, Clock::per_second(44_100)).to_duration();
    let lost = Caveat::Silence {
        at: time(1000),
        length: time(1000),
    };
    let pause = Caveat::Pause {
        at: time(2000),
        length: time(2000),
    };
    assert_eq!(caveats, [Caveat::Damaged, lost, pause]);
}

/// The frame after a short one starts to count again, which is no place for it. Its time is.
#[test]
fn a_count_that_starts_again_moves_nothing() {
    let frames = [(0, 88), (0, 4096), (4096, 576), (4672, 4096)];
    let (clip, expected) = numbered(&varying(), &frames, &[0], &[]);
    let (samples, caveats) = of_clip(&clip);
    // How long the damaged one is, only the times tell, to the millisecond.
    assert!((8768 + 40..=8768 + 88).contains(&samples.len()));
    assert!(samples.ends_with(&expected[88..]));
    assert!(
        matches!(caveats[..], [Caveat::Damaged, Caveat::Silence { .. }]),
        "{caveats:?}"
    );
}

/// Files that were put together of others can start to count again, and some count wrong.
#[test]
fn counts_of_samples_need_not_fit_the_times() {
    let file = varying();
    let sizes = [1000, 1040, 960, 1000, 1060, 1000];
    for numbers in [
        [70_000, 71_000, 72_040, 73_000, 74_000, 75_060],
        [0, 1000, 2040, 0, 1000, 2060],
        [0, 1000, 2040, 13_000, 14_000, 15_060],
        [0, 1010, 2040, 3020, 3980, 5070],
    ] {
        let frames: Vec<_> = iter::zip(numbers, sizes).collect();
        let (clip, expected) = numbered(&file, &frames, &[], &[]);
        assert_eq!(of_clip(&clip), (expected, Vec::new()), "{numbers:?}");
        // Then only the times tell where the sound goes on.
        let (clip, expected) = numbered(&file, &frames, &[2], &[]);
        let (samples, _) = of_clip(&clip);
        let off = samples.len().abs_diff(expected.len());
        assert!(off <= 90, "{off} for {numbers:?}");
        assert!(samples.ends_with(&expected[3000..]), "{numbers:?}");
    }
}

/// An edit of 23 ms plays all 1000 samples, which takes a little less.
#[test]
fn a_range_ends_when_it_is_said_to() {
    let mut file = stereo();
    file.rate = 44_100;
    for length in [22, 23] {
        let strip = flac_strip(&file, frames(&file).into_iter().map(|frame| (100, frame)));
        let strip = strip.with_edits(&[[length, 0, SPEED], [length, 0, SPEED]]);
        let folder = Folder::with("clip", &Movie::new(1000, [strip]).clip());
        let source = folder.open("clip");
        let conversion = source
            .range(..millis(40))
            .convert_as(Container::Wav)
            .expect("it can be done");
        assert_eq!(left(&conversion).len(), 1764, "{length}");
    }
    // The last edit starts 30 samples late, and would end 13 after this.
    let strip = flac_strip(&file, frames(&file).into_iter().map(|frame| (100, frame)));
    let strip = strip.with_edits(&[[22, 0, SPEED], [17, 0, SPEED]]);
    let folder = Folder::with("clip", &Movie::new(1000, [strip]).clip());
    let source = folder.open("clip");
    let part = source.range(..Duration::from_micros(39_400));
    let conversion = part.convert_as(Container::Wav).expect("it can be done");
    assert_eq!(left(&conversion).len(), 1738);
}

/// The second edit starts 14 samples early, and ends as much earlier.
#[test]
fn a_range_changes_nothing_before_its_end() {
    let mut file = stereo();
    file.rate = 44_100;
    let strip = flac_strip(&file, frames(&file).into_iter().map(|frame| (100, frame)));
    let strip = strip.with_edits(&[[23, 0, SPEED], [10, 0, SPEED]]);
    let folder = Folder::with("clip", &Movie::new(1000, [strip]).clip());
    let source = folder.open("clip");
    let whole = left(&converted(&source));
    assert_eq!(whole, [count(0, 1000), count(0, 441)].concat());
    for (to, samples) in [(28, 1235), (32, 1411), (33, 1441), (34, 1441)] {
        let part = source.range(..millis(to)).convert_as(Container::Wav);
        let part = left(&part.expect("it can be done"));
        assert_eq!(part, whole[..samples], "{to}");
    }
}

/// The new file is as long as the range, unless the source ends sooner.
#[test]
fn a_range_can_end_in_a_pause() {
    let file = stereo();
    let frames = frames(&file)
        .into_iter()
        .zip([100, 100, 100, 100, 600, 100]);
    let strip = flac_strip(&file, frames.map(|(frame, lasts)| (lasts, frame)));
    let folder = Folder::with("clip", &Movie::new(1000, [strip]).clip());
    let source = folder.open("clip");
    for (from, to, end, expected, pauses) in [
        (
            400,
            800,
            800,
            [count(400, 100), silent(300)],
            vec![pause(100, 300)],
        ),
        (
            400,
            1000,
            1000,
            [count(400, 100), silent(500)],
            vec![pause(100, 500)],
        ),
        (1050, 1300, 1100, [count(550, 50), silent(0)], vec![]),
    ] {
        let part = source.range(millis(from)..millis(to));
        let conversion = part.convert_as(Container::Wav).expect("it can be done");
        assert_eq!(left(&conversion), expected.concat(), "{from} to {to}");
        assert_eq!(conversion.caveats(), pauses);
        assert_eq!(conversion.range(), Some(&(millis(from)..millis(end))));
    }
}

/// What comes before a range or after it need not be sound of the same kind, nor any that can be decoded.
#[test]
fn only_what_plays_has_to_fit() {
    let file = stereo();
    let mut other = stereo();
    other.rate = 2000;
    let mut first = flac_strip(&file, frames(&file).into_iter().map(|frame| (100, frame)));
    first.samples[9].duration = 1100;
    let second = flac_strip(&other, frames(&other).into_iter().map(|frame| (50, frame)));
    let strip = first.followed_by(second);
    // The first edit only has some of the pause.
    let edits = [[300, 1200, SPEED], [500, 2000, SPEED]];
    let clip = Movie::new(1000, [strip.clone().with_edits(&edits)]).clip();
    let expected = [silent(600), count(0, 1000)].concat();
    assert_eq!(of_clip(&clip), (expected, vec![pause(0, 300)]));
    // What comes after the pause does not play at all here.
    let edits = [[300, 1200, SPEED], [500, 0, SPEED]];
    let clip = Movie::new(1000, [strip.clone().with_edits(&edits)]).clip();
    let expected = [silent(300), count(0, 500)].concat();
    assert_eq!(of_clip(&clip), (expected, vec![pause(0, 300)]));

    let clip = Movie::new(1000, [strip]).clip();
    let folder = Folder::with("clip", &clip);
    let source = folder.open("clip");
    let conversion = source
        .range(millis(2000)..millis(2500))
        .convert_as(Container::Wav)
        .expect("it can be done");
    assert_eq!(left(&conversion), count(0, 1000));
    // Neither does one that is over, although nothing else plays until 2000 ms.
    for from in [1000, 1100, 1999] {
        let conversion = source
            .range(millis(from)..millis(2500))
            .convert_as(Container::Wav)
            .expect("it can be done");
        let paused = silent(usize::try_from(2000 - from).expect("small") * 2);
        assert_eq!(left(&conversion), [paused, count(0, 1000)].concat());
        assert_eq!(conversion.caveats(), [pause(0, 2000 - from)]);
    }
    let error = source.range(millis(999)..millis(2500));
    let error = error.convert_as(Container::Wav).expect_err("it changes");
    let at = millis(1001);
    assert_eq!(
        format!("{:?}", error.kind),
        format!(
            "{:?}",
            ErrorKind::Refused {
                track: Some(0),
                reason: Refusal::Changes { at }
            }
        )
    );

    // One that lasts no time is over when the next starts.
    let mut packets = frames(&file);
    packets.truncate(1);
    let first = flac_strip(&file, packets.into_iter().map(|frame| (0, frame)));
    let second = flac_strip(&other, frames(&other).into_iter().map(|frame| (50, frame)));
    let (samples, caveats) = of_clip(&Movie::new(1000, [first.followed_by(second)]).clip());
    assert_eq!((samples, caveats), (count(0, 1000), Vec::new()));

    let second = Strip::sound(*b"mp4a", 1000, vec![Sample::new(0, 100, 40)]);
    let clip = Movie::new(1000, [pcm_strip(1000).followed_by(second)]).clip();
    let folder = Folder::with("clip", &clip);
    let source = folder.open("clip");
    let conversion = source
        .range(..millis(500))
        .convert_as(Container::Wav)
        .expect("it can be done");
    assert_eq!(left(&conversion), count(0, 500));
    let error = source.convert_as(Container::Wav).expect_err("one can't be");
    let expected = "Refused { track: Some(0), reason: Undecoded(\"mp4a\") }";
    assert_eq!(format!("{:?}", error.kind), expected);
}

/// Edits can play a sample each of a long frame, which has to be decoded for all of them.
#[test]
fn a_frame_is_not_decoded_for_every_edit() {
    let mut file = stereo();
    file.rate = 48_000;
    file.samples = 0;
    let samples = vec![1; 60_000];
    let negative = vec![-1; 60_000];
    let frame = |number| file.frame(Number::Frame(number), &[&samples, &negative]);
    let clip = |edits: Vec<[u32; 3]>| {
        let packets = [0, 1].map(|number| (60_000, frame(number)));
        let strip = flac_strip(&file, packets).with_edits(&edits);
        Movie::new(48_000, [strip]).clip()
    };
    let edits = 10_000;
    let (samples, caveats) = of_clip(&clip(vec![[1, 100, SPEED]; edits]));
    assert_eq!(samples, vec![1; edits]);
    assert_eq!(caveats, []);
    // Two that take turns are too much work for what comes of it: 360 million samples of both channels.
    let turns = [[1, 100, SPEED], [1, 60_100, SPEED]];
    assert_eq!(
        refusal(&clip(turns.repeat(1500))),
        (Some(0), Refusal::TooManyFrames)
    );
    let (samples, _) = of_clip(&clip(turns.repeat(50)));
    assert_eq!(samples, [1; 100]);
}

/// Each edit plays a sample more than it says, and in the end that is more than can be counted.
#[test]
fn times_past_the_last_are_refused() {
    let mut file = stereo();
    file.rate = 1500;
    let packets = frames(&file).into_iter().map(|frame| (100, frame));
    // These take as many bytes as the list below, so that all samples stay where they are.
    let strip = flac_strip(&file, packets).with_edits(&vec![[1, 0, SPEED]; 1840]);
    // The new file starts where the pictures do.
    let clip = Movie::new(1000, [strip, Strip::video(1000, [100; 10])]).clip();
    // 666 ms are 999 samples.
    let count = 1100;
    let start = i64::MAX.unsigned_abs() - 1050;
    let before = (start - count * 999 - 3) / 3 * 2;
    let mut edits = vec![(before, u64::MAX)];
    edits.extend(vec![(666, 0); 1100]);
    edits.extend([(2, 0); 3]);
    let clip = clip.rewrite(&[b"moov", b"trak", b"edts", b"elst"], |list| {
        *list = words(&[1 << 24, u32::try_from(edits.len()).expect("few")]);
        assert_eq!(1840 * 12, edits.len() * 20);
        for (length, start) in &edits {
            list.extend(length.to_be_bytes());
            list.extend(start.to_be_bytes());
            list.extend(words(&[SPEED]));
        }
    });
    let error = attempt(&clip).expect_err("it can't be done");
    assert!(matches!(error.kind, ErrorKind::TimeRange), "{error:?}");
}

#[test]
fn a_range_does_not_need_the_first_frame() {
    let file = stereo();
    let mut frames = frames(&file);
    frames[0][0] = 0;
    let blocks: Vec<_> = (0..).step_by(100).zip(&frames).collect();
    let blocks: Vec<_> = blocks.iter().map(|&(at, frame)| (at, &frame[..])).collect();
    let clip = matroska("A_FLAC", &private(&file), (1000.0, 16), &blocks);
    let folder = Folder::with("clip", &clip);
    let part = folder.open("clip");
    let part = part.range(millis(500)..millis(900));
    let conversion = part.convert_as(Container::Wav).expect("it can be done");
    assert_eq!(left(&conversion), count(500, 400));
    assert_eq!(conversion.caveats(), []);
}

/// WAV files count whole samples in a second.
#[test]
fn a_rate_with_a_fraction_is_refused() {
    let clip = matroska("A_PCM/INT/LIT", &[], (47_952.048, 16), &[(0, &[1; 400])]);
    let expected = Refusal::from(media::media_wav::WriteError::Format("rate"));
    assert_eq!(refusal(&clip), (Some(0), expected));
}
