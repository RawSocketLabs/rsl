//! Makes WAV files of sound that is stored as Opus. What libopus decodes of the same packets says which samples are
//! right.

use std::fs;
use std::ops::Range;
use std::time::Duration;

use media::{Caveat, Container, Conversion, ErrorKind, Refusal};
use media_opus::Packet;
use proptest::prelude::*;
use proptest::sample::Index;

use crate::clip::{Clip, atom, element, entry, matroska_with};
use crate::movie::{Movie, Sample, Strip};
use crate::plan::Folder;
use crate::to_wav::{converted, written};

/// Normal speed.
const SPEED: u32 = 0x1_0000;

/// How many samples come out of the decoder before those that are to be heard.
pub(crate) const SKIP: usize = 312;

/// By how much a sample can be off, as the last digits of the numbers before it is rounded are not the same everywhere.
pub(crate) const ROUNDING: i32 = 1;

/// By how much one can be off that follows on frames without sound. What the decoder makes up for those depends on such
/// digits.
const MADE_UP: i32 = 40;

/// Packets, and what libopus decodes of them.
pub(crate) struct Sound {
    head: Head,
    pub(crate) packets: Vec<Vec<u8>>,

    /// The samples of all channels in turn, with those at the start that nobody is to hear.
    samples: Vec<i32>,
}

/// What the header of the sound says.
#[derive(Clone)]
struct Head {
    channels: u8,
    skip: u16,

    /// In steps of a 256th of a decibel.
    gain: i16,

    /// What follows if there are more than two channels.
    table: Vec<u8>,
}

impl Head {
    const fn stereo() -> Self {
        Self {
            channels: 2,
            skip: 312,
            gain: 0,
            table: Vec::new(),
        }
    }

    /// That of the clip with six channels.
    fn surround() -> Self {
        Self {
            channels: 6,
            table: vec![1, 4, 2, 0, 4, 1, 2, 3, 5],
            ..Self::stereo()
        }
    }

    /// As it is in a Matroska file.
    fn little(&self) -> Vec<u8> {
        let (skip, gain) = (self.skip.to_le_bytes(), self.gain.to_le_bytes());
        let rate = 48_000_u32.to_le_bytes();
        let mut head = [b"OpusHead\x01", &[self.channels][..], &skip, &rate, &gain].concat();
        head.extend(if self.table.is_empty() {
            &[0]
        } else {
            &self.table[..]
        });
        head
    }

    /// As it is in an MP4 file.
    fn big(&self) -> Vec<u8> {
        let (skip, gain) = (self.skip.to_be_bytes(), self.gain.to_be_bytes());
        let rate = 48_000_u32.to_be_bytes();
        let mut head = [&[0, self.channels][..], &skip, &rate, &gain].concat();
        head.extend(if self.table.is_empty() {
            &[0]
        } else {
            &self.table[..]
        });
        atom(*b"dOps", &head)
    }
}

impl Sound {
    /// One of the test clips of the decoder.
    pub(crate) fn load(name: &str) -> Self {
        let read = |end: &str| {
            let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../codecs/opus/tests/clips");
            fs::read(format!("{folder}/{name}.{end}")).expect("clip")
        };
        let bytes = read("bit");
        let mut rest = &bytes[..];
        let mut packets = Vec::new();
        while let Some((size, after)) = rest.split_first_chunk() {
            // The number after the size says what state the decoder is in then.
            let (packet, after) = after[4..].split_at(u32::from_be_bytes(*size) as usize);
            packets.push(packet.to_vec());
            rest = after;
        }
        let samples = read("pcm");
        let (samples, []) = samples.as_chunks() else {
            panic!("half a sample");
        };
        let samples = samples.iter().map(|sample| i16::from_le_bytes(*sample));
        Self {
            head: Head::stereo(),
            packets,
            samples: samples.map(i32::from).collect(),
        }
    }

    /// So many times the same in a row, without what libopus makes of that.
    fn repeated(mut self, times: usize) -> Self {
        self.packets = vec![self.packets; times].concat();
        self.samples.clear();
        self
    }

    /// How long each packet is.
    pub(crate) fn lengths(&self) -> Vec<u32> {
        let lengths = self.packets.iter().map(|packet| Packet::samples_of(packet));
        lengths.map(|length| length.expect("a packet")).collect()
    }

