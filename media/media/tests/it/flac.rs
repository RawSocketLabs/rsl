//! Opens FLAC files, whose layout is that of RFC 9639.

use std::fs;
use std::path::{Path, PathBuf};

use media::media_flac::{ChannelMask, ErrorKind as Wrong};
use media::media_types::{Clock, Span};
use media::{
    Codec, Container, Coverage, Error, ErrorKind, Fault, Flac, Format, Kind, Length, Note, Source,
    Stored,
};

use crate::clip::Clip;
use crate::flac_file::{FlacFile, Number, count};
use crate::plan::Folder;

/// Kinds of metadata blocks, as in table 1.
const INFO: u8 = 0;
const PADDING: u8 = 1;
pub(crate) const COMMENT: u8 = 4;
const PICTURE: u8 = 6;

/// One of the clips that `media-flac` is tested with.
pub(crate) fn clip_path(name: &str) -> PathBuf {
    let clips = Path::new(env!("CARGO_MANIFEST_DIR")).join("../codecs/flac/tests/clips");
    clips.join(name)
}

fn stored(source: &Source) -> &Flac {
    match source.stored() {
        Stored::Flac(stored) => stored,
        other => panic!("not FLAC: {other:?}"),
    }
}

/// A Vorbis comment that holds these fields.
pub(crate) fn comment(fields: &[&str]) -> Vec<u8> {
    let size = |len: usize| u32::try_from(len).expect("small").to_le_bytes();
    let mut bytes = [&size(4)[..], b"test", &size(fields.len())].concat();
    for field in fields {
        bytes.extend(size(field.len()));
        bytes.extend(field.as_bytes());
    }
    bytes
}

/// A file of ten frames with these blocks before them.
fn with_blocks(blocks: &[(u8, Vec<u8>)]) -> Clip {
    let frames = FlacFile::new().counting(10).concat();
    Clip([FlacFile::start(blocks), frames].concat())
}

fn info() -> (u8, Vec<u8>) {
    (INFO, FlacFile::new().info())
}

fn damage(at: u64, kind: Wrong) -> Note {
    Note::Damaged(Fault::Flac { at, kind })
}

fn not_read(name: &str, at: u64) -> Note {
    let name = name.into();
    Note::NotRead { name, count: 1, at }
}

/// The expected values are those that ffprobe gives.
#[test]
fn flac_files_are_described() {
    for (name, rate, channels, bits, samples) in [
        ("stereo16.flac", 48000, 2, 16, 1920),
        ("stereo24.flac", 48000, 2, 24, 1920),
        ("stereo32.flac", 48000, 2, 32, 1920),
        ("surround.flac", 12340, 6, 16, 494),
    ] {
        let source = media::open(clip_path(name)).expect("it opens");
        assert_eq!(source.format(), Format::Flac);
        let [track] = source.tracks() else {
            panic!("one track");
        };
        assert_eq!((track.index, track.kind), (0, Kind::Audio));
        assert_eq!(track.length, source.length());
        let length = Span::new(samples, Clock::per_second(rate));
        assert_eq!(track.length, Some(Length::Declared(length)), "{name}");
        let [setup] = &track.setups[..] else {
            panic!("one setup");
        };
        assert_eq!(setup.codec, Codec::Flac);
        assert_eq!(setup.codec_string.as_deref(), Some("fLaC"));
        let sound = setup.sound.as_ref().expect("sound");
        assert_eq!(sound.rate, Some(rate.into()), "{name}");
        assert_eq!((sound.channels, sound.bits), (channels, Some(bits)));
    }
}

#[test]
fn a_flac_file_is_shown() {
    let path = clip_path("surround.flac");
    let source = media::open(&path).expect("it opens");
    let expected = format!(
        "{}  FLAC  0:00.040  12.0 kB  2394 kb/s\n  \
         0  audio  FLAC  12340 Hz, 6 channels, 16 bits  0:00.040\n\
         the frames were not read: lengths and rates are what the file says\n\
         not read: Vorbis comment at byte 42\n",
        path.display()
    );
    assert_eq!(source.to_string(), expected);
}

/// What a file does not say is not made up.
#[test]
fn unknown_lengths_and_rates_stay_unknown() {
    let mut file = FlacFile::new();
    file.samples = 0;
    let source = file.of(&file.counting(1)).open().expect("it opens");
    assert_eq!(source.length(), None);
    file.samples = 1000;
    file.rate = 0;
    let source = file.of(&[]).open().expect("it opens");
    assert_eq!(source.length(), None);
    let sound = source.tracks()[0].setups[0].sound.expect("sound");
    assert_eq!(sound.rate, None);
}

