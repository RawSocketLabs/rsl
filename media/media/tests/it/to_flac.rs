//! Makes FLAC files. What they hold has to be what a WAV file made of the same source holds.

use std::fs::{self, OpenOptions};

use crypto_legacy::digest::md5::Md5;
use media::media_flac::{ChannelMask, EncodeError, StreamInfo};
use media::{Caveat, Codec, Container, Conversion, ErrorKind, Flac, Refusal, Selection, Stored};

use crate::clip::{Clip, element};
use crate::cut::select;
use crate::flac::clip_path;
use crate::flac_file::{FlacFile, Number, count};
use crate::movie::{Movie, Sample, Strip};
use crate::plan::Folder;
use crate::to_wav::{converted, silence, written};
use crate::tracks_to_wav::matroska;
use crate::wav::{PCM, chunk, extensible, file, format, long};

/// What a file says about itself.
fn stored(source: &media::Source) -> &Flac {
    match source.stored() {
        Stored::Flac(stored) => stored,
        _ => panic!("not FLAC"),
    }
}

/// The new FLAC file of this selection, once it was compared with the WAV file of it, and what was said about it.
#[track_caller]
fn made(selection: &Selection<'_>) -> (Flac, Vec<Caveat>) {
    let folder = tempfile::tempdir().expect("temporary folder");
    let path = folder.path().join("new.flac");
    let conversion = selection.convert(&path).expect("it can be done");
    assert_eq!(conversion.size(), None);
    conversion.run().expect("it runs");
    let new = media::open(&path).expect("it opens");
    let wav = selection.convert_as(Container::Wav).expect("so can this");
    let wav_bytes = written(&wav);

    // Its checksum is that of its sound, or a caveat would say so.
    let again = converted(&new);
    // The only tag that is there says which speakers it is for, and is not copied as it is.
    let tag = |caveat: &Caveat| matches!(caveat, Caveat::NotCopied { name, .. } if name == "Vorbis comment");
    let has_tag = again.caveats().iter().all(tag) && !again.caveats().is_empty();
    assert_eq!(has_tag, stored(&new).speakers.is_some());
    assert!(
        has_tag || again.caveats().is_empty(),
        "{:?}",
        again.caveats()
    );
    let again = written(&again);
    assert!(again.data == wav_bytes.data, "not the same sound");
    assert_eq!(new.notes().len(), usize::from(has_tag));
    assert_eq!(new.tracks(), [conversion.track().clone()]);
    assert_eq!(conversion.range(), wav.range());

    let info = &stored(&new).info;
    if info.bits.is_multiple_of(8) && info.bits > 8 {
        let mut md5 = Md5::new();
        md5.update(&wav_bytes.data).expect("short");
        assert_eq!(info.md5, Some(md5.finalize().into_bytes()));
    }
    let sizes = info.min_frame.zip(info.max_frame);
    assert!(sizes.is_some_and(|(min, max)| 0 < min && min <= max));

    // Through a pipe it is the same, but for what is only known at the end.
    let whole = fs::read(&path).expect("it is there");
    let piped = piped(
        &selection
            .convert_as(Container::Flac)
            .expect("it can be done"),
    );
    let after = StreamInfo::AT + 34;
    assert!(piped[after..] == whole[after..], "another file");
    let spooled = media::spool(&piped[..]).expect("it opens");
    let mut expected = *info;
    (expected.min_frame, expected.max_frame, expected.md5) = (None, None, None);
    assert_eq!(stored(&spooled).info, expected);

    (stored(&new).clone(), conversion.caveats().to_vec())
}

fn piped(conversion: &Conversion<Container>) -> Vec<u8> {
    let mut out = Vec::new();
    conversion.write(&mut out).expect("written");
    out
}

/// The same for all of a file.
#[track_caller]
fn made_of(clip: &Clip) -> (Flac, Vec<Caveat>) {
    let folder = Folder::with("clip", clip);
    made(&select(&folder.open("clip"), None, None))
}

#[track_caller]
fn refusal(clip: &Clip) -> Refusal {
    let folder = Folder::with("clip", clip);
    let error = folder.open("clip").convert_as(Container::Flac);
    match error.expect_err("it can't be done").kind {
        ErrorKind::Refused { reason, .. } => reason,
        kind => panic!("not refused: {kind:?}"),
    }
}

/// ffmpeg made these and put a checksum into them, which the new ones have too.
#[test]
fn flac_becomes_flac() {
    for (name, bits) in [
        ("stereo16.flac", 16),
        ("stereo24.flac", 24),
        ("stereo32.flac", 32),
        ("surround.flac", 16),
    ] {
        let source = media::open(clip_path(name)).expect("it opens");
        let old = stored(&source);
        let (new, _) = made(&select(&source, None, None));
        assert_eq!((new.info.md5, new.info.bits), (old.info.md5, bits));
        assert_eq!(
            (new.info.rate, new.info.samples),
            (old.info.rate, old.info.samples)
        );
        assert_eq!(new.speakers, old.speakers, "{name}");
    }
}