    /// How many samples each channel has.
    pub(crate) fn len(&self) -> usize {
        self.samples.len() / usize::from(self.head.channels)
    }

    /// Those samples of every channel.
    pub(crate) fn part(&self, range: Range<usize>) -> &[i32] {
        let channels = usize::from(self.head.channels);
        &self.samples[range.start * channels..range.end * channels]
    }

    /// Its header as Matroska and Ogg files have it.
    pub(crate) fn header(&self) -> Vec<u8> {
        self.head.little()
    }

    /// The track of an MP4 file, whose clock counts samples.
    pub(crate) fn strip(&self) -> Strip {
        let samples = self.packets.iter().zip(self.lengths());
        let samples = samples.map(|(packet, duration)| Sample {
            body: packet.clone(),
            ..Sample::new(0, duration, 4)
        });
        let strip = Strip::sound(*b"Opus", 48_000, samples.collect());
        strip.with_codec(*b"Opus", &self.head.big())
    }

    /// An MP4 file of this track with these edits: how long each is, and where it starts.
    fn edited(&self, edits: &[(usize, usize)]) -> Clip {
        let small = |number: usize| u32::try_from(number).expect("small");
        let edits = edits.iter();
        let edits = edits.map(|&(length, start)| [small(length), small(start), SPEED]);
        let strip = self.strip().with_edits(&edits.collect::<Vec<_>>());
        Movie::new(48_000, [strip]).clip()
    }

    /// An MP4 file that plays all that is to be heard.
    fn mp4(&self) -> Clip {
        let skip = usize::from(self.head.skip);
        self.edited(&[(self.len() - skip, skip)])
    }

    /// A Matroska file of it, which leaves out this many samples in the end.
    fn matroska(&self, padding: u32) -> Clip {
        let nanoseconds = |samples: u32| u64::from(samples) * 1_000_000 / 48;
        let audio = [
            element(&[0xB5], &48_000_f64.to_be_bytes()),
            element(&[0x9F], &[self.head.channels]),
        ];
        let delay = nanoseconds(self.head.skip.into()).to_be_bytes();
        let track = [
            entry(2, "A_OPUS"),
            element(&[0x63, 0xA2], &self.head.little()),
            element(&[0x56, 0xAA], &delay),
            element(&[0x56, 0xBB], &80_000_000_u32.to_be_bytes()),
            element(&[0xE1], &audio.concat()),
        ];
        let mut start = 0;
        let mut clusters = Vec::new();
        for (place, (packet, length)) in self.packets.iter().zip(self.lengths()).enumerate() {
            let time = u16::try_from((start + 24) / 48).expect("short");
            let time = element(&[0xE7], &time.to_be_bytes());
            let block = [&[0x81, 0, 0, 0], &packet[..]].concat();
            let mut group = element(&[0xA1], &block);
            if place + 1 == self.packets.len() && padding > 0 {
                let padding = nanoseconds(padding).to_be_bytes();
                group.extend(element(&[0x75, 0xA2], &padding));
            }
            let group = element(&[0xA0], &group);
            clusters.extend(element(&[0x1F, 0x43, 0xB6, 0x75], &[time, group].concat()));
            start += length;
        }
        matroska_with("webm", &[track.concat()], &clusters)
    }
}

/// The samples of all channels in turn, of a new file that has as many as this.
#[track_caller]
fn samples(conversion: &Conversion<Container>, channels: u8) -> Vec<i32> {
    let wav = written(conversion);
    assert_eq!(wav.format[2..8], [channels, 0, 0x80, 0xBB, 0, 0]);
    assert_eq!(wav.format[14], 16, "bits of a sample");
    let (samples, []) = wav.data.as_chunks() else {
        panic!("half a sample");
    };
    let samples = samples.iter().map(|sample| i16::from_le_bytes(*sample));
    samples.map(i32::from).collect()
}

/// The samples of a stereo file, and what is said about them.
#[track_caller]
pub(crate) fn of_clip(clip: &Clip) -> (Vec<i32>, Vec<Caveat>) {
    let folder = Folder::with("clip", clip);
    let conversion = converted(&folder.open("clip"));
    (samples(&conversion, 2), conversion.caveats().to_vec())
}

