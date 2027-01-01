//! Opens WAV files put down here by hand, and makes new ones of them.

use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::time::{Duration, SystemTime};

use media::media_types::{Clock, Span};
use media::media_wav::{Code, Error as WavFault, ErrorKind as Wrong};
use media::{
    Caveat, Codec, Container, Coverage, ErrorKind, Fault, Format, Length, Note, Refusal, Source,
    Stored, Track,
};
use proptest::prelude::*;

use crate::clip::Clip;
use crate::cut::{millis, select};
use crate::plan::Folder;
use crate::to_wav::{converted, refusal, written};

/// The GUID of plain numbers.
pub(crate) const PCM: [u8; 16] = *b"\x01\0\0\0\0\0\x10\0\x80\0\0\xAA\0\x38\x9B\x71";

/// How many samples a second most of these files have.
const RATE: u32 = 48_000;

/// A chunk with its true size, and a byte after it if that is odd.
pub(crate) fn chunk(code: [u8; 4], body: &[u8]) -> Vec<u8> {
    let size = u32::try_from(body.len()).expect("small");
    let pad = &[0][..body.len() % 2];
    [&code[..], &size.to_le_bytes(), body, pad].concat()
}

/// A file of these chunks, with its true size.
pub(crate) fn file(chunks: &[Vec<u8>]) -> Clip {
    let chunks = chunks.concat();
    let size = u32::try_from(4 + chunks.len()).expect("small");
    Clip([b"RIFF", &size.to_le_bytes()[..], b"WAVE", &chunks].concat())
}

/// A `fmt ` chunk: codec, channels, samples a second, bytes a sample of all channels, and bits of one.
pub(crate) fn format(tag: u16, channels: u16, rate: u32, align: u16, bits: u16) -> Vec<u8> {
    chunk(*b"fmt ", &fields(tag, channels, rate, align, bits))
}

fn fields(tag: u16, channels: u16, rate: u32, align: u16, bits: u16) -> Vec<u8> {
    let speed = rate * u32::from(align);
    [
        &tag.to_le_bytes()[..],
        &channels.to_le_bytes(),
        &rate.to_le_bytes(),
        &speed.to_le_bytes(),
        &align.to_le_bytes(),
        &bits.to_le_bytes(),
    ]
    .concat()
}

/// The longer kind, at [`RATE`]: how many bytes a number has and how many bits of it count, for which
/// speakers, and which codec.
pub(crate) fn extensible(
    channels: u16,
    bytes: u16,
    valid: u16,
    speakers: u32,
    guid: [u8; 16],
) -> Vec<u8> {
    let fields = fields(0xFFFE, channels, RATE, channels * bytes, bytes * 8);
    let rest = [
        &22_u16.to_le_bytes()[..],
        &valid.to_le_bytes(),
        &speakers.to_le_bytes(),
        &guid,
    ];
    chunk(*b"fmt ", &[fields, rest.concat()].concat())
}

/// 1000 samples a second of 16 bits, so that a sample is a millisecond.
fn mono() -> Vec<u8> {
    format(1, 1, 1000, 2, 16)
}

/// As many samples for it. Each is its own number.
fn count(samples: u16) -> Vec<u8> {
    (0..samples).flat_map(u16::to_le_bytes).collect()
}

/// A `data` chunk that says it has another size than it does.
fn data(size: u32, body: &[u8]) -> Vec<u8> {
    [b"data", &size.to_le_bytes()[..], body].concat()
}

/// An RF64 file of `body`, of which it says that it has `size` bytes and `samples` samples.
pub(crate) fn long(format: Vec<u8>, size: usize, samples: usize, body: &[u8]) -> Clip {
    let len = 12 + 36 + format.len() + 8 + body.len();
    let sizes = [len - 8, size, samples].map(|size| (size as u64).to_le_bytes());
    let sizes = chunk(*b"ds64", &[&sizes.concat()[..], &[0; 4]].concat());
    let chunks = [sizes, format, data(u32::MAX, body)].concat();
    Clip([b"RF64", &[0xFF; 4][..], b"WAVE", &chunks].concat())
}

