//! Plans and files agree on sample counts and the position of the last page.

use std::fs;
use std::io;
use std::time::Duration;

use media::media_ogg::{Event, Page, Reader, Step};
use media::media_opus::EncodeError;
use media::media_wav::{Format, Layout};
use media::{Action, Container, ErrorKind, Refusal, Source};

use crate::clip::Clip;
use crate::flac::clip_path;
use crate::flac_file::FlacFile;
use crate::opus_to_wav::time;
use crate::plan::Folder;
use crate::to_wav::{converted, written};

const MONO: Format = Format {
    rate: 48_000,
    channels: 1,
    bits: 16,
    speakers: Some(4),
};

const OPUS: Container = Container::OggOpus { bitrate: None };

fn wav(format: Format, count: usize) -> Source {
    let layout = Layout::new(format, count as u64).expect("format");
    let mut data = layout.start();
    let full = 1_i32 << (format.bits - 1);
    let mut left = vec![0; count];
    for (i, sample) in left.iter_mut().enumerate() {
        *sample = if i % 48 < 24 {
            full.wrapping_sub(1)
        } else {
            full.wrapping_neg()
        };
    }
    let right = vec![0; count];
    let channels = (0..format.channels).map(|n| if n == 0 { &left[..] } else { &right[..] });
    layout.put(channels, &mut data).expect("samples");
    data.extend_from_slice(layout.end());
    media::spool(&data[..]).expect("WAV")
}