/// Compares samples, none of which may be off by more than `most`.
#[track_caller]
pub(crate) fn same(samples: &[i32], expected: &[i32], most: i32) {
    assert_eq!(samples.len(), expected.len(), "how many there are");
    let off = samples.iter().zip(expected).map(|(a, b)| a.abs_diff(*b));
    let (off, at) = off.zip(0..).max().expect("some samples");
    assert!(
        off <= most.unsigned_abs(),
        "the one at {at} is off by {off}"
    );
}

/// How long so many samples are.
pub(crate) fn time(samples: usize) -> Duration {
    Duration::from_nanos(samples as u64 * 1_000_000_000 / 48_000)
}

#[test]
fn sound_is_what_libopus_decodes() {
    for name in ["mixed", "speech", "random", "random-speech"] {
        let sound = Sound::load(name);
        let expected = sound.part(SKIP..sound.len());
        for clip in [sound.mp4(), sound.matroska(0)] {
            let (samples, caveats) = of_clip(&clip);
            same(&samples, expected, ROUNDING);
            assert_eq!(caveats, [], "{name}");
            // If they were cut off and not rounded, that would be half of them.
            let off = samples.iter().zip(expected).filter(|(a, b)| a != b);
            let off = off.count();
            assert!(
                off * 50 < samples.len(),
                "{off} of {} in {name}",
                samples.len()
            );
        }
    }
}

/// Encoders have whole frames only, and say what of the last one was not there before.
#[test]
fn what_was_added_to_the_end_is_left_out() {
    let sound = Sound::load("speech");
    let end = sound.len() - 100;
    let expected = sound.part(SKIP..end);
    let (samples, _) = of_clip(&sound.matroska(100));
    same(&samples, expected, ROUNDING);

    // MP4 files say it with an edit, or with how long the last packet lasts. Many have both.
    let mut strip = sound.strip();
    strip.samples.last_mut().expect("a packet").duration -= 100;
    let small = |number: usize| u32::try_from(number).expect("small");
    let edits = [[small(end - SKIP), small(SKIP), SPEED]];
    for strip in [
        sound.strip().with_edits(&edits),
        strip.clone(),
        strip.with_edits(&edits),
    ] {
        let (samples, caveats) = of_clip(&Movie::new(48_000, [strip]).clip());
        same(&samples, expected, ROUNDING);
        assert_eq!(caveats, []);
    }
}

/// The setup says how much comes out of the decoder before the sound. Not every program that writes MP4 files has an
/// edit for that.
#[test]
fn the_start_is_left_out_without_an_edit() {
    let sound = Sound::load("speech");
    let expected = |start: usize| sound.part(start..sound.len());
    let (samples, caveats) = of_clip(&Movie::new(48_000, [sound.strip()]).clip());
    same(&samples, expected(SKIP), ROUNDING);
    assert_eq!(caveats, []);

    // An edit that leaves out too little, or more than that.
    let (samples, _) = of_clip(&sound.edited(&[(sound.len() - 100, 100)]));
    same(&samples, expected(SKIP), ROUNDING);
    let (samples, _) = of_clip(&sound.edited(&[(sound.len() - 1000, 1000)]));
    same(&samples, expected(1000), ROUNDING);

    // What follows such an edit stays where it was.
    let (samples, _) = of_clip(&sound.edited(&[(5000, 0), (5000, 5000)]));
    same(&samples, sound.part(SKIP..10_000), ROUNDING);
}

/// Only the last packet says with how long it lasts where the sound ends. Others are just wrong.
#[test]
fn a_packet_in_the_middle_is_not_cut_short() {
    let sound = Sound::load("speech");
    let mut strip = sound.strip();
    strip.samples[3].duration -= 100;
    let (samples, caveats) = of_clip(&Movie::new(48_000, [strip]).clip());
    // The next one starts within it.
    let [
        Caveat::Overlaps {
            count: 1, longest, ..
        },
    ] = caveats[..]
    else {
        panic!("{caveats:?}");
    };
    assert_eq!(longest, time(100));
    let end: u32 = sound.lengths()[..4].iter().sum();
    let end = end as usize;
    same(
        &samples[..(end - SKIP) * 2],
        sound.part(SKIP..end),
        ROUNDING,
    );
    same(
        &samples[(end - SKIP) * 2..],
        sound.part(end + 100..sound.len()),
        ROUNDING,
    );
}