/// That the chunk at `at` is wrong in this way.
fn damage(at: u64, kind: Wrong) -> Note {
    Note::Damaged(Fault::Wav(WavFault { at, kind }))
}

/// Opens it so that it can still be read afterwards.
#[track_caller]
fn spool(clip: &Clip) -> Source {
    media::spool(&clip.0[..]).expect("it opens")
}

#[track_caller]
fn open(chunks: &[Vec<u8>]) -> Source {
    spool(&file(chunks))
}

fn only(source: &Source) -> &Track {
    let [track] = source.tracks() else {
        panic!("not one track");
    };
    track
}

/// Codec, name, bits and number of samples.
fn describe(format: Vec<u8>, bytes: usize) -> (Codec, String, Option<u32>, Option<u64>) {
    let source = open(&[format, chunk(*b"data", &vec![0; bytes])]);
    assert_eq!(source.format(), Format::Wav);
    let track = only(&source);
    let samples = track.length.as_ref().map(|length| match length {
        Length::Counted(span) => {
            // Every one of them that has a length has this rate.
            assert_eq!(span.clock, Clock::per_second(RATE));
            span.ticks
        }
        length => panic!("not counted: {length:?}"),
    });
    let setup = &track.setups[0];
    let bits = setup.sound.as_ref().expect("sound").bits;
    (setup.codec, setup.stored_name.clone(), bits, samples)
}

#[test]
fn a_file_says_what_it_holds() {
    let other = *b"\x33\x22\x11\x00\x55\x44\x77\x66\x88\x99\xAA\xBB\xCC\xDD\xEE\xFF";
    let float = [&[3][..], &PCM[1..]].concat().try_into().expect("16 bytes");
    for (format, codec, name, bits, samples) in [
        (format(1, 2, RATE, 2, 8), Codec::Pcm, "0x0001", 8, 30),
        (format(1, 2, RATE, 4, 16), Codec::Pcm, "0x0001", 16, 15),
        // Bytes that are not used are stored all the same.
        (format(1, 2, RATE, 4, 12), Codec::Pcm, "0x0001", 12, 15),
        (format(3, 1, RATE, 4, 32), Codec::Pcm, "0x0003", 32, 15),
        (extensible(2, 3, 20, 3, PCM), Codec::Pcm, "0x0001", 20, 10),
        (extensible(1, 8, 64, 4, float), Codec::Pcm, "0x0003", 64, 7),
    ] {
        let expected = (codec, name.into(), Some(bits), Some(samples));
        assert_eq!(describe(format, 60), expected);
    }
    // What is compressed has no size that says anything of its samples, but for one byte each.
    for (format, codec, name, samples) in [
        (format(6, 2, RATE, 2, 8), Codec::ALaw, "0x0006", Some(30)),
        (format(7, 1, RATE, 1, 8), Codec::MuLaw, "0x0007", Some(60)),
        (format(7, 2, RATE, 1, 8), Codec::MuLaw, "0x0007", None),
        (
            format(0x50, 2, RATE, 1, 0),
            Codec::MpegAudio,
            "0x0050",
            None,
        ),
        (format(0x55, 2, RATE, 1, 0), Codec::Mp3, "0x0055", None),
        (format(0xFF, 2, RATE, 1, 0), Codec::Aac, "0x00FF", None),
        (format(0x2000, 2, RATE, 1, 0), Codec::Ac3, "0x2000", None),
        (format(0x2001, 2, RATE, 1, 0), Codec::Dts, "0x2001", None),
        (format(0x566F, 2, RATE, 1, 0), Codec::Vorbis, "0x566F", None),
        (format(0xF1AC, 2, RATE, 1, 0), Codec::Flac, "0xF1AC", None),
        (format(2, 2, RATE, 32, 4), Codec::Other, "0x0002", None),
        (
            extensible(2, 2, 16, 3, other),
            Codec::Other,
            "00112233-4455-6677-8899-AABBCCDDEEFF",
            None,
        ),
    ] {
        let expected = (codec, name.into(), None, samples);
        assert_eq!(describe(format, 60), expected);
    }
}