/// Everything that sound is decoded from.
#[test]
fn every_source_becomes_flac() {
    let blocks = chunk(
        *b"data",
        &(0..30_000)
            .map(|n: u16| n.to_le_bytes()[0])
            .collect::<Vec<_>>(),
    );
    for (clip, bits) in [
        (file(&[format(1, 1, 8000, 1, 8), blocks.clone()]), 8),
        (file(&[format(1, 2, 44_100, 4, 16), blocks.clone()]), 16),
        (file(&[format(1, 1, 96_000, 3, 24), blocks.clone()]), 24),
        (file(&[format(1, 5, 1, 20, 32), blocks]), 32),
        (Clip::load("tone.pcm.mp4"), 24),
        (
            matroska("A_PCM/INT/BIG", &[], (1000.0, 16), &[(0, &[1; 400])]),
            16,
        ),
    ] {
        let (new, _) = made_of(&clip);
        assert_eq!(new.info.bits, bits);
    }
}

/// A block has 4096 samples. The last is shorter, unless there is none.
#[test]
fn a_file_has_every_sample_that_was_asked_for() {
    let samples = (0..20_000_u16).flat_map(|n| n.wrapping_mul(7919).to_le_bytes());
    let data = chunk(*b"data", &samples.collect::<Vec<_>>());
    let folder = Folder::with("a.wav", &file(&[format(1, 1, 1000, 2, 16), data]));
    let source = folder.open("a.wav");
    for len in [1, 2, 4095, 4096, 4097, 8192, 12_289, 19_999] {
        let (new, caveats) = made(&select(&source, Some(1), Some(len)));
        assert_eq!((new.info.samples, caveats), (Some(len), vec![]));
        // As section 9.1.1 of RFC 9639 wants them, also if the only one is shorter.
        assert_eq!((new.info.min_block, new.info.max_block), (4096, 4096));
    }
}

/// Everything after a missing part stays where it was.
#[test]
fn what_is_missing_is_silent() {
    let file = FlacFile::new();
    let mut frames = file.counting(10);
    frames.drain(2..5);
    let (new, caveats) = made_of(&file.of(&frames));
    assert_eq!(new.info.samples, Some(1000));
    assert_eq!(caveats, [silence(200, 300)]);

    // More than is written at once.
    let mut file = FlacFile::new();
    (file.samples, file.blocks) = (11 * 0xFFFF, (0xFFFF, 0xFFFF));
    let frames = [0, 1, 2, 8, 9, 10].map(|number| {
        let samples = vec![-5; 0xFFFF];
        file.frame(Number::Frame(number), &[&samples])
    });
    let (new, caveats) = made_of(&file.of(&frames));
    assert_eq!(new.info.samples, Some(11 * 0xFFFF));
    let silence = |caveat: &Caveat| matches!(caveat, Caveat::Silence { .. });
    assert_eq!(caveats.iter().filter(|caveat| silence(caveat)).count(), 1);
}

/// A FLAC file only says it if they are not the usual ones.
#[test]
fn speakers_are_kept_or_assumed() {
    let of = |format| made_of(&file(&[format, chunk(*b"data", &[0; 96])]));
    let assumed = Caveat::SpeakersAssumed { track: 0 };
    for (channels, mask, expected) in [
        (1, 0x4, None),
        (2, 0x3, None),
        (2, 0x600, Some(0x600)),
        // One channel is for no speaker.
        (2, 0x1, Some(0x1)),
        (3, 0x7, None),
        (3, 0xB, Some(0xB)),
        (4, 0x33, None),
        (8, 0x63F, None),
    ] {
        let (new, caveats) = of(extensible(channels, 2, 16, mask, PCM));
        assert_eq!(new.speakers, expected.map(ChannelMask), "{mask:#X}");
        assert_eq!(caveats, [], "{mask:#X}");
    }
    // The source does not say it.
    for format in [
        extensible(3, 2, 16, 0, PCM),
        extensible(8, 2, 16, 0, PCM),
        format(1, 6, 8000, 12, 16),
    ] {
        let (new, caveats) = of(format);
        assert_eq!((new.speakers, caveats), (None, vec![assumed.clone()]));
    }
    // These are always the same.
    for format in [format(1, 1, 8000, 2, 16), format(1, 2, 8000, 4, 16)] {
        let (new, caveats) = of(format);
        assert_eq!((new.speakers, caveats), (None, vec![]));
    }

    // A FLAC file that says nothing means the usual ones, in another container too.
    let mut flac = FlacFile::new();
    flac.channels = 3;
    let samples = count(0, 100);
    let frame = flac.frame(Number::Frame(0), &[&samples, &samples, &samples]);
    flac.samples = 100;
    let (new, caveats) = made_of(&flac.of(std::slice::from_ref(&frame)));
    assert_eq!((new.speakers, caveats), (None, vec![]));
    let private = element(&[0x63, 0xA2], &FlacFile::start(&[(0, flac.info())]));
    let clip = matroska("A_FLAC", &private, (1000.0, 16), &[(0, &frame)]);
    let clip = clip.patch(&element(&[0x9F], &[2]), &element(&[0x9F], &[3]));
    let (new, caveats) = made_of(&clip);
    assert_eq!((new.speakers, caveats), (None, vec![]));

    // Of a track that is not the first.
    let assumed = |caveat: &Caveat| matches!(caveat, Caveat::SpeakersAssumed { .. });
    for (channels, expected) in [(2, vec![]), (3, vec![Caveat::SpeakersAssumed { track: 1 }])] {
        let packets = vec![Sample::new(0, 100, 200 * usize::from(channels))];
        let tracks = [
            Strip::video(1000, [100]),
            Strip::sound(*b"sowt", 1000, packets),
        ];
        let clip = Movie::new(1000, tracks).clip();
        // How many channels there are, and that a sample has 16 bits.
        let clip = clip.patch(&[0, 2, 0, 16], &[0, channels, 0, 16]);
        let (_, caveats) = made_of(&clip);
        let caveats: Vec<_> = caveats.into_iter().filter(assumed).collect();
        assert_eq!(caveats, expected, "{channels} channels");
    }
}