/// Times in milliseconds are rounded, so they say nothing about the last few samples.
#[test]
fn a_coarse_clock_does_not_cut_the_end() {
    let sound = Sound::load("speech");
    let mut strip = sound.strip();
    strip.clock = 1000;
    for sample in &mut strip.samples {
        assert_eq!(sample.duration % 48, 0, "a whole number of them");
        sample.duration /= 48;
    }
    strip.samples.last_mut().expect("a packet").duration -= 1;
    let (samples, caveats) = of_clip(&Movie::new(1000, [strip]).clip());
    // What to leave out at the start is 6.5 ms, and 7 are.
    same(&samples, sound.part(7 * 48..sound.len()), ROUNDING);
    assert_eq!(caveats, []);
}

/// Packets that are the same can have their bytes only once in the file. The decoder still has to go through each.
#[test]
fn packets_can_share_their_bytes() {
    for name in ["mixed", "speech"] {
        let mut sound = Sound::load(name);
        let place = sound.packets.len() / 2;
        sound.packets[place + 1] = sound.packets[place].clone();
        let Clip(apart) = sound.mp4();
        let mut shared = apart.clone();
        let table = shared.windows(4).position(|name| name == b"stco");
        let table = table.expect("it is there") + 12;
        let row = table + 4 * place..table + 4 * (place + 1);
        shared.copy_within(row.clone(), row.end);
        assert_ne!(shared, apart);
        let (expected, _) = of_clip(&Clip(apart));
        let (samples, caveats) = of_clip(&Clip(shared));
        same(&samples, &expected, 0);
        assert_eq!(caveats, []);
    }
}

/// Silence at this sample, for that many.
pub(crate) fn pause(at: u64, length: u64) -> Caveat {
    let time = |samples| Duration::from_nanos((samples * 1_000_000_000 + 24_000) / 48_000);
    Caveat::Pause {
        at: time(at),
        length: time(length),
    }
}

/// `FFmpeg` writes such an edit for sound that starts later than the pictures.
#[test]
fn the_sound_stays_with_the_pictures_if_its_start_is_left_out() {
    let sound = Sound::load("speech");
    let len = u32::try_from(sound.len()).expect("small");
    let late = [[4800, u32::MAX, SPEED], [len, 0, SPEED]];
    for (edits, wait) in [(&late[..], 4800 + SKIP), (&[], SKIP)] {
        let pictures = Strip::video(48_000, [1920; 25]);
        let strip = sound.strip().with_edits(edits);
        let (samples, caveats) = of_clip(&Movie::new(48_000, [pictures, strip]).clip());
        assert!(
            samples[..wait * 2].iter().all(|&sample| sample == 0),
            "{wait}"
        );
        same(
            &samples[wait * 2..],
            sound.part(SKIP..sound.len()),
            ROUNDING,
        );
        assert!(caveats.contains(&pause(0, wait as u64)), "{caveats:?}");
    }

    // Without pictures there is nothing to wait for.
    let (samples, caveats) = of_clip(&Movie::new(48_000, [sound.strip().with_edits(&late)]).clip());
    same(&samples, sound.part(SKIP..sound.len()), ROUNDING);
    assert_eq!(caveats, []);
}

/// The sound of a packet depends on those before it, so many of them are decoded for the first that is heard.
#[test]
fn a_part_is_like_that_of_the_whole() {
    // Two seconds and more.
    let sound = Sound::load("mixed").repeated(8);
    let folder = Folder::with("clip", &sound.matroska(0));
    let source = folder.open("clip");
    let whole = samples(&converted(&source), 2);
    for (from, to) in [(100, 200), (900, 1200), (1500, 1600), (2000, 2300)] {
        let range = Duration::from_millis(from)..Duration::from_millis(to);
        let part = source.range(range).convert_as(Container::Wav);
        let part = samples(&part.expect("it can be done"), 2);
        let at = |time: u64| usize::try_from(time * 96).expect("small");
        // Close to the start, all is decoded from there on.
        let most = if from < 1000 { 0 } else { ROUNDING };
        same(&part, &whole[at(from)..at(to)], most);
    }
}