/// So it does not matter how it is wrong. It still opens.
#[test]
fn what_makes_no_sense_is_not_counted() {
    for (format, bits) in [
        // Three bytes for two channels of 16 bits, and none.
        (format(1, 2, 8000, 3, 16), Some(16)),
        (format(1, 2, 8000, 0, 16), Some(16)),
        (format(1, 0, 8000, 0, 16), Some(16)),
        (format(1, 1, 8000, 0, 0), None),
        // No rate, so no time.
        (format(1, 1, 0, 2, 16), Some(16)),
    ] {
        let expected = (Codec::Pcm, "0x0001".into(), bits, None);
        assert_eq!(describe(format.clone(), 60), expected);
        // Which is said.
        let source = open(&[format, chunk(*b"data", &[0; 60])]);
        assert_eq!(source.notes(), [damage(12, Wrong::BadValue(Code::FMT))]);
    }
}

#[test]
fn a_file_as_text() {
    let folder = Folder::with("a.wav", &file(&[mono(), chunk(*b"data", &count(500))]));
    let text = folder.open("a.wav").to_string();
    let (_, text) = text.split_once("a.wav").expect("its name");
    assert_eq!(
        text,
        "  WAV  0:00.500  1.0 kB  17 kb/s\n  0  audio  PCM  1000 Hz, 1 channel, 16 bits  0:00.500\n"
    );

    // One with its sizes in 64 bits, for which the others are at their greatest.
    for (signature, name) in [(b"RF64", "WAV, RF64"), (b"BW64", "WAV, BW64")] {
        let body = count(500);
        let sizes = [80 + 1000 - 8, 1000, 500].map(u64::to_le_bytes).concat();
        let sizes = chunk(*b"ds64", &[&sizes[..], &[0; 4]].concat());
        let chunks = [sizes, mono(), data(u32::MAX, &body)].concat();
        let clip = Clip([signature, &[0xFF; 4][..], b"WAVE", &chunks].concat());
        assert_eq!(clip.0.len(), 80 + 1000);
        let source = spool(&clip);
        assert_eq!(source.notes(), []);
        assert!(source.to_string().contains(name), "{source}");
        assert_eq!(written(&converted(&source)).data, body);
    }
}

/// What a WAV file has besides sound, and what of it is worth a word.
#[test]
fn other_chunks_are_named() {
    let list = || chunk(*b"LIST", b"INFOISFT\x02\0\0\0me");
    let fact = || chunk(*b"fact", &[9, 0, 0, 0]);
    let sound = || chunk(*b"data", &count(4));
    let source = open(&[chunk(*b"JUNK", &[0; 28]), mono(), fact(), sound(), list()]);
    let not_read = |name: &str, at| Note::NotRead {
        name: name.into(),
        at,
        count: 1,
    };
    assert_eq!(source.notes(), [not_read("LIST", 12 + 36 + 24 + 12 + 16)]);
    // It would say how many samples there are, which nothing else does here.
    let source = open(&[format(2, 1, 8000, 32, 4), fact(), sound()]);
    assert_eq!(source.notes(), [not_read("fact", 12 + 24)]);
    // It may come first.
    let source = open(&[fact(), mono(), sound()]);
    assert_eq!(source.notes(), []);

    // It is lost in a new file, which is said.
    let source = open(&[mono(), list(), sound()]);
    let conversion = converted(&source);
    let [Caveat::NotCopied { name, .. }] = conversion.caveats() else {
        panic!("{:?}", conversion.caveats());
    };
    assert_eq!(name, "LIST");
}