fn pages(data: &[u8]) -> Vec<Page> {
    let mut reader = Reader::new(data.len() as u64);
    let mut pages = Vec::new();
    loop {
        match reader.read(0, data).expect("Ogg") {
            Step::Event(Event::Stream(stream)) if stream.index == 0 && pages.is_empty() => {}
            Step::Event(Event::Page(page)) => {
                assert_eq!(page.number as usize, pages.len());
                assert!(!page.is_after_gap && !page.is_after_broken && !page.goes_on);
                pages.push(page);
            }
            Step::Done => return pages,
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[track_caller]
fn check(format: Format, count: usize, bitrate: Option<u32>, expected: &[(usize, u64)]) {
    let source = wav(format, count);
    let plan = source
        .convert_as(Container::OggOpus { bitrate })
        .expect("plan");
    let mut data = Vec::new();
    plan.write(&mut data).expect("written");
    assert_eq!(plan.size(), Some(data.len() as u64));
    let pages = pages(&data);
    assert_eq!(pages.len(), 2 + expected.len());
    for header in &pages[..2] {
        assert_eq!(header.packets.len(), 1);
        assert_eq!(header.position, Some(0));
        assert!(!header.is_last);
    }
    let bytes = u64::from(bitrate.unwrap_or(64_000 * u32::from(format.channels)) / 400);
    for (i, (page, &(packets, end))) in pages[2..].iter().zip(expected).enumerate() {
        assert_eq!(page.packets.len(), packets);
        assert!(page.packets.iter().all(|p| p.stored_len() == bytes));
        assert_eq!(page.position, Some(end));
        assert_eq!(page.is_last, i + 1 == expected.len());
    }
    let new = media::spool(&data[..]).expect("reopened");
    assert_eq!(new.tracks(), [plan.track().clone()]);
    let decoded = written(&converted(&new));
    assert_eq!(decoded.data.len(), count * usize::from(format.channels) * 2);
    if count >= 960 {
        check_level(&decoded.data, format.channels, count);
    }
}

#[track_caller]
fn check_level(data: &[u8], channels: u16, count: usize) {
    // Only the first channel carries a full-scale square wave.
    let average = |channel: usize| {
        let values = data
            .as_chunks::<2>()
            .0
            .iter()
            .skip(channel)
            .step_by(usize::from(channels));
        let sum: u64 = values
            .map(|pair| u64::from(i16::from_le_bytes(*pair).unsigned_abs()))
            .sum();
        sum / count as u64
    };
    let left = average(0);
    assert!(left > 16_000, "{channels} channels, left {left}");
    if channels == 2 {
        let right = average(1);
        assert!(
            right < left / 10,
            "{channels} channels, left {left}, right {right}"
        );
    }
}

#[test]
fn overlap_and_final_page_are_trimmed_to_the_sample() {
    for count in [1, 839, 840, 841, 959, 960, 961] {
        check(
            MONO,
            count,
            None,
            &[((count + 120).div_ceil(960), count as u64 + 120)],
        );
    }
    check(MONO, 47_880, None, &[(50, 48_000)]);
    check(MONO, 47_881, None, &[(50, 48_000), (1, 48_001)]);
    check(MONO, 48_000, None, &[(50, 48_000), (1, 48_120)]);
}

#[test]
fn lacing_counts_terminators_and_limits_the_highest_rates() {
    for bytes in [254, 255, 256, 510] {
        check(MONO, 960, Some(bytes * 400), &[(2, 1_080)]);
    }
    check(MONO, 40_200, Some(510_000), &[(42, 40_320)]);
    check(MONO, 40_201, Some(510_000), &[(42, 40_320), (1, 40_321)]);
}

#[test]
fn stereo_and_the_full_range_of_integer_samples() {
    for bits in [8, 16, 24, 32] {
        check(
            Format {
                channels: 2,
                bits,
                speakers: Some(3),
                ..MONO
            },
            1_800,
            None,
            &[(2, 1_920)],
        );
    }
}

#[test]
fn the_same_plan_can_go_to_a_pipe_and_a_file() {
    let source = media::open(clip_path("stereo24.flac")).expect("FLAC");
    let part = source.keep([0]).range(time(211)..time(1_055));
    let plan = part
        .convert_as(Container::OggOpus {
            bitrate: Some(96_000),
        })
        .expect("plan");
    assert_eq!(
        plan.range(),
        Some(&(Duration::from_nanos(4_395_833)..Duration::from_nanos(21_979_167)))
    );
    let mut data = Vec::new();
    plan.write(&mut data).expect("pipe");
    let folder = tempfile::tempdir().expect("temporary folder");
    let to = folder.path().join("news");
    plan.named(&to).expect("named").run().expect("written");
    assert_eq!(fs::read(&to).expect("file"), data);
    let new = media::open(&to).expect("Opus");
    assert_eq!(written(&converted(&new)).data.len(), 844 * 4);

    // An Opus input is decoded and trimmed before the next encoder sees it.
    for name in ["again.OpUs", "again.OGG"] {
        let path = folder.path().join(name);
        assert!(matches!(
            new.plan(&path).expect_err("no copy").kind,
            ErrorKind::NeedsConversion
        ));
        let plan = new.convert(&path).expect("extension");
        plan.run().expect("another generation");
        let again = media::open(&path).expect("Opus");
        assert_eq!(again.tracks(), [plan.track().clone()]);
        assert_eq!(written(&converted(&again)).data.len(), 844 * 4);
    }
}

#[test]
fn refuses_incompatible_sound_before_writing() {
    let refused = |format, bitrate| {
        let error = wav(format, 960)
            .convert_as(Container::OggOpus { bitrate })
            .expect_err("refused");
        match error.kind {
            ErrorKind::Refused { reason, .. } => reason,
            kind => panic!("unexpected {kind:?}"),
        }
    };
    for rate in [7_999, 384_001] {
        assert_eq!(
            refused(Format { rate, ..MONO }, None),
            Refusal::OpusRate(rate)
        );
    }
    for (channels, speakers) in [(1, 8), (2, 12), (3, 7)] {
        assert_eq!(
            refused(
                Format {
                    channels,
                    speakers: Some(speakers),
                    ..MONO
                },
                None
            ),
            Refusal::OpusChannels
        );
    }
    assert_eq!(
        refused(MONO, Some(64_001)),
        Refusal::OpusEncode(EncodeError::Bitrate)
    );
    assert_eq!(
        refused(
            Format {
                channels: 2,
                speakers: Some(3),
                ..MONO
            },
            Some(24_000)
        ),
        Refusal::OpusEncode(EncodeError::Bitrate)
    );
}

#[test]
fn writing_errors_keep_their_cause() {
    let plan = wav(MONO, 2_400).convert_as(OPUS).expect("plan");
    let mut tiny = [0; 128];
    let error = plan.write(&mut tiny[..]).expect_err("short write");
    assert_eq!(error.action, Action::Write);
    assert!(
        matches!(error.kind, ErrorKind::Io(ref cause) if cause.kind() == io::ErrorKind::WriteZero)
    );
}

#[test]
fn a_missing_frame_is_filled_before_packetizing() {
    let file = FlacFile {
        rate: 48_000,
        ..FlacFile::new()
    };
    let mut frames = file.counting(10);
    frames.remove(4);
    let Clip(data) = file.of(&frames);
    let source = media::spool(&data[..]).expect("FLAC");
    let expected = converted(&source);
    let plan = source.convert_as(OPUS).expect("Opus");
    assert_eq!(plan.caveats(), expected.caveats());
    assert!(
        plan.caveats()
            .iter()
            .any(|c| matches!(c, media::Caveat::Silence { .. }))
    );
    let mut out = Vec::new();
    plan.write(&mut out).expect("written");
    let new = media::spool(&out[..]).expect("reopened");
    assert_eq!(written(&converted(&new)).data.len(), 1_000 * 2);

    // The gap in the FLAC file splits one encoder block into three pieces.
    // Feeding the whole block as WAV must give identical coded audio.
    let mut padded = Vec::new();
    expected.write(&mut padded).expect("WAV");
    let wave = media::spool(&padded[..]).expect("reopened WAV");
    let mut again = Vec::new();
    wave.convert_as(OPUS)
        .expect("from WAV")
        .write(&mut again)
        .expect("written");
    let payload = |data: &[u8]| {
        pages(data)
            .into_iter()
            .skip(2)
            .flat_map(|page| page.packets)
            .flat_map(|packet| {
                packet
                    .ranges()
                    .flat_map(|range| {
                        let start = usize::try_from(range.start).expect("offset");
                        let end = usize::try_from(range.end).expect("offset");
                        data[start..end].iter().copied()
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(payload(&out), payload(&again));
}

#[test]
fn a_changed_source_leaves_no_file() {
    let file = FlacFile {
        rate: 48_000,
        ..FlacFile::new()
    };
    let folder = Folder::with("talk.flac", &file.of(&file.counting(10)));
    let to = folder.path("new.opus");
    let plan = folder.open("talk.flac").convert(&to).expect("plan");
    let Clip(shorter) = file.of(&file.counting(9));
    fs::write(folder.path("talk.flac"), shorter).expect("written");
    let error = plan.run().expect_err("source changed");
    assert!(matches!(error.kind, ErrorKind::Changed), "{error:?}");
    assert!(!to.exists());
}

#[test]
fn precision_describes_the_input_only() {
    use crate::wav::{PCM, chunk, extensible, file};
    let format = extensible(1, 4, 24, 4, PCM);
    let Clip(data) = file(&[format, chunk(*b"data", &[0; 256])]);
    let plan = media::spool(&data[..])
        .expect("WAV")
        .convert_as(OPUS)
        .expect("plan");
    assert_eq!(
        plan.caveats(),
        [media::Caveat::SampleSize {
            counted: 24,
            stored: 32
        }]
    );
    let sound = plan.track().setups[0].sound.as_ref().expect("audio");
    assert_eq!(sound.bits, None);
}

#[test]
fn resampling_preserves_the_original_rate_in_the_header_and_plays_at_48_khz() {
    for (rate, count, output) in [
        (8_000, 1, 6),
        (11_025, 441, 1_920),
        (16_000, 312, 936),
        (32_000, 101, 152),
        (44_100, 44_100, 48_000),
        (47_999, 12_345, 12_345),
        (96_000, 3, 2),
        (192_000, 6, 2),
        (384_000, 1, 1),
        (384_000, 3_840, 480),
    ] {
        let source = wav(Format { rate, ..MONO }, count);
        let plan = source.convert_as(OPUS).expect("plan");
        assert_eq!(
            plan.caveats(),
            [media::Caveat::Resampled {
                track: 0,
                from: rate,
                to: 48_000
            }]
        );
        assert_eq!(
            plan.track().setups[0].sound.as_ref().expect("sound").rate,
            Some(48_000.0)
        );

        let mut data = Vec::new();
        plan.write(&mut data).expect("written");
        assert_eq!(plan.size(), Some(data.len() as u64));
        let pages = pages(&data);
        let header = pages[0].packets[0].ranges().next().expect("OpusHead");
        let start = usize::try_from(header.start).expect("offset");
        let end = usize::try_from(header.end).expect("offset");
        let head = media::media_opus::Head::read(&data[start..end]).expect("OpusHead");
        assert_eq!(head.input_rate, rate);
        assert_eq!(
            pages.last().expect("last page").position,
            Some(output as u64 + u64::from(head.skip))
        );
        let new = media::spool(&data[..]).expect("reopened");
        assert_eq!(new.tracks(), [plan.track().clone()]);
        assert_eq!(
            written(&converted(&new)).data.len(),
            output * 2,
            "input at {rate} Hz"
        );
    }
}

#[test]
fn an_audio_cut_is_chosen_on_the_input_clock() {
    let source = wav(
        Format {
            rate: 44_100,
            channels: 2,
            speakers: Some(3),
            ..MONO
        },
        4_410,
    );
    let range = Duration::from_millis(10)..Duration::from_millis(50);
    let plan = source.range(range.clone()).convert_as(OPUS).expect("part");
    assert_eq!(plan.range(), Some(&range));
    assert!(
        plan.to_string()
            .contains("resampled track 0 from 44100 Hz to 48000 Hz")
    );
    let mut data = Vec::new();
    plan.write(&mut data).expect("written");
    let new = media::spool(&data[..]).expect("reopened");
    let decoded = written(&converted(&new));
    assert_eq!(decoded.data.len(), 1_920 * 4);
    check_level(&decoded.data, 2, 1_920);
}

#[test]
fn resampling_a_flac_gap_uses_the_same_clock_as_the_surrounding_audio() {
    let file = FlacFile {
        rate: 44_100,
        ..FlacFile::new()
    };
    let mut frames = file.counting(10);
    frames.remove(4);
    let Clip(data) = file.of(&frames);
    let source = media::spool(&data[..]).expect("FLAC");
    let plan = source.convert_as(OPUS).expect("plan");
    assert!(plan.caveats().contains(&media::Caveat::Resampled {
        track: 0,
        from: 44_100,
        to: 48_000
    }));
    assert!(
        plan.caveats()
            .iter()
            .any(|c| matches!(c, media::Caveat::Silence { .. }))
    );
    let mut out = Vec::new();
    plan.write(&mut out).expect("written");
    let new = media::spool(&out[..]).expect("reopened");
    assert_eq!(written(&converted(&new)).data.len(), 1_088 * 2);
}