#[test]
fn edits_play_parts_in_any_order() {
    let sound = Sound::load("mixed").repeated(8);
    let (whole, _) = of_clip(&sound.edited(&[(110_000, 312)]));
    let part = |start: usize, length: usize| &whole[(start - 312) * 2..][..length * 2];
    // Back to the start and to where that is far away, on with what follows, and ahead by a little and by a lot.
    let edits = [
        (1000, 60_000),
        (2000, 500),
        (1000, 2500),
        (3000, 4000),
        (500, 105_000),
        (1000, 70_000),
    ];
    let (samples, caveats) = of_clip(&sound.edited(&edits));
    assert_eq!(caveats, []);
    let expected = edits.map(|(length, start)| part(start, length));
    same(&samples, &expected.concat(), ROUNDING);

    // The same packet again and again.
    let (samples, _) = of_clip(&sound.edited(&[(50, 60_000); 40]));
    same(&samples, &part(60_000, 50).repeat(40), ROUNDING);
}

#[test]
fn damaged_packets_are_silent() {
    let mut sound = Sound::load("speech");
    // Four frames of different sizes, but there is no size.
    let lost = 6;
    let length = 2880;
    let before: u32 = sound.lengths()[..lost].iter().sum();
    let start = before as usize - SKIP;
    let first = sound.packets[lost][0] | 3;
    let clip = |packet: Vec<u8>| {
        let mut strip = sound.strip();
        strip.samples[lost].body = packet;
        let edit = [sound.len() - SKIP, SKIP].map(|number| u32::try_from(number).expect("small"));
        Movie::new(48_000, [strip.with_edits(&[[edit[0], edit[1], SPEED]])]).clip()
    };
    for packet in [vec![], vec![first], vec![first, 0x84]] {
        let (samples, caveats) = of_clip(&clip(packet));
        let silence = Caveat::Silence {
            at: time(start),
            length: time(length),
        };
        assert_eq!(caveats, [Caveat::Damaged, silence]);
        assert_eq!(samples.len(), (sound.len() - SKIP) * 2);
        same(
            &samples[..start * 2],
            sound.part(SKIP..SKIP + start),
            ROUNDING,
        );
        let end = start + length;
        assert!(
            samples[start * 2..end * 2]
                .iter()
                .all(|&sample| sample == 0)
        );
        assert!(samples[end * 2..].iter().any(|&sample| sample != 0));
    }

    // If most of it can't be decoded, there is no new file.
    for packet in &mut sound.packets[2..] {
        packet[0] |= 3;
        packet.truncate(1);
    }
    let mut strip = Sound::load("speech").strip();
    for (sample, packet) in strip.samples.iter_mut().zip(&sound.packets) {
        sample.body.clone_from(packet);
    }
    let refused = refusal(&Movie::new(48_000, [strip.clone()]).clip());
    assert_eq!(refused, Refusal::TooDamaged);

    // Nor if there isn't even a byte of it.
    for sample in &mut strip.samples[2..] {
        sample.body.clear();
    }
    let refused = refusal(&Movie::new(48_000, [strip]).clip());
    assert_eq!(refused, Refusal::TooDamaged);
}

/// What can't be decoded does not tell the decoder anything, so more is decoded before it.
#[test]
fn lost_packets_do_not_count_as_a_start() {
    let sound = Sound::load("mixed").repeated(8);
    let mut strip = sound.strip();
    // Nearly a second, and then the sound that is asked for.
    let lengths = sound.lengths();
    let start = |place: usize| lengths[..place].iter().sum::<u32>();
    let end = strip.samples.len() * 3 / 4;
    let first = (0..end).rfind(|&first| start(end) - start(first) >= 46_000);
    for sample in &mut strip.samples[first.expect("it is long enough")..end] {
        sample.body = vec![sample.body[0] | 3];
    }
    let len = lengths.iter().sum::<u32>();
    let all = strip.clone().with_edits(&[[len - 312, 312, SPEED]]);
    let (all, _) = of_clip(&Movie::new(48_000, [all]).clip());
    let part = strip.with_edits(&[[2000, start(end), SPEED]]);
    let (part, _) = of_clip(&Movie::new(48_000, [part]).clip());
    let at = (start(end) as usize - SKIP) * 2;
    same(&part, &all[at..at + 4000], ROUNDING);
}