/// What is there is opened and converted, and each problem is said once.
#[test]
fn damaged_and_unfinished_files() {
    let list = chunk(*b"LIST", b"INFO");
    let whole = file(&[mono(), chunk(*b"data", &count(100))]);
    let sound = |clip: &Clip| {
        let source = spool(clip);
        let conversion = converted(&source);
        let samples = written(&conversion).data;
        let notes = source.notes().to_vec();
        (samples, notes, conversion.caveats().to_vec())
    };
    assert_eq!(sound(&whole), (count(100), vec![], vec![]));

    // It ends in the middle of a sample.
    let short = Clip(whole.0[..44 + 101].to_vec());
    let expected = (
        count(50),
        vec![Note::CutShort { missing: 99 }],
        vec![Caveat::CutShort { track: 0 }],
    );
    assert_eq!(sound(&short), expected);
    // What is asked for is all there.
    let source = spool(&short);
    let conversion = select(&source, Some(0), Some(50)).convert_as(Container::Wav);
    assert_eq!(conversion.expect("it can be done").caveats(), []);
    let conversion = select(&source, Some(0), Some(51)).convert_as(Container::Wav);
    let conversion = conversion.expect("it can be done");
    assert_eq!(conversion.caveats(), [Caveat::CutShort { track: 0 }]);

    // A program that could not go back to write the size.
    for size in [0, u32::MAX] {
        let open = file(&[mono(), data(size, &count(100))]);
        assert_eq!(sound(&open), (count(100), vec![], vec![]), "{size}");
    }

    // The size is not that of whole samples, though the file is as long as it says.
    let odd = file(&[mono(), chunk(*b"data", &count(100)[..199])]);
    let (samples, notes, caveats) = sound(&odd);
    assert_eq!(samples, count(99));
    assert!(matches!(notes[..], [Note::Damaged(_)]), "{notes:?}");
    assert_eq!(caveats, [Caveat::Damaged]);

    // Neither is one byte more, nor two.
    let three_bytes = || format(1, 1, 1000, 3, 24);
    for size in [16, 14] {
        let odd = file(&[three_bytes(), chunk(*b"data", &count(8)[..size])]);
        let (_, notes, caveats) = sound(&odd);
        assert_eq!(notes, [damage(36, Wrong::BadValue(Code::DATA))], "{size}");
        assert_eq!(caveats, [Caveat::Damaged], "{size}");
    }

    // Another chunk is wrong. Nobody knows which of the two is right.
    let twice = file(&[mono(), mono(), chunk(*b"data", &count(100))]);
    let expected = (
        count(100),
        vec![damage(36, Wrong::Duplicate(Code::FMT))],
        vec![Caveat::Damaged],
    );
    assert_eq!(sound(&twice), expected);

    // Something else is after its end.
    let more = Clip([&whole.0[..], b"more"].concat());
    let (samples, notes, caveats) = sound(&more);
    assert_eq!(samples, count(100));
    let at = whole.0.len() as u64;
    assert_eq!(notes, [Note::Trailing { at }]);
    assert_eq!(caveats, [Caveat::Trailing { at }]);

    // One that is not there at all.
    let source = open(&[mono(), list]);
    let Stored::Wav(stored) = source.stored() else {
        panic!("not WAV");
    };
    assert_eq!(stored.data, None);
    assert_eq!(only(&source).length, None);
    assert!(matches!(source.coverage(), Coverage::Stopped(_)));
    let error = source.convert_as(Container::Wav).expect_err("no samples");
    assert!(matches!(error.kind, ErrorKind::NoFrames), "{error:?}");
    let source = open(&[mono(), chunk(*b"data", &[])]);
    assert_eq!(source.coverage(), &Coverage::Whole);
    let error = source.convert_as(Container::Wav).expect_err("no samples");
    assert!(matches!(error.kind, ErrorKind::NoFrames), "{error:?}");
}