#[test]
fn blocks_that_are_not_read_are_named() {
    let blocks = [
        info(),
        (2, b"test".to_vec()),
        (3, vec![0; 18]),
        (COMMENT, comment(&["TITLE=Talk"])),
        (5, vec![0; 400]),
        (PICTURE, vec![0; 40]),
        (9, vec![0; 3]),
        (PADDING, vec![0; 8]),
    ];
    let clip = with_blocks(&blocks);
    let source = clip.open().expect("it opens");
    let sizes = blocks.iter().map(|(_, content)| 4 + content.len() as u64);
    let starts: Vec<_> = sizes
        .scan(4, |at, size| Some(std::mem::replace(at, *at + size)))
        .collect();
    let expected = [
        not_read("Application", starts[1]),
        not_read("Vorbis comment", starts[3]),
        not_read("Cuesheet", starts[4]),
        not_read("Picture", starts[5]),
        not_read("metadata block of type 9", starts[6]),
    ];
    assert_eq!(source.notes(), expected);
    let frames = starts[7] + 4 + 8;
    assert_eq!(stored(&source).frames, frames);
    assert_eq!(source.coverage(), &Coverage::UpTo { at: frames });
}

/// So that a file with a large picture opens as fast as any other.
#[test]
fn what_a_picture_holds_is_not_needed() {
    let blocks = [info(), (PICTURE, vec![0; 3_000_000])];
    let source = with_blocks(&blocks).open().expect("it opens");
    assert_eq!(stored(&source).frames, 4 + 38 + 4 + 3_000_000);
    assert_eq!(source.notes(), [not_read("Picture", 42)]);
}

#[test]
fn a_tag_can_say_which_speakers_the_channels_are_for() {
    let mut file = FlacFile::new();
    file.channels = 2;
    let of = |field: &str| {
        let blocks = [(INFO, file.info()), (COMMENT, comment(&[field]))];
        Clip(FlacFile::start(&blocks)).open().expect("it opens")
    };
    let source = of("WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x600");
    assert_eq!(stored(&source).speakers, Some(ChannelMask(0x600)));
    let source = of("TITLE=0x600");
    assert_eq!(stored(&source).speakers, None);
    assert_eq!(source.notes(), [not_read("Vorbis comment", 42)]);
    // Three speakers for two channels.
    let source = of("WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x7");
    assert_eq!(stored(&source).speakers, None);
    let expected = [
        damage(42, Wrong::Value("channel mask")),
        not_read("Vorbis comment", 42),
    ];
    assert_eq!(source.notes(), expected);
}

/// RFC 9639 does not know them, but some programs write them.
#[test]
fn an_id3_tag_before_the_file_is_passed_over() {
    let file = FlacFile::new();
    let Clip(bytes) = file.of(&file.counting(10));
    // The size has seven bits in each byte: 1 * 128 + 2.
    let tag = |flags: u8, rest: usize| {
        let mut tag = vec![b'I', b'D', b'3', 4, 0, flags, 0, 0, 1, 2];
        tag.resize(10 + rest, 0);
        tag
    };
    for (tag, at) in [(tag(0, 130), 140), (tag(0x10, 140), 150)] {
        let source = Clip([&tag[..], &bytes].concat()).open().expect("it opens");
        assert_eq!((stored(&source).at, stored(&source).frames), (at, at + 42));
        assert_eq!(source.notes(), [not_read("ID3", 0)]);
    }
    let unknown = |bytes: Vec<u8>| {
        let error = Clip(bytes).open().expect_err("not FLAC");
        assert!(matches!(error.kind, ErrorKind::UnknownFormat), "{error}");
    };
    // An MP3 file, a size that is none, and a tag that claims more than there is.
    unknown([&tag(0, 130)[..], &[0xFF, 0xFB, 0x90, 0]].concat());
    unknown([&[b'I', b'D', b'3', 4, 0, 0, 0, 0, 0x80, 2][..], &bytes].concat());
    unknown(
        [
            &[b'I', b'D', b'3', 4, 0, 0, 0x7F, 0x7F, 0x7F, 0x7F][..],
            &bytes,
        ]
        .concat(),
    );
    unknown(b"ID3".to_vec());
}