/// What the decoder makes of damage is not to be heard, whatever comes before and after it.
#[test]
fn a_damaged_frame_is_silent_among_loud_ones() {
    // Found by trying random ones: a shape in it has a number that is larger than the last that stands for any.
    const DAMAGED: [u8; 11] = [
        0xE0, 0x51, 0xC3, 0xB9, 0xA6, 0x68, 0x9D, 0x8A, 0x0B, 0x36, 0xFA,
    ];
    let mut sound = Sound::load("mixed");
    let place = sound.packets.len() / 2;
    let start: u32 = sound.lengths()[..place].iter().sum();
    sound.packets.insert(place, DAMAGED.to_vec());
    let (samples, caveats) = of_clip(&Movie::new(48_000, [sound.strip()]).clip());
    let start = start as usize - SKIP;
    let silence = Caveat::Silence {
        at: time(start),
        length: time(120),
    };
    // What follows depends on what was damaged, and can be too loud.
    assert_eq!(caveats[..2], [Caveat::Damaged, silence]);
    let is_quiet = |range: Range<usize>| samples[range].iter().all(|&sample| sample == 0);
    assert!(is_quiet(start * 2..(start + 120) * 2));
    assert!(!is_quiet(start * 2 - 20..start * 2));
    assert!(!is_quiet((start + 120) * 2..(start + 130) * 2));
}

/// Why it can't be done.
#[track_caller]
fn refusal(clip: &Clip) -> Refusal {
    let folder = Folder::with("clip", clip);
    let error = folder.open("clip").convert_as(Container::Wav);
    match error.expect_err("it can't be done").kind {
        ErrorKind::Refused { reason, .. } => reason,
        kind => panic!("not refused: {kind:?}"),
    }
}

/// An encoder leaves out frames when it is quiet, and the decoder has to make something up.
#[test]
fn frames_without_sound_are_named() {
    let sound = Sound::load("gaps");
    let (samples, caveats) = of_clip(&sound.mp4());
    same(&samples, sound.part(SKIP..sound.len()), MADE_UP);
    // A frame of one byte has none either.
    let empty = sound.packets.iter().zip(sound.lengths());
    let empty = empty.filter(|(packet, _)| packet.len() < 3);
    let length: u32 = empty.map(|(_, length)| length).sum();
    let concealed = Caveat::Concealed {
        track: 0,
        length: time(length as usize),
    };
    let text = "made up: 0:00.400 in track 0, where frames have no sound in them and the decoder goes on from what \
                was before";
    assert_eq!(concealed.to_string(), text);
    assert_eq!(caveats, [concealed]);

    // Only what plays of it counts.
    let place = sound.packets.iter().position(|packet| packet.len() < 3);
    let before = &sound.lengths()[..place.expect("there is one")];
    let start = before.iter().sum::<u32>() as usize;
    let (_, caveats) = of_clip(&sound.edited(&[(100, start + 50)]));
    let length = time(100);
    assert_eq!(caveats, [Caveat::Concealed { track: 0, length }]);
}

#[test]
fn sound_that_is_too_loud_is_named() {
    let mut sound = Sound::load("mixed");
    // Ten times as loud.
    sound.head.gain = 20 * 256;
    let (samples, caveats) = of_clip(&sound.mp4());
    let expected = sound.part(SKIP..sound.len()).iter();
    let expected: Vec<_> = expected
        .map(|sample| (sample * 10).clamp(-32_768, 32_767))
        .collect();
    // Half of a step before it is made louder, and what the numbers can be off besides.
    same(&samples, &expected, 6);
    let loudest = samples
        .iter()
        .filter(|&&sample| sample == 32_767 || sample == -32_768);
    let loudest = loudest.count() as u64;
    let [clipped @ Caveat::Clipped { track: 0, count }] = &caveats[..] else {
        panic!("{caveats:?}");
    };
    assert!(
        (loudest - 3..=loudest).contains(count),
        "{count} of {loudest}"
    );
    let text = format!(
        "too loud: {count} samples in track 0 are louder than the new file has numbers for, and are as loud as can be"
    );
    assert_eq!(clipped.to_string(), text);
}

/// Opus has the channels in another order than WAV files.
#[test]
fn channels_are_in_the_order_of_the_new_file() {
    let mut sound = Sound::load("surround");
    sound.head = Head::surround();
    // Left, center, right, left and right behind, and low frequencies.
    let order = [0, 2, 1, 5, 3, 4];
    let frames = sound.part(SKIP..sound.len()).chunks(6);
    let expected: Vec<_> = frames.flat_map(|frame| order.map(|at| frame[at])).collect();
    for clip in [sound.mp4(), sound.matroska(0)] {
        let folder = Folder::with("clip", &clip);
        let conversion = converted(&folder.open("clip"));
        assert_eq!(conversion.caveats(), []);
        same(&samples(&conversion, 6), &expected, ROUNDING);
        // Front left, right and center, low frequencies, back left and right.
        assert_eq!(written(&conversion).format[20..24], [0x3F, 0, 0, 0]);
    }
}