/// Five samples of three bytes are an odd number of bytes. A zero should make that even, and not every program agrees on
/// whether that belongs to them.
#[test]
fn an_odd_number_of_bytes() {
    let five = &count(8)[..15];
    let format = || format(1, 1, 1000, 3, 24);
    let converted = |clip: &Clip| {
        let source = spool(clip);
        let conversion = converted(&source);
        assert_eq!(written(&conversion).data, five);
        (source.notes().to_vec(), conversion.caveats().to_vec())
    };
    let levl = chunk(*b"levl", &[9; 8]);
    let not_read = |at| Note::NotRead {
        name: "levl".into(),
        at,
        count: 1,
    };
    let not_copied = Caveat::NotCopied {
        name: "levl".into(),
        count: 1,
    };
    let padded = [five, &[0]].concat();
    let nothing = (vec![], vec![]);
    assert_eq!(
        converted(&file(&[format(), chunk(*b"data", five)])),
        nothing
    );

    // ffmpeg counts it in RF64 files, and whatever comes after it.
    assert_eq!(converted(&long(format(), 16, 5, &padded)), nothing);
    let body = [&padded[..], &levl].concat();
    let expected = (vec![not_read(80 + 16)], vec![not_copied.clone()]);
    assert_eq!(converted(&long(format(), 16 + 16, 5, &body)), expected);

    // It is not there, which harms nothing.
    let unpadded = file(&[format(), data(15, five), levl]);
    let expected = (
        vec![damage(44 + 15, Wrong::Unpadded), not_read(44 + 15)],
        vec![not_copied],
    );
    assert_eq!(converted(&unpadded), expected);

    // So many may be missing that not all are listed. Something worse may be among those that are not.
    // Every second one ends at an even place again.
    let odd = [&b"levl"[..], &1_u32.to_le_bytes(), &[9]].concat();
    let many = |count| {
        let chunks = vec![odd.clone(); count];
        converted(&file(
            &[&[format(), chunk(*b"data", five)], &chunks[..]].concat(),
        ))
    };
    let (notes, caveats) = many(1998);
    assert_eq!((notes.len(), caveats.len()), (1000, 1));
    let (notes, caveats) = many(2002);
    assert_eq!(notes.last(), Some(&Note::More { count: 1 }));
    assert!(caveats.contains(&Caveat::Damaged), "{caveats:?}");

    // It can't be told from a sample if the size is not known, unless it is no zero, or there is none where it is.
    let open = |body: &[u8]| converted(&file(&[format(), data(u32::MAX, body)]));
    assert_eq!(open(&padded), nothing);
    for (more, missing) in [(&[1][..], 2), (&[0, 0], 1)] {
        let expected = (
            vec![Note::CutShort { missing }],
            vec![Caveat::CutShort { track: 0 }],
        );
        assert_eq!(open(&[five, more].concat()), expected);
    }
    for (size, missing) in [(13, 2), (14, 1)] {
        let source = spool(&file(&[format(), data(u32::MAX, &vec![0; size])]));
        assert_eq!(source.notes(), [Note::CutShort { missing }], "{size}");
    }
}

#[test]
fn what_is_no_wav_file() {
    let reason = |clip: &Clip| clip.open().expect_err("it does not open").kind;
    let other = file(&[mono()]).patch(b"WAVE", b"AVI ");
    assert!(matches!(reason(&other), ErrorKind::UnknownFormat));
    // Without it nothing is known of the samples.
    for clip in [
        file(&[chunk(*b"data", &count(4))]),
        file(&[chunk(*b"LIST", b"INFO")]),
        Clip(file(&[mono()]).0[..30].to_vec()),
    ] {
        let kind = reason(&clip);
        assert!(matches!(kind, ErrorKind::NoTrackList(_)), "{kind:?}");
    }
}

/// No byte is changed, and `open` says the same of the new file as the conversion did.
#[test]
fn every_sample_is_copied() {
    for (channels, bytes) in [(1, 1), (2, 2), (6, 3), (2, 4)] {
        let len = 5000 * usize::from(channels * bytes);
        // More than is read at once, and no two parts of it are the same.
        let words = (0_u32..).flat_map(|at| at.wrapping_mul(0x9E37_79B9).to_be_bytes());
        let body: Vec<_> = words.take(len).collect();
        let speakers = [0, 4, 3, 0, 0, 0, 0x3F][usize::from(channels)];
        let format = extensible(channels, bytes, bytes * 8, speakers, PCM);
        let folder = Folder::with("a.wav", &file(&[format, chunk(*b"data", &body)]));
        let conversion = converted(&folder.open("a.wav"));
        assert_eq!(conversion.caveats(), []);
        assert_eq!(conversion.range(), None);
        assert_eq!(written(&conversion).data, body, "{channels} of {bytes}");

        let source = folder.open("a.wav");
        let conversion = source.convert(folder.path("b.wav")).expect("possible");
        conversion.run().expect("written");
        let new = folder.open("b.wav");
        assert_eq!(new.tracks(), [conversion.track().clone()]);
        assert_eq!(new.tracks(), source.tracks());
        assert_eq!(new.notes(), []);
    }
}