#[test]
fn what_flac_can_not_hold_is_refused() {
    let of = |format| refusal(&file(&[format, chunk(*b"data", &[0; 1800])]));
    for (format, part) in [
        (format(1, 1, 1 << 20, 2, 16), "rate"),
        (format(1, 9, 8000, 18, 16), "number of channels"),
        (format(1, 300, 8000, 600, 16), "number of channels"),
    ] {
        let expected = Refusal::Flac(EncodeError::Format(part));
        assert_eq!(of(format), expected);
    }
    let text = Refusal::Flac(EncodeError::Format("rate")).to_string();
    assert_eq!(text, "FLAC can not have this rate");
    let (new, _) = made_of(&file(&[
        format(1, 1, (1 << 20) - 1, 2, 16),
        chunk(*b"data", &[1; 100]),
    ]));
    assert_eq!(new.info.rate, 1_048_575);

    // If it is a track, that is said too.
    let clip = matroska("A_PCM/INT/LIT", &[], (1_048_576.0, 16), &[(0, &[1; 400])]);
    let folder = Folder::with("clip", &clip);
    let error = folder.open("clip").convert_as(Container::Flac);
    let error = error.expect_err("it can't be done").kind;
    assert!(matches!(error, ErrorKind::Refused { track: Some(0), .. }));
}

/// The file could not say how many there are. No byte of this much sound is on the disk, or read to plan a file.
#[test]
fn more_samples_than_flac_can_count_are_refused() {
    let most = (1 << 36) - 1;
    for (samples, is_fine) in [(most, true), (most + 1, false)] {
        let start = long(format(1, 1, 8000, 1, 8), samples, samples, &[]);
        let folder = Folder::with("long.wav", &start);
        let file = OpenOptions::new().write(true).open(folder.path("long.wav"));
        let len = (start.0.len() + samples) as u64;
        file.and_then(|file| file.set_len(len)).expect("extended");
        let source = folder.open("long.wav");
        match source.convert_as(Container::Flac) {
            Ok(new) => {
                let info = new.track().length.expect("it is known").span().ticks;
                assert_eq!((info, is_fine), (samples as u64, true));
            }
            Err(error) => {
                let expected = Refusal::Flac(EncodeError::TooLong);
                assert!(!is_fine);
                assert!(
                    matches!(error.kind, ErrorKind::Refused { reason, .. } if reason == expected)
                );
            }
        }
    }
}

#[test]
fn a_new_file_as_text() {
    let source = media::open(clip_path("stereo24.flac")).expect("it opens");
    let folder = tempfile::tempdir().expect("temporary folder");
    let to = folder.path().join("new.flac");
    let conversion = source.convert(&to).expect("it can be done");
    let expected = format!(
        "{}  FLAC  0:00.040\n  0  audio  FLAC  48000 Hz, 2 channels, 24 bits  0:00.040\n\
         converts {}\nnot copied: Vorbis comment\n",
        to.display(),
        clip_path("stereo24.flac").display()
    );
    assert_eq!(conversion.to_string(), expected);
    assert_eq!(conversion.track().setups[0].codec, Codec::Flac);

    let error = source.plan(&to).expect_err("no copy");
    assert!(matches!(error.kind, ErrorKind::NeedsConversion));
    let assumed = Caveat::SpeakersAssumed { track: 1 }.to_string();
    let expected = "speakers assumed: track 1 does not say which its channels are for, and the new file plays them on the usual ones";
    assert_eq!(assumed, expected);
}

#[test]
fn a_source_that_changes_is_noticed() {
    let file = FlacFile::new();
    let folder = Folder::with("talk.flac", &file.of(&file.counting(10)));
    let to = folder.path("new.flac");
    let conversion = folder
        .open("talk.flac")
        .convert(&to)
        .expect("it can be done");
    let Clip(shorter) = file.of(&file.counting(9));
    fs::write(folder.path("talk.flac"), shorter).expect("written");
    let error = conversion.run().expect_err("it changed");
    assert!(matches!(error.kind, ErrorKind::Changed), "{error:?}");
    assert!(!to.exists());
}