/// The frames can still be found.
#[test]
fn damaged_blocks_do_not_keep_a_file_from_opening() {
    let order = || Wrong::Value("order of the metadata blocks");
    let padding = (PADDING, vec![0; 8]);
    let source = with_blocks(&[padding.clone(), info()]).open().expect("");
    assert_eq!(source.notes(), [damage(4, order())]);
    assert_eq!(stored(&source).info.rate, 1000);

    let mut other = FlacFile::new();
    other.rate = 2000;
    let source = with_blocks(&[info(), (INFO, other.info())]).open();
    let source = source.expect("it opens");
    assert_eq!(source.notes(), [damage(42, order())]);
    assert_eq!(stored(&source).info.rate, 1000);

    // No block can be of this kind, as frames start with these bits.
    let source = with_blocks(&[info(), (127, vec![])]).open();
    let source = source.expect("it opens");
    let kind = Wrong::Value("kind of a metadata block");
    assert_eq!(source.notes(), [damage(42, kind)]);
    assert_eq!(stored(&source).frames, 42);

    // A tag that claims to go on after its block.
    let blocks = [info(), (COMMENT, vec![200, 0, 0, 0, 0]), padding];
    let source = with_blocks(&blocks).open().expect("it opens");
    let expected = [damage(42, Wrong::Short), not_read("Vorbis comment", 42)];
    assert_eq!(source.notes(), expected);
}

#[test]
fn without_a_stream_info_there_is_no_track() {
    let failure = |clip: Clip| -> Error { clip.open().expect_err("no stream info") };
    let error = failure(with_blocks(&[(PADDING, vec![0; 8])]));
    let expected = damage(4, Wrong::Value("order of the metadata blocks"));
    assert!(
        matches!(&error.kind, ErrorKind::NoTracks(Some(fault)) if Note::Damaged(fault.clone()) == expected),
        "{error:?}"
    );
    let mut file = FlacFile::new();
    file.blocks = (1, 1);
    let error = failure(file.of(&[]));
    let is_told =
        |kind: &ErrorKind| matches!(kind, ErrorKind::Unreadable(Fault::Flac { at: 4, .. }));
    assert!(is_told(&error.kind), "{error:?}");
}

/// It opens once all of the stream info is there, and says what is missing after that.
#[test]
fn a_file_that_was_cut_off_opens_if_it_can() {
    let blocks = [
        info(),
        (COMMENT, comment(&["TITLE=Talk"])),
        (PADDING, vec![0; 8]),
    ];
    let Clip(whole) = with_blocks(&blocks);
    let frames = FlacFile::start(&blocks).len();
    for len in 1..whole.len() {
        let opened = Clip(whole[..len].to_vec()).open();
        match (len, opened) {
            (..4, Err(error)) => {
                assert!(matches!(error.kind, ErrorKind::UnknownFormat), "{error}");
            }
            (4..42, Err(error)) => {
                assert!(matches!(error.kind, ErrorKind::NoTrackList(_)), "{error:?}");
            }
            (42.., Ok(source)) => {
                assert_eq!(source.tracks().len(), 1, "{len}");
                let is_damaged = matches!(source.notes(), [Note::Damaged(_), ..]);
                assert_eq!(is_damaged, len < frames, "{len}");
            }
            (_, opened) => panic!("{len}: {opened:?}"),
        }
    }
}

#[test]
fn a_pipe_can_bring_a_flac_file() {
    let path = clip_path("stereo16.flac");
    let file = media::open(&path).expect("it opens");
    let bytes = fs::read(&path).expect("clip");
    let piped = media::spool(&bytes[..]).expect("it opens");
    assert_eq!(piped.stored(), file.stored());
    // What does not start like one is refused before all of it is read.
    let endless = std::io::repeat(b'f');
    let error = media::spool(endless).expect_err("not FLAC");
    assert!(matches!(error.kind, ErrorKind::UnknownFormat), "{error}");
}

/// Its frames would have to go into a container, which can't be done yet.
#[test]
fn a_flac_file_is_not_copied_into_other_files() {
    let file = FlacFile::new();
    let frame = file.frame(Number::Sample(0), &[&count(0, 100)]);
    let folder = Folder::with("talk.flac", &file.of(&[frame]));
    let source = folder.open("talk.flac");
    let only = |kind: &ErrorKind| matches!(kind, ErrorKind::OtherFormat(Format::Flac));
    for name in ["new.mp4", "new.mkv", "new.webm", "new.mov"] {
        let error = source.range(..).plan(folder.path(name));
        let error = error.expect_err("not yet");
        assert!(only(&error.kind), "{error:?}");
        assert!(!folder.path(name).exists());
    }
    let error = Container::of_source(&source).expect_err("not yet");
    assert!(only(&error.kind), "{error:?}");
}