#[test]
fn a_cut_goes_to_the_sample() {
    let folder = Folder::with("a.wav", &file(&[mono(), chunk(*b"data", &count(1000))]));
    let source = folder.open("a.wav");
    let cut = |from: Duration, to: Option<Duration>| {
        let part = match to {
            Some(to) => source.range(from..to),
            None => source.range(from..),
        };
        part.convert_as(Container::Wav)
            .map_err(|error| error.kind)
            .map(|conversion| {
                assert_eq!(conversion.caveats(), []);
                let range = conversion.range().expect("a part").clone();
                (written(&conversion).data, range)
            })
    };
    let bytes = |from: usize, to: usize| count(1000)[2 * from..2 * to].to_vec();
    let (data, range) = cut(millis(250), Some(millis(750))).expect("cut");
    assert_eq!(data, bytes(250, 750));
    assert_eq!(range, millis(250)..millis(750));
    // To the nearest one, which is said.
    let (from, to) = (Duration::from_micros(9_501), Duration::from_micros(20_499));
    let (data, range) = cut(from, Some(to)).expect("cut");
    assert_eq!(data, bytes(10, 20));
    assert_eq!(range, millis(10)..millis(20));
    // It ends where the file does.
    for to in [None, Some(millis(1000)), Some(millis(5000))] {
        let (data, range) = cut(millis(999), to).expect("cut");
        assert_eq!(data, bytes(999, 1000));
        assert_eq!(range, millis(999)..millis(1000));
    }
    for (from, to) in [
        (millis(1000), None),
        (Duration::MAX, None),
        (millis(5), Some(Duration::from_micros(5_100))),
    ] {
        let error = cut(from, to).expect_err("nothing is there");
        assert!(matches!(error, ErrorKind::NothingPlays), "{error:?}");
    }
}

#[test]
fn a_cut_as_text() {
    let folder = Folder::with("a.wav", &file(&[mono(), chunk(*b"data", &count(1000))]));
    let source = folder.open("a.wav");
    let conversion = select(&source, Some(250), Some(500)).convert_as(Container::Wav);
    let text = conversion.expect("it can be done").to_string();
    let expected = "a.wav from 0:00.250 to 0:00.750\n";
    assert!(text.ends_with(expected), "{text}");
    // It makes no difference how the end is given.
    for length in [None, Some(750), Some(800)] {
        let conversion = select(&source, Some(250), length).convert_as(Container::Wav);
        let text = conversion.expect("it can be done").to_string();
        let expected = "a.wav from 0:00.250 to its end at 0:01.000\n";
        assert!(text.ends_with(expected), "{text}");
    }
}

/// Its bits are kept, as the file may be wrong about which of them count.
#[test]
fn bits_that_do_not_count_are_kept() {
    let body: Vec<_> = (1..=240).collect();
    for (format, counted, stored) in [
        (extensible(1, 4, 24, 4, PCM), 24, 32),
        (extensible(1, 3, 20, 4, PCM), 20, 24),
        (format(1, 1, 48_000, 2, 12), 12, 16),
    ] {
        let folder = Folder::with("a.wav", &file(&[format, chunk(*b"data", &body)]));
        let source = folder.open("a.wav");
        let conversion = converted(&source);
        assert_eq!(
            conversion.caveats(),
            [Caveat::SampleSize { counted, stored }]
        );
        let new = written(&conversion);
        assert_eq!(new.data, body);
        assert_eq!(new.format[14], stored);
        let bits = |track: &Track| track.setups[0].sound.as_ref().expect("sound").bits;
        assert_eq!(bits(only(&source)), Some(counted.into()));
        assert_eq!(bits(conversion.track()), Some(stored.into()));
    }
    let format = extensible(1, 4, 24, 4, PCM);
    let source = open(&[format, chunk(*b"data", &body)]);
    let text = converted(&source).to_string();
    let expected = "\nsample size: 32 bits, of which the source says that only 24 count\n";
    assert!(text.ends_with(expected), "{text}");
}