/// Whatever the number of channels, each comes from the speaker that it was made for.
#[test]
fn every_channel_goes_to_its_speaker() {
    // Which bit of a WAV file's mask stands for the speaker of each channel, in the order of RFC 7845 section 5.1.1.2.
    let layouts: [&[u8]; 8] = [
        &[2],
        &[0, 1],
        &[0, 2, 1],
        &[0, 1, 4, 5],
        &[0, 2, 1, 4, 5],
        &[0, 2, 1, 4, 5, 3],
        &[0, 2, 1, 9, 10, 8, 3],
        &[0, 2, 1, 9, 10, 4, 5, 3],
    ];
    let mut sound = Sound::load("mixed");
    sound.packets.truncate(3);
    for (channels, speakers) in (1..).zip(layouts) {
        let mask: u32 = speakers.iter().map(|&bit| 1 << bit).sum();
        for (channel, bit) in speakers.iter().enumerate() {
            // Only this one has the sound of the packets.
            let mut table = vec![1, 1, 1];
            table.extend((0..speakers.len()).map(|at| if at == channel { 0 } else { 255 }));
            table.drain(..usize::from(channels == 0));
            sound.head = Head {
                channels,
                table,
                ..Head::stereo()
            };
            let folder = Folder::with("clip", &Movie::new(48_000, [sound.strip()]).clip());
            let conversion = converted(&folder.open("clip"));
            let format = written(&conversion).format;
            if channels > 2 {
                assert_eq!(format[20..24], mask.to_le_bytes(), "{channels} channels");
            }
            let samples = samples(&conversion, channels);
            let sounds = |at: &usize| {
                samples[*at..]
                    .iter()
                    .step_by(speakers.len())
                    .any(|&one| one != 0)
            };
            let heard: Vec<_> = (0..speakers.len()).filter(sounds).collect();
            // They are in the order of the bits.
            let place = speakers.iter().filter(|other| *other < bit).count();
            assert_eq!(heard, [place], "channel {channel} of {channels}");
        }
    }
}

/// The setup says what to leave out, but only that of the packets that are there.
#[test]
fn a_setup_that_nothing_uses_changes_nothing() {
    let mut unused = Sound::load("speech").strip();
    unused.samples.clear();
    let clip = Movie::new(48_000, [unused.followed_by(plain())]).clip();
    let (samples, caveats) = of_clip(&clip);
    let expected: Vec<_> = (0..2000).flat_map(|sample| [sample; 2]).collect();
    same(&samples, &expected, 0);
    assert_eq!(caveats, []);
}

/// Uncompressed sound that counts its samples.
fn plain() -> Strip {
    let samples = (0..2000_i16).map(|sample| Sample {
        body: [sample.to_le_bytes(), sample.to_le_bytes()].concat(),
        ..Sample::new(0, 1, 4)
    });
    Strip::sound(*b"sowt", 48_000, samples.collect())
}

/// A file can change to another setup, and to another codec if its samples are the same kind.
#[test]
fn setups_can_change() {
    let sound = Sound::load("speech");
    let mut quiet = Sound::load("speech");
    quiet.head.gain = -256 * 20;
    let edits = [[30_720 - 312, 312, SPEED]];
    let strip = sound.strip().followed_by(quiet.strip()).with_edits(&edits);
    let (samples, caveats) = of_clip(&Movie::new(48_000, [strip]).clip());
    assert_eq!(caveats, []);
    let (first, second) = samples.split_at((sound.len() - SKIP) * 2);
    same(first, sound.part(SKIP..sound.len()), ROUNDING);
    let expected: Vec<_> = sound.samples.iter().map(|sample| sample / 10).collect();
    same(second, &expected, ROUNDING);

    let strip = sound.strip().followed_by(plain());
    // There and back, and on from where the packets were.
    let edits = [
        [15_360 - 312, 312, SPEED],
        [2000, 15_360, SPEED],
        [1000, 0, SPEED],
        [10, 15_360, SPEED],
        [1000, 1000, SPEED],
    ];
    let clip = Movie::new(48_000, [strip.with_edits(&edits)]).clip();
    let (samples, caveats) = of_clip(&clip);
    // What the decoder starts with is not to be heard then either.
    let at = (15_360 - SKIP + 2000) as u64;
    assert_eq!(caveats, [pause(at, SKIP as u64)]);
    let plain: Vec<_> = (0..2000).flat_map(|sample| [sample; 2]).collect();
    let expected = [
        sound.part(SKIP..sound.len()),
        &plain,
        &[0; SKIP * 2],
        sound.part(SKIP..1000),
        &plain[..20],
        sound.part(1000..2000),
    ];
    same(&samples, &expected.concat(), ROUNDING);
}