/// Of too many, those of the highest bits have no channel, says Microsoft's page on this header.
#[test]
fn speakers_are_kept() {
    for (channels, stored, expected) in [
        // Left and right at the sides, which is not the usual pair.
        (2, 0x600, 0x600),
        // One channel is for no speaker, and all are.
        (2, 0x1, 0x1),
        (4, 0, 0),
        (2, 0x3C, 0xC),
        (1, 0x8000_0002, 0x2),
    ] {
        let format = extensible(channels, 2, 16, stored, PCM);
        let source = open(&[format, chunk(*b"data", &[0; 48])]);
        let new = written(&converted(&source));
        assert_eq!(new.format[..2], [0xFE, 0xFF], "{channels} {stored:#X}");
        assert_eq!(new.format[20..24], u32::to_le_bytes(expected));
    }
    // Two have a usual place, which a plain header stands for.
    for format in [format(1, 2, RATE, 4, 16), extensible(2, 2, 16, 0x3F, PCM)] {
        let source = open(&[format, chunk(*b"data", &[0; 48])]);
        let new = written(&converted(&source));
        assert_eq!(new.format, fields(1, 2, RATE, 4, 16));
    }
}

#[test]
fn sound_that_can_not_be_converted() {
    let refused = |format| refusal(&file(&[format, chunk(*b"data", &[0; 48])]));
    for (format, name) in [
        (format(3, 1, 8000, 4, 32), "floating-point PCM (0x0003)"),
        (format(6, 1, 8000, 1, 8), "A-law (0x0006)"),
        (format(2, 1, 8000, 32, 4), "0x0002"),
        (format(1, 1, 8000, 8, 64), "PCM (0x0001)"),
    ] {
        assert_eq!(refused(format), Refusal::Undecoded(name.into()));
    }
    // As `arecord -f S24_LE` has it.
    let expected = Refusal::BlockSize {
        channels: 2,
        bits: 32,
        bytes: 6,
    };
    let text = "the source has 6 bytes for 2 × 32 bits";
    assert_eq!(expected.to_string(), text);
    assert_eq!(refused(format(1, 2, 8000, 6, 32)), expected);
    let expected = Refusal::Rate;
    assert_eq!(refused(format(1, 1, 0, 2, 16)), expected);
}

#[test]
fn other_files_can_not_be_made_yet() {
    let folder = Folder::with("a.wav", &file(&[mono(), chunk(*b"data", &count(100))]));
    let source = folder.open("a.wav");
    for name in ["b.wav", "b.mp4", "b.mkv"] {
        let error = source.plan(folder.path(name)).expect_err("no copy");
        let is_said = match error.kind {
            ErrorKind::NeedsConversion => name == "b.wav",
            ErrorKind::OtherFormat(Format::Wav) => name != "b.wav",
            _ => false,
        };
        assert!(is_said, "{name}: {:?}", error.kind);
    }
    let error = source.convert(folder.path("b.mkv")).expect_err("no WAV");
    assert!(matches!(error.kind, ErrorKind::OtherConversion));
    let error = source.keep([1]).convert_as(Container::Wav);
    let error = error.expect_err("no such track");
    assert!(matches!(error.kind, ErrorKind::NoTrack(1)));
}

#[test]
fn a_pipe_is_as_good_as_a_wav_file() {
    let Clip(bytes) = file(&[mono(), data(u32::MAX, &count(1000))]);
    let source = media::spool(&bytes[..]).expect("it opens");
    assert_eq!(written(&converted(&source)).data, count(1000));
    let part = select(&source, Some(100), Some(100)).convert_as(Container::Wav);
    let part = part.expect("it can be done");
    assert_eq!(written(&part).data, count(200)[200..]);
}