/// Every edit that goes back takes the packets before it as well, for a sample of sound.
#[test]
fn packets_are_not_decoded_without_end() {
    // Six frames of nothing, which take no time to decode.
    let sound = Sound {
        head: Head::stereo(),
        packets: vec![vec![0xFF, 6]; 12],
        samples: Vec::new(),
    };
    let turns = [(1, 60_000), (1, 50_000)];
    let (samples, _) = of_clip(&sound.edited(&turns.repeat(20)));
    assert_eq!(samples, [0; 80]);
    let endless = sound.edited(&turns.repeat(1500));
    assert_eq!(refusal(&endless), Refusal::TooManyFrames);

    // A day of silence does not make it more useful.
    let mut edits = vec![[1, 60_000, SPEED], [u32::MAX, u32::MAX, SPEED]];
    edits.extend([[1, 60_000, SPEED], [1, 50_000, SPEED]].repeat(1500));
    let strip = sound.strip().with_edits(&edits);
    assert_eq!(
        refusal(&Movie::new(48_000, [strip]).clip()),
        Refusal::TooManyFrames
    );
}

proptest! {
    // Without optimization, this takes long to decode.
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever is wrong, there is an answer, and what is written is what was promised.
    #[test]
    fn damage_is_never_a_surprise(
        name in prop::sample::select(vec!["mixed", "speech", "hybrid", "gaps", "surround"]),
        changes in prop::collection::vec((any::<Index>(), any::<Index>(), any::<u8>()), 1..12),
        edits in prop::collection::vec((1..20_000_usize, 0..40_000_usize), 0..5),
        is_matroska in any::<bool>(),
        range in prop::option::of((0..900_u64, 1..900_u64)),
    ) {
        let mut sound = Sound::load(name);
        if name == "surround" {
            sound.head = Head::surround();
        }
        let mut damaged = sound.packets.clone();
        for (packet, at, byte) in changes {
            let packet = packet.get_mut(&mut damaged[..]);
            // The first bytes say what the rest is.
            let at = at.index(if byte % 2 == 0 { packet.len() } else { 2.min(packet.len()) });
            packet[at] = byte;
        }
        let Clip(mut bytes) = if is_matroska { sound.matroska(100) } else { sound.edited(&edits) };
        // They are next to each other in one of the files, and apart in the other.
        let mut at = 0;
        for (before, after) in sound.packets.iter().zip(&damaged) {
            // Those of a byte or two could be found anywhere.
            if before.len() > 8 {
                at += bytes[at..].windows(before.len()).position(|part| part == before).expect("it is there");
                bytes[at..][..after.len()].copy_from_slice(after);
                at += after.len();
            }
        }
        let folder = Folder::with("clip", &Clip(bytes));
        let source = folder.open("clip");
        let conversion = match range {
            Some((from, len)) => {
                let range = Duration::from_millis(from)..Duration::from_millis(from + len);
                source.range(range).convert_as(Container::Wav)
            }
            None => source.convert_as(Container::Wav),
        };
        if let Ok(conversion) = conversion {
            let mut out = Vec::new();
            conversion.write(&mut out).expect("written");
            prop_assert_eq!(conversion.size(), Some(out.len() as u64));
        }
    }
}

#[test]
fn a_flac_file_has_the_same_sound() {
    let folder = Folder::with("clip", &Sound::load("speech").mp4());
    let source = folder.open("clip");
    let conversion = source.convert_as(Container::Flac).expect("it can be done");
    let mut flac = Vec::new();
    conversion.write(&mut flac).expect("written");
    let made = Folder::with("clip", &Clip(flac));
    let of_flac = samples(&converted(&made.open("clip")), 2);
    assert_eq!(of_flac, samples(&converted(&source), 2));
}