#[test]
fn a_wav_file_that_was_changed() {
    let folder = Folder::with("a.wav", &file(&[mono(), chunk(*b"data", &count(100))]));
    let source = folder.open("a.wav");
    let conversion = converted(&source);
    let path = folder.path("a.wav");
    let file = File::options().append(true).open(path).expect("opened");
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    file.set_modified(time).expect("set");
    let error = conversion.write(Vec::new()).expect_err("it changed");
    assert!(matches!(error.kind, ErrorKind::Changed), "{error:?}");
    let error = source.convert_as(Container::Wav).expect_err("it changed");
    assert!(matches!(error.kind, ErrorKind::Changed), "{error:?}");
}

/// Of more than 4 GiB of samples, most of them a hole in the file.
#[test]
fn a_cut_near_the_end_of_a_long_file() {
    let folder = Folder::with("a.wav", &file(&[mono(), data(u32::MAX, &[])]));
    let path = folder.path("a.wav");
    let mut long = OpenOptions::new().write(true).open(path).expect("opened");
    let samples = 5_000_000_000_u64;
    let last = SeekFrom::Start(44 + 2 * samples - 200);
    long.seek(last).expect("sought");
    long.write_all(&count(100)).expect("written");
    let source = folder.open("a.wav");
    let span = Span::new(samples, Clock::per_second(1000));
    assert_eq!(only(&source).length, Some(Length::Counted(span)));
    let part = select(&source, Some(samples - 50), None).convert_as(Container::Wav);
    let part = part.expect("it can be done");
    assert_eq!(written(&part).data, count(100)[100..]);
}

/// The size is 4 GiB less than it should be, and still not that of whole samples.
#[test]
fn a_long_file_with_a_part_of_a_sample() {
    let folder = Folder::with("a.wav", &file(&[format(1, 1, 1000, 3, 24), data(6, &[])]));
    let path = folder.path("a.wav");
    let mut long = OpenOptions::new().write(true).open(path).expect("opened");
    let size = (1_u64 << 32) + 6;
    long.set_len(44 + size).expect("extended");
    long.seek(SeekFrom::Start(4)).expect("sought");
    long.write_all(&42_u32.to_le_bytes()).expect("written");
    let source = folder.open("a.wav");
    let expected = [damage(36, Wrong::BadValue(Code::DATA))];
    assert_eq!(source.notes(), expected);
    let span = Span::new(size / 3, Clock::per_second(1000));
    assert_eq!(only(&source).length, Some(Length::Counted(span)));
}

proptest! {
    /// The parts of a file put together are the file, wherever it is cut, and none is off by a sample.
    #[test]
    fn parts_fit_together(
        rate in 1_u32..200_000,
        samples in 1_u16..2000,
        channels in 1_u16..4,
        bytes in 1_u16..5,
        cuts in prop::collection::vec(0.0_f64..1.0, 1..4),
    ) {
        let align = channels * bytes;
        // It counts up, so nothing can be missing or in another place.
        let body: Vec<_> = count(samples * align)[..usize::from(samples * align)].to_vec();
        let clip = file(&[format(1, channels, rate, align, 8 * bytes), chunk(*b"data", &body)]);
        let source = spool(&clip);
        let length = f64::from(samples) / f64::from(rate);
        let mut cuts: Vec<_> = cuts.iter().map(|cut| Duration::from_secs_f64(cut * length)).collect();
        cuts.sort();
        cuts.insert(0, Duration::ZERO);
        cuts.push(Duration::from_secs(1_000_000));
        let mut data = Vec::new();
        for pair in cuts.windows(2) {
            match source.range(pair[0]..pair[1]).convert_as(Container::Wav) {
                Ok(part) => data.extend(written(&part).data),
                Err(error) => prop_assert!(matches!(error.kind, ErrorKind::NothingPlays)),
            }
        }
        prop_assert_eq!(data, body);
    }
}
