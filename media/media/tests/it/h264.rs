//! Decoded video written back to MP4 and Matroska.

use std::fs;
use std::time::Duration;

use media::{Codec, Container, ErrorKind, Kind, Refusal, Stored};
use media_h264::{Sets, Setup, Units};

use crate::clip::{Clip, atom, words};
use crate::movie::{Movie, Sample, Strip};
use crate::plan::Folder;

const MP4: Container = Container::Mp4 { fragments: None };

#[test]
fn b_pictures_become_ordered_samples_and_each_plan_is_repeatable() {
    let input = media::open(Clip::path("talk.mp4")).unwrap();
    let plan = input.h264().key_interval(17).plan_as(MP4).unwrap();
    assert!(plan.to_string().contains("encodes track 0"));
    assert_eq!(plan.tracks(), &[0]);
    assert_eq!(plan.hidden(), []);
    assert_eq!(plan.result().tracks().len(), 1);
    assert_eq!(plan.result().tracks()[0].kind, Kind::Video);
    assert_eq!(plan.result().tracks()[0].setups[0].codec, Codec::H264);
    let mut bytes = Vec::new();
    plan.write(&mut bytes).unwrap();
    let mut second = Vec::new();
    plan.clone().write(&mut second).unwrap();
    assert_eq!(bytes, second);
    assert_eq!(bytes.len() as u64, plan.result().size());
    let read = media::spool(&bytes[..]).unwrap();
    let Stored::Mp4(movie) = read.stored() else {
        panic!()
    };
    let setup = movie.tracks[0].entries[0]
        .get(media_isobmff::Code::AVCC)
        .unwrap();
    let setup = Setup::new(setup).unwrap();
    let mut sets = Sets::new();
    for set in setup.sets {
        sets.add(&set).unwrap();
    }
    assert_eq!(movie.samples.len(), 1);
    let packets: Vec<_> = movie.samples[0].packets().collect();
    assert_eq!(packets.len(), 60);
    for (i, packet) in packets.into_iter().enumerate() {
        assert_eq!(packet.pts, Some(i64::try_from(i).unwrap() * 1001));
        assert_eq!(packet.dts, packet.pts);
        assert_eq!(packet.duration, Some(1001));
        assert_eq!(packet.key, i % 17 == 0);
        let range = packet.payload.ranges().next().unwrap();
        let data =
            &bytes[usize::try_from(range.start).unwrap()..usize::try_from(range.end).unwrap()];
        let unit = Units::sized(data, setup.size_len).next().unwrap().unwrap();
        let slice = sets.slice(&unit).unwrap();
        assert_eq!(slice.idr.is_some(), packet.key);
    }
}

#[test]
fn read_each_supported_container_and_codec() {
    for name in [
        "talk.mkv",
        "talk.frag.mp4",
        "talk.webm",
        "turn.mp4",
        "av1.webm",
    ] {
        let source = media::open(Clip::path(name)).unwrap();
        let plan = source
            .h264()
            .key_interval(7)
            .plan_as(Container::Matroska)
            .unwrap_or_else(|e| panic!("{name} {e:?}"));
        let mut bytes = Vec::new();
        plan.write(&mut bytes).unwrap();
        let read = media::spool(&bytes[..]).unwrap();
        let frames = crate::remux::frames(&bytes);
        let deep = matches!(name, "turn.mp4" | "av1.webm");
        assert_eq!(frames.len(), if deep { 20 } else { 60 }, "{name}");
        assert_eq!(
            plan.caveats().iter().any(|note| matches!(
                note,
                media::Caveat::VideoDepth {
                    track: 0,
                    bits: (10, 10)
                }
            )),
            deep
        );
        for (index, (_, pts, duration, key, _)) in frames.iter().enumerate() {
            let at = |i: usize| {
                let i = u64::try_from(i).unwrap() + if name == "talk.frag.mp4" { 2 } else { 0 };
                if deep {
                    i * 100_000_000
                } else {
                    ((i * 1001 + 15) / 30) * 1_000_000
                }
            };
            assert_eq!(pts.unwrap().unsigned_abs(), at(index), "{name} at {index}");
            assert_eq!(
                *duration,
                Some(at(index + 1) - at(index)),
                "{name} at {index}"
            );
            assert_eq!(*key, index % 7 == 0);
        }
        assert_eq!(read.tracks().len(), 1);
        assert_eq!(read.tracks()[0].setups[0].codec, Codec::H264);
    }
}

fn variable() -> Strip {
    let format = media_picture::Format::new(32, 18, media_picture::Layout::Yuv420, 8);
    let mut encoder = media_h264::Encoder::variable(format, (1000, 20), 20).unwrap();
    let mut track = Strip::video(1000, [40, 20, 60, 40])
        .with_size(32, 18)
        .with_codec(*b"avc1", &atom(*b"avcC", encoder.setup()));
    for (frame, &level) in track.samples.iter_mut().zip(&[32_u8, 80, 128, 176]) {
        let mut picture =
            media_picture::Frame::<u8>::new(format, media_picture::Edges::default(), 10_000)
                .unwrap();
        for i in 0..3 {
            for row in picture.stored_mut(i).rows_mut() {
                row.fill(if i == 0 { level } else { 128 });
            }
        }
        encoder.encode(&picture.into(), &mut frame.body).unwrap();
        frame.is_key = true;
    }
    track
}

#[test]
fn variable_timing_and_partial_pictures_survive_a_fragmented_cut() {
    let input = Movie::new(1000, [variable()]).clip();
    let source = media::spool(&input.0[..]).unwrap();
    let range = Duration::from_millis(10)..Duration::from_millis(133);
    let plan = source
        .range(range.clone())
        .h264()
        .key_interval(2)
        .plan_as(Container::Mp4 {
            fragments: Some(Duration::ZERO),
        })
        .unwrap();
    assert_eq!(plan.range(), Some(&range));
    assert_eq!(plan.hidden(), []);
    let mut data = Vec::new();
    plan.write(&mut data).unwrap();
    let result = media::spool(&data[..]).unwrap();
    let Stored::Mp4(stored) = result.stored() else {
        panic!()
    };
    let entry = &stored.tracks[0].entries[0];
    let setup = Setup::new(entry.get(media_isobmff::Code::AVCC).unwrap()).unwrap();
    let mut sets = Sets::new();
    for unit in setup.sets {
        sets.add(&unit).unwrap();
    }
    assert_eq!(
        sets.sequences()
            .next()
            .unwrap()
            .usability
            .as_ref()
            .unwrap()
            .timing,
        None
    );
    let mut decoder = media_h264::Decoder::new(sets, 1 << 20);
    let packets: Vec<_> = stored
        .samples
        .iter()
        .flat_map(media_isobmff::Samples::packets)
        .collect();
    assert_eq!(packets.len(), 4);
    let mut at = 0;
    for (packet, (duration, value, key)) in packets.into_iter().zip([
        (30, 32, true),
        (20, 80, false),
        (60, 128, true),
        (13, 176, false),
    ]) {
        assert_eq!(packet.pts, Some(at));
        assert_eq!(packet.dts, Some(at));
        assert_eq!(packet.duration, Some(duration));
        assert_eq!(packet.key, key);
        let payload: Vec<_> = packet
            .payload
            .ranges()
            .flat_map(|r| &data[usize::try_from(r.start).unwrap()..usize::try_from(r.end).unwrap()])
            .copied()
            .collect();
        for unit in Units::sized(&payload, setup.size_len) {
            decoder.push(&unit.unwrap(), Some(at)).unwrap();
        }
        let shown = decoder.next_picture().unwrap();
        assert_eq!(shown.time, Some(at));
        assert!(!shown.is_damaged);
        let media_picture::Picture::Eight(frame) = shown.picture else {
            panic!()
        };
        assert!(frame.plane(0).row(0)[0].abs_diff(value) <= 2);
        at += i64::try_from(duration).unwrap();
    }
    assert_eq!(at, 123);
}

#[test]
fn a_short_tail_does_not_raise_the_peak_picture_rate() {
    let input = Movie::new(1000, [variable()]).clip();
    let source = media::spool(&input.0[..]).unwrap();
    for (ms, count) in [(1, 1), (41, 2), (61, 3), (121, 4)] {
        let plan = source
            .range(..Duration::from_millis(ms))
            .h264()
            .plan_as(MP4)
            .unwrap();
        let mut data = Vec::new();
        plan.write(&mut data).unwrap();
        let file = media::spool(&data[..]).unwrap();
        let Stored::Mp4(movie) = file.stored() else {
            panic!()
        };
        let packets: Vec<_> = movie.samples[0].packets().collect();
        assert_eq!(packets.len(), count);
        assert_eq!(packets.last().unwrap().duration, Some(1));
    }
}

#[test]
fn a_changed_source_cannot_publish_the_cached_output() {
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let path = folder.path("made.mp4");
    let plan = source
        .range(..Duration::from_millis(100))
        .h264()
        .plan(&path)
        .unwrap();
    fs::write(folder.path("talk.mp4"), b"changed").unwrap();
    assert!(matches!(plan.run().unwrap_err().kind, ErrorKind::Changed));
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn matching_size_and_time_do_not_identify_a_replaced_file() {
    let folder = Folder::with_clip("talk.mp4");
    let path = folder.path("talk.mp4");
    let dest = folder.path("clip.mp4");
    let source = folder.open("talk.mp4");
    let plan = source
        .range(..Duration::from_millis(40))
        .h264()
        .plan(&dest)
        .unwrap();
    let old = fs::metadata(&path).unwrap();
    let replacement = folder.path("new");
    fs::write(&replacement, vec![0; usize::try_from(old.len()).unwrap()]).unwrap();
    fs::File::options()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_modified(old.modified().unwrap())
        .unwrap();
    fs::rename(replacement, path).unwrap();
    assert!(matches!(plan.run().unwrap_err().kind, ErrorKind::Changed));
    assert!(!dest.exists());
}

#[cfg(unix)]
#[test]
fn a_replacement_during_the_final_flush_is_reported() {
    use std::io::{self, Write};
    use std::path::PathBuf;

    struct Swap(PathBuf, PathBuf);
    impl Write for Swap {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            fs::rename(&self.0, &self.1)
        }
    }

    let folder = Folder::with_clip("talk.mp4");
    let old = folder.path("talk.mp4");
    let new = folder.path("new");
    let source = folder.open("talk.mp4");
    let plan = source
        .range(..Duration::from_millis(40))
        .h264()
        .plan_as(MP4)
        .unwrap();
    fs::write(&new, b"other contents").unwrap();
    assert!(matches!(
        plan.write(Swap(new, old)).unwrap_err().kind,
        ErrorKind::Changed
    ));
}

#[test]
fn unsupported_selections_do_not_silently_change_the_output() {
    let source = media::open(Clip::path("talk.mp4")).unwrap();
    assert!(matches!(
        source.h264().plan_as(Container::WebM).unwrap_err().kind,
        ErrorKind::VideoContainer
    ));
    assert!(matches!(
        source
            .only(Kind::Audio)
            .h264()
            .plan_as(MP4)
            .unwrap_err()
            .kind,
        ErrorKind::NoTrackOf(Kind::Video)
    ));
    let transparent = media::open(Clip::path("badge.webm")).unwrap();
    assert!(matches!(
        transparent.h264().plan_as(MP4).unwrap_err().kind,
        ErrorKind::Refused {
            reason: Refusal::VideoDisplay,
            ..
        }
    ));
}

#[test]
fn the_clean_aperture_must_be_the_whole_picture() {
    use crate::clip::words;
    for w in [32, 31, 30] {
        let clap = atom(*b"clap", &words(&[w, 1, 18, 1, 0, 1, 0, 1]));
        let track = variable().with_codec(*b"avc1", &clap);
        let input = Movie::new(1000, [track]).clip();
        let source = media::spool(&input.0[..]).unwrap();
        let result = source.h264().plan_as(MP4);
        if w == 32 {
            assert_eq!(result.unwrap().tracks(), &[0]);
        } else {
            assert!(matches!(
                result.unwrap_err().kind,
                ErrorKind::Refused {
                    reason: Refusal::VideoDisplay,
                    ..
                }
            ));
        }
    }
}

#[test]
fn matroska_chroma_positions_are_in_the_encoded_sps() {
    use crate::clip::{element, entry, matroska_with};
    use media_picture::Siting;

    let source = variable();
    let mp4 = Movie::new(1000, [source.clone()]).clip();
    let film = media::spool(&mp4.0[..]).unwrap();
    let Stored::Mp4(stored) = film.stored() else {
        panic!()
    };
    let setup = stored.tracks[0].entries[0]
        .get(media_isobmff::Code::AVCC)
        .unwrap();
    let first = &source.samples[0].body;
    let content = [
        element(&[0xe7], &[0]),
        element(&[0xa3], &[&[0x81, 0, 0, 0x80][..], first].concat()),
    ]
    .concat();
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &content);
    for (x, y, expected) in [
        (1, 2, Siting::Left),
        (2, 2, Siting::Center),
        (1, 1, Siting::TopLeft),
    ] {
        let chroma = [element(&[0x55, 0xb7], &[x]), element(&[0x55, 0xb8], &[y])].concat();
        let video = [
            element(&[0xb0], &[32]),
            element(&[0xba], &[18]),
            element(&[0x55, 0xb0], &chroma),
        ]
        .concat();
        let track = [
            entry(1, "V_MPEG4/ISO/AVC"),
            element(&[0xe0], &video),
            element(&[0x63, 0xa2], setup),
            element(&[0x23, 0xe3, 0x83], &100_000_000_u32.to_be_bytes()),
        ]
        .concat();
        let movie = matroska_with("matroska", &[track], &cluster);
        let input = media::spool(&movie.0[..]).unwrap();
        let plan = input.h264().plan_as(MP4).unwrap();
        let Stored::Mp4(output) = plan.result().stored() else {
            panic!()
        };
        let conf = output.tracks[0].entries[0]
            .get(media_isobmff::Code::AVCC)
            .unwrap();
        let mut sets = Sets::new();
        for unit in Setup::new(conf).unwrap().sets {
            sets.add(&unit).unwrap();
        }
        assert_eq!(sets.sequences().next().unwrap().format().siting, expected);
    }
}

/// Make a short AVC Matroska track with an explicit two-frame Xiph lace
/// and a third frame. Times are stored in milliseconds.
fn laced(start: i16, next: i16, delay: u32, extra: &[u8]) -> Clip {
    use crate::clip::{element, entry, matroska_with};
    let source = variable();
    let mp4 = Movie::new(1000, [source.clone()]).clip();
    let film = media::spool(&mp4.0[..]).unwrap();
    let Stored::Mp4(stored) = film.stored() else {
        panic!()
    };
    let setup = stored.tracks[0].entries[0]
        .get(media_isobmff::Code::AVCC)
        .unwrap();
    let a = &source.samples[0].body;
    let b = &source.samples[1].body;
    let c = &source.samples[2].body;
    let lace = [
        &[0x81][..],
        &start.to_be_bytes(),
        &[2, 1, u8::try_from(a.len()).unwrap()],
        a,
        b,
    ]
    .concat();
    let timed = [element(&[0xa1], &lace), element(&[0x9b], &[200])].concat();
    let single = [&[0x81][..], &next.to_be_bytes(), &[0x80], c].concat();
    let blocks = [
        element(&[0xe7], &[0]),
        element(&[0xa0], &timed),
        element(&[0xa3], &single),
    ]
    .concat();
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &blocks);
    let video = [
        element(&[0xb0], &[32]),
        element(&[0xba], &[18]),
        extra.to_vec(),
    ]
    .concat();
    let track = [
        entry(1, "V_MPEG4/ISO/AVC"),
        element(&[0xe0], &video),
        element(&[0x63, 0xa2], setup),
        element(&[0x56, 0xaa], &delay.to_be_bytes()),
        element(&[0x23, 0xe3, 0x83], &100_000_000_u32.to_be_bytes()),
    ]
    .concat();
    matroska_with("matroska", &[track], &cluster)
}

#[test]
fn declared_block_endpoints_cannot_be_stretched_or_overlapped() {
    let good = laced(0, 200, 0, &[]);
    let source = media::spool(&good.0[..]).unwrap();
    let plan = source.h264().plan_as(MP4).unwrap();
    let Stored::Mp4(stored) = plan.result().stored() else {
        panic!()
    };
    assert_eq!(stored.samples[0].packets().count(), 3);
    for (at, then, delay) in [
        (0, 400, 0),
        (0, 180, 0),
        (-100, 100, 0),
        (50, 250, 50_000_000),
    ] {
        let movie = laced(at, then, delay, &[]);
        let source = media::spool(&movie.0[..]).unwrap();
        let gap = Duration::from_millis(240)..Duration::from_millis(260);
        for h264 in [source.h264(), source.range(gap).h264()] {
            assert!(
                matches!(
                    h264.plan_as(MP4).unwrap_err().kind,
                    ErrorKind::Refused {
                        reason: Refusal::VideoTiming,
                        ..
                    }
                ),
                "{at} {then} {delay}"
            );
        }
    }
}

#[test]
fn a_decoding_only_tail_does_not_prolong_the_last_lace() {
    let clip = laced(0, 400, 0, &[]).patch(&[0x81, 1, 0x90, 0x80], &[0x81, 1, 0x90, 0x88]);
    let source = media::spool(&clip.0[..]).unwrap();
    let cut = source.range(Duration::from_millis(240)..Duration::from_millis(260));
    for video in [source.h264(), cut.h264()] {
        for to in [MP4, Container::Matroska] {
            assert!(matches!(
                video.plan_as(to),
                Err(media::Error {
                    kind: ErrorKind::Refused {
                        reason: Refusal::VideoTiming,
                        ..
                    },
                    ..
                })
            ));
        }
    }
}

#[test]
fn interlaced_stereo_and_non_flat_video_cannot_be_relabelled() {
    use crate::clip::element;
    for extra in [
        element(&[0x53, 0xb8], &[13]),
        element(&[0x76, 0x70], &element(&[0x76, 0x71], &[1])),
        element(&[0x9a], &[1]),
    ] {
        let movie = laced(0, 200, 0, &extra);
        let source = media::spool(&movie.0[..]).unwrap();
        assert!(matches!(
            source.h264().plan_as(MP4).unwrap_err().kind,
            ErrorKind::Refused {
                reason: Refusal::VideoDisplay,
                ..
            }
        ));
    }
    for (code, body, supported) in [
        (*b"fiel", &[1, 0][..], true),
        (*b"fiel", &[2, 1], false),
        (*b"fiel", &[2, 14], false),
        (*b"fiel", &[1], false),
        (*b"fiel", &[], false),
        (*b"st3d", &[0; 5], true),
        (*b"st3d", &[0, 0, 0, 0, 2], false),
        (*b"sv3d", &[0, 0, 0, 8, b'p', b'r', b'o', b'j'], false),
    ] {
        let track = variable().with_codec(*b"avc1", &atom(code, body));
        let clip = Movie::new(1000, [track]).clip();
        let source = media::spool(&clip.0[..]).unwrap();
        let plan = source.h264().plan_as(MP4);
        if supported {
            plan.unwrap().write(std::io::sink()).unwrap();
        } else {
            assert!(matches!(
                plan.unwrap_err().kind,
                ErrorKind::Refused {
                    reason: Refusal::VideoDisplay,
                    ..
                }
            ));
        }
    }
}

#[test]
fn an_unedited_final_picture_needs_a_duration() {
    let mut track = variable();
    track.samples.last_mut().unwrap().duration = 0;
    let input = Movie::new(1000, [track]).clip();
    let source = media::spool(&input.0[..]).unwrap();
    assert!(matches!(
        source.h264().plan_as(MP4).unwrap_err().kind,
        ErrorKind::Refused {
            reason: Refusal::VideoTiming,
            ..
        }
    ));
    let cut = source.range(..Duration::from_millis(120));
    let plan = cut.h264().plan_as(MP4).unwrap();
    let Stored::Mp4(stored) = plan.result().stored() else {
        panic!()
    };
    assert_eq!(stored.samples[0].packets().count(), 3);
}

#[test]
fn preserve_the_wait_before_the_first_picture_even_when_cut() {
    let video = variable().with_edits(&[[500, u32::MAX, 0x1_0000], [160, 0, 0x1_0000]]);
    let clip = Movie::new(1000, [video, Strip::pcm(32_000)]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    let range = Duration::from_millis(200)..Duration::from_millis(650);
    for (h264, wait) in [
        (source.h264(), 500_i64),
        (source.range(range.clone()).h264(), 300),
    ] {
        for to in [
            MP4,
            Container::Mp4 {
                fragments: Some(Duration::ZERO),
            },
        ] {
            let plan = h264.plan_as(to).unwrap();
            if wait == 300 {
                assert_eq!(plan.range(), Some(&range));
            }
            let start = plan.result().tracks()[0].start.unwrap();
            assert_eq!(
                start.ticks * 1000,
                wait * i64::from(start.clock.ticks_per_second())
            );
        }
        let plan = h264.plan_as(Container::Matroska).unwrap();
        let mut bytes = Vec::new();
        plan.write(&mut bytes).unwrap();
        assert_eq!(crate::remux::frames(&bytes)[0].1, Some(wait * 1_000_000));
        let end_ms = if wait == 300 { 450 } else { 660 };
        assert_eq!(
            plan.result().length().unwrap().span().to_duration(),
            Duration::from_millis(end_ms)
        );
    }
}

/// Movies can use different timescales for the same exact edits.
pub(super) fn compare_edits(kept: &media_isobmff::Track, track: &media_isobmff::Track) {
    assert_eq!(kept.timing.edits.len(), track.timing.edits.len());
    for (a, b) in kept.timing.edits.iter().zip(&track.timing.edits) {
        assert_eq!(std::mem::discriminant(a), std::mem::discriminant(b));
        assert_eq!(a.start(), b.start());
        match (a.length(), b.length()) {
            (Some(a), Some(b)) => assert_eq!(
                u128::from(a.ticks) * u128::from(b.clock.ticks_per_second()),
                u128::from(b.ticks) * u128::from(a.clock.ticks_per_second()),
                "track {}",
                track.id
            ),
            (None, None) => {}
            _ => panic!("different lengths {a:?} {b:?}"),
        }
    }
}

/// Read every byte, then remove file offsets and track order from the comparison.
pub(super) fn audio_packets(
    movie: &media::Mp4,
    track: usize,
    file: &[u8],
) -> Vec<(media_types::Packet, Vec<u8>)> {
    let sample = &movie.samples[track];
    sample
        .packets()
        .map(|mut packet| {
            let data = packet
                .payload
                .ranges()
                .flat_map(|r| {
                    &file[usize::try_from(r.start).unwrap()..usize::try_from(r.end).unwrap()]
                })
                .copied()
                .collect::<Vec<_>>();
            packet.track = 0;
            packet.payload = media_types::Payload::contiguous(0, data.len() as u64).unwrap();
            (packet, data)
        })
        .collect()
}

#[test]
fn copied_audio_matches_a_separate_remux_including_preroll_and_edits() {
    for name in [
        "talk.mp4",
        "talk.frag.mp4",
        "talk.mkv",
        "talk.webm",
        "voices.mkv",
    ] {
        let input = media::open(Clip::path(name)).unwrap();
        let part = Duration::from_millis(107)..Duration::from_millis(791);
        for cut in [false, true] {
            let video = input.h264();
            let audio = input.only(Kind::Audio);
            let (selected, sound) = if cut {
                (input.range(part.clone()).h264(), audio.range(part.clone()))
            } else {
                (video, audio)
            };
            let reference = sound.plan_as(MP4).unwrap();
            let mut expected = Vec::new();
            reference.write(&mut expected).unwrap();
            let plan = selected
                .copy_audio()
                .plan_as(MP4)
                .unwrap_or_else(|e| panic!("{name}, cut {cut}: {e:?}"));
            assert!(
                plan.to_string()
                    .contains("encodes track 0 and copies track")
            );
            assert_eq!(plan.tracks()[0], 0);
            assert_eq!(&plan.tracks()[1..], reference.tracks());
            assert_eq!(plan.hidden(), reference.hidden());
            assert_eq!(plan.range(), cut.then_some(&part));
            let mut bytes = Vec::new();
            plan.write(&mut bytes).unwrap();
            let mut again = Vec::new();
            plan.clone().write(&mut again).unwrap();
            assert_eq!(again, bytes);
            let reopened = media::spool(&bytes[..]).unwrap();
            assert_eq!(reopened.tracks(), plan.result().tracks());
            let (Stored::Mp4(made), Stored::Mp4(sound)) =
                (reopened.stored(), reference.result().stored())
            else {
                panic!()
            };
            assert_eq!(made.tracks.len(), sound.tracks.len() + 1);
            for (i, track) in sound.tracks.iter().enumerate() {
                let kept = &made.tracks[i + 1];
                assert_eq!(kept.id, track.id);
                assert_eq!(kept.enabled, track.enabled);
                assert_eq!(kept.timing.clock, track.timing.clock);
                compare_edits(kept, track);
                assert_eq!(
                    audio_packets(made, i + 1, &bytes),
                    audio_packets(sound, i, &expected)
                );
            }
            let video = &made.samples[0];
            let file_at = |p: media_types::Packet| p.payload.ranges().next().unwrap().start;
            let first = file_at(video.packets().next().unwrap());
            let last = file_at(video.packets().last().unwrap());
            assert!(
                made.samples[1]
                    .packets()
                    .map(file_at)
                    .any(|at| first < at && at < last)
            );
        }
    }
}

/// One cue between clear samples, with a terminal zero-duration clear.
fn timed_text(code: [u8; 4]) -> Strip {
    let mut entry = vec![0; 38];
    entry[7] = 1;
    entry[31] = 1;
    entry[33] = 16;
    entry[34..].fill(255);
    entry.extend(atom(*b"ftab", b"\0\x01\0\x01\x05Arial"));
    let samples = [
        (20, &b"\0\0"[..]),
        (70, &b"\0\x03cue"[..]),
        (30, &b"\0\0"[..]),
        (0, &b"\0\0"[..]),
    ]
    .map(|(duration, body)| Sample {
        duration,
        shift: 0,
        is_key: true,
        body: body.to_vec(),
    });
    let mut strip = Strip::new(*b"text", atom(code, &entry), 1_000, samples.to_vec())
        .with_edits(&[[10, u32::MAX, 0x1_0000], [115, 5, 0x1_0000]]);
    strip.name = "English";
    strip
}

#[test]
fn video_copy_preserves_timed_text_edits_and_bytes_beside_audio() {
    let clip = Movie::new(1000, [timed_text(*b"tx3g"), variable(), Strip::pcm(7_680)]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    let Stored::Mp4(original) = source.stored() else {
        panic!()
    };
    let plan = source
        .h264()
        .copy_audio()
        .copy_subtitles()
        .plan_as(MP4)
        .unwrap();
    assert_eq!(plan.tracks(), &[1, 0, 2]);
    let mut output = Vec::new();
    plan.write(&mut output).unwrap();
    let reopened = media::spool(&output[..]).unwrap();
    let Stored::Mp4(made) = reopened.stored() else {
        panic!()
    };
    assert_eq!(made.tracks[1].enabled, original.tracks[0].enabled);
    assert_eq!(made.tracks[1].id, original.tracks[0].id);
    assert_eq!(
        made.tracks[1].entries[0].bytes,
        original.tracks[0].entries[0].bytes
    );
    compare_edits(&made.tracks[1], &original.tracks[0]);
    assert_eq!(
        audio_packets(made, 1, &output),
        audio_packets(original, 0, &clip.0)
    );
    // The muxer can regroup PCM bytes into differently sized chunks.
    let pcm = |movie, bytes| {
        audio_packets(movie, 2, bytes)
            .into_iter()
            .flat_map(|(_, data)| data)
            .collect::<Vec<_>>()
    };
    assert_eq!(pcm(made, &output), pcm(original, &clip.0));
}

#[test]
fn a_timed_text_cut_clips_the_visible_cue_on_the_video_clock() {
    let clip = Movie::new(1000, [variable(), timed_text(*b"tx3g")]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    let range = Duration::from_millis(40)..Duration::from_millis(80);
    let plan = source
        .range(range)
        .av1()
        .copy_subtitles()
        .plan_as(MP4)
        .unwrap();
    let mut output = Vec::new();
    plan.write(&mut output).unwrap();
    let reopened = media::spool(&output[..]).unwrap();
    let Stored::Mp4(movie) = reopened.stored() else {
        panic!()
    };
    assert_eq!(
        movie.samples[1].packets().last().unwrap().duration,
        Some(40)
    );
    let subtitles = reopened
        .keep([1])
        .subtitles_as(media::SubtitleFormat::SubRip)
        .unwrap();
    let mut text = Vec::new();
    subtitles.write(&mut text).unwrap();
    assert_eq!(
        String::from_utf8(text).unwrap(),
        "1\n00:00:00,000 --> 00:00:00,040\ncue\n\n"
    );
}

// PIFF 1.1 §5.3.2, followed by a version-zero header and zero sample count.
const PIFF_SAMPLE_ENCRYPTION: &[u8] =
    b"\xa2\x39\x4f\x52\x5a\x9b\x4f\x14\xa2\x44\x6c\x42\x7c\x64\x8d\xf4\0\0\0\0\0\0\0\0";
const UNRELATED_UUID: &[u8] = b"\xa2\x39\x4f\x52\x5a\x9b\x4f\x14\xa2\x44\x6c\x42\x7c\x64\x8d\xf5";

/// A movie with only the subtitle samples stored in a fragment.
fn fragmented_timed_text() -> Clip {
    let mut text = timed_text(*b"tx3g");
    let samples = std::mem::take(&mut text.samples);
    let mut movie = Movie::new(1000, [variable(), text]);
    movie.extra = atom(*b"mvex", &atom(*b"trex", &words(&[0, 2, 1, 0, 0, 0])));
    let mut clip = movie.clip();
    let mfhd = atom(*b"mfhd", &words(&[0, 1]));
    let tfhd = atom(*b"tfhd", &words(&[0x0002_0000, 2]));
    let tfdt = atom(*b"tfdt", &words(&[0, 0]));
    let mut run = vec![0x301, u32::try_from(samples.len()).unwrap(), 0];
    for sample in &samples {
        run.extend([sample.duration, u32::try_from(sample.body.len()).unwrap()]);
    }
    // The run offset spans both box headers, the fragment boxes and the mdat header.
    run[2] = u32::try_from(4 * 8 + mfhd.len() + tfhd.len() + tfdt.len() + 4 * run.len()).unwrap();
    let trun = atom(*b"trun", &words(&run));
    let traf = atom(*b"traf", &[tfhd, tfdt, trun].concat());
    clip.0.extend(atom(*b"moof", &[mfhd, traf].concat()));
    let payload: Vec<_> = samples.into_iter().flat_map(|sample| sample.body).collect();
    clip.0.extend(atom(*b"mdat", &payload));
    clip
}

#[test]
fn subtitle_copy_preserves_fragmented_samples_and_ignores_unrelated_uuids() {
    let mut text = timed_text(*b"tx3g");
    text.sample_metadata = atom(*b"uuid", UNRELATED_UUID);
    let table = Movie::new(1000, [variable(), text]).clip();
    let fragment = fragmented_timed_text().with_fragment_extra(&atom(*b"uuid", UNRELATED_UUID));
    for clip in [table, fragment] {
        assert_subtitle_copy(&clip);
    }
}

#[test]
fn subtitle_copy_accepts_quicktime_self_reference() {
    let mut clip = Movie::new(1000, [variable(), timed_text(*b"tx3g")]).clip();
    clip.0[8..12].copy_from_slice(b"qt  ");
    clip.0[16..24].copy_from_slice(b"qt  qt  ");
    for url in clip
        .0
        .windows(4)
        .enumerate()
        .filter_map(|(at, bytes)| (bytes == b"url ").then_some(at))
        .collect::<Vec<_>>()
    {
        clip.0[url..url + 4].copy_from_slice(b"alis");
    }
    assert_subtitle_copy(&clip);
}

/// Both encoders retain the cue, its packet timing and the subtitle entry.
fn assert_subtitle_copy(clip: &Clip) {
    let source = media::spool(&clip.0[..]).unwrap();
    let Stored::Mp4(original) = source.stored() else {
        panic!()
    };
    for plan in [
        source.h264().copy_subtitles().plan_as(MP4).unwrap(),
        source.av1().copy_subtitles().plan_as(MP4).unwrap(),
    ] {
        let mut bytes = Vec::new();
        plan.write(&mut bytes).unwrap();
        let output = media::spool(&bytes[..]).unwrap();
        let Stored::Mp4(made) = output.stored() else {
            panic!()
        };
        let packets = audio_packets(made, 1, &bytes);
        assert_eq!(
            packets
                .iter()
                .map(|(packet, data)| (packet.duration, data.as_slice()))
                .collect::<Vec<_>>(),
            [
                (Some(20), &b"\0\0"[..]),
                (Some(70), &b"\0\x03cue"[..]),
                (Some(30), &b"\0\0"[..]),
                (Some(0), &b"\0\0"[..])
            ]
        );
        assert_eq!(packets, audio_packets(original, 1, &clip.0));
        compare_edits(&made.tracks[1], &original.tracks[1]);
        assert_eq!(
            made.tracks[1].entries[0].bytes,
            original.tracks[1].entries[0].bytes
        );
    }
}

#[test]
fn subtitle_copy_refuses_fragment_protection_auxiliary_data_and_metadata_offsets() {
    let clip = fragmented_timed_text();
    for (code, body, reason) in [
        (*b"senc", words(&[0, 0]), Refusal::Encrypted),
        (
            *b"uuid",
            PIFF_SAMPLE_ENCRYPTION.to_vec(),
            Refusal::Encrypted,
        ),
        (
            *b"saiz",
            b"\0\0\0\0\x08\0\0\0\x04".to_vec(),
            Refusal::Packed,
        ),
        (*b"saio", words(&[0, 1, 8]), Refusal::Packed),
    ] {
        assert_subtitle_refusal(&clip.with_fragment_extra(&atom(code, &body)), &reason);
    }

    let into_moof = clip.rewrite(&[b"moof", b"traf", b"trun"], |body| {
        body[8..12].copy_from_slice(&8_u32.to_be_bytes());
    });
    assert_subtitle_refusal(&into_moof, &Refusal::SubtitleTiming);
}

#[test]
fn subtitle_copy_refuses_sample_protection_metadata() {
    for (code, body, reason) in [
        (*b"senc", words(&[0, 0]), Refusal::Encrypted),
        (
            *b"uuid",
            PIFF_SAMPLE_ENCRYPTION.to_vec(),
            Refusal::Encrypted,
        ),
        (
            *b"sbgp",
            [b"\0\0\0\0seig".as_slice(), &words(&[0])].concat(),
            Refusal::Encrypted,
        ),
        (
            *b"saiz",
            b"\0\0\0\0\x08\0\0\0\x04".to_vec(),
            Refusal::Packed,
        ),
        (*b"saio", words(&[0, 1, 8]), Refusal::Packed),
    ] {
        let mut text = timed_text(*b"tx3g");
        text.sample_metadata = atom(code, &body);
        let clip = Movie::new(1000, [variable(), text]).clip();
        assert_subtitle_refusal(&clip, &reason);
        let source = media::spool(&clip.0[..]).unwrap();
        assert_eq!(source.h264().plan_as(MP4).unwrap().tracks(), &[0]);
    }
}

#[test]
fn subtitle_copy_requires_a_resolved_local_reference() {
    for index in [0, 2] {
        let mut clip = Movie::new(1000, [variable(), timed_text(*b"tx3g")]).clip();
        let entry = last_box_code(&clip, *b"tx3g");
        clip.0[entry + 11] = index;
        assert_subtitle_refusal(&clip, &Refusal::SubtitleReference);
    }
    let mut clip = Movie::new(1000, [variable(), timed_text(*b"tx3g")]).clip();
    let url = last_box_code(&clip, *b"url ");
    for (code, header) in [
        (b"free", 1_u32),
        (b"url ", 0x0100_0001),
        (b"url ", 0x0001_0001),
        (b"alis", 3),
    ] {
        clip.0[url..url + 4].copy_from_slice(code);
        clip.0[url + 4..url + 8].copy_from_slice(&header.to_be_bytes());
        assert_subtitle_refusal(&clip, &Refusal::SubtitleReference);
    }
    clip.0[url..url + 4].copy_from_slice(b"url ");
    clip.0[url + 4..url + 8].copy_from_slice(&1_u32.to_be_bytes());

    let dref = last_box_code(&clip, *b"dref");
    clip.0[dref + 7] = 1;
    assert_subtitle_refusal(&clip, &Refusal::SubtitleReference);
    clip.0[dref + 7] = 0;
    clip.0[dref + 8..dref + 12].fill(0);
    assert_subtitle_refusal(&clip, &Refusal::SubtitleReference);
    clip.0[dref..dref + 4].copy_from_slice(b"free");
    assert_subtitle_refusal(&clip, &Refusal::SubtitleReference);
}

#[test]
fn subtitle_copy_refuses_offsets_into_movie_metadata() {
    let mut clip = Movie::new(1000, [variable(), timed_text(*b"tx3g")]).clip();
    let moov = u32::try_from(last_box_code(&clip, *b"moov") + 4).unwrap();
    let offsets = last_box_code(&clip, *b"stco");
    clip.0[offsets + 12..offsets + 16].copy_from_slice(&moov.to_be_bytes());
    assert_subtitle_refusal(&clip, &Refusal::SubtitleTiming);
}

/// Locate a box code in the synthetic fixture's last track.
fn last_box_code(clip: &Clip, code: [u8; 4]) -> usize {
    clip.0.windows(4).rposition(|bytes| bytes == code).unwrap()
}

/// Both encoders must refuse the selected subtitle during planning.
fn assert_subtitle_refusal(clip: &Clip, reason: &Refusal) {
    let source = media::spool(&clip.0[..]).unwrap();
    for result in [
        source.h264().copy_subtitles().plan_as(MP4),
        source.av1().copy_subtitles().plan_as(MP4),
    ] {
        let Err(error) = result else {
            panic!("planning accepted invalid subtitles, expected {reason:?}");
        };
        assert!(
            matches!(error.kind, ErrorKind::Refused { track: Some(1), reason: ref actual }
                if actual == reason),
            "expected {reason:?}, got {error:?}"
        );
    }
}

#[test]
fn selected_subtitles_require_supported_entries_and_an_unfragmented_destination() {
    let clip = Movie::new(1000, [variable(), timed_text(*b"wvtt")]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    let job = source.h264().copy_subtitles();
    assert!(matches!(
        job.plan_as(MP4).unwrap_err().kind,
        ErrorKind::Refused {
            track: Some(1),
            reason: Refusal::SubtitleCopy,
        }
    ));
    assert!(matches!(
        job.plan_as(Container::Mp4 {
            fragments: Some(Duration::from_secs(1))
        })
        .unwrap_err()
        .kind,
        ErrorKind::SubtitleCopyContainer
    ));
}

#[test]
fn audio_first_and_selected_tracks_keep_distinct_ids_and_delays() {
    let video = variable().with_edits(&[[50, u32::MAX, 0x1_0000], [160, 0, 0x1_0000]]);
    let clip = Movie::new(1000, [Strip::pcm(12_000), video, Strip::pcm(11_000)]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    let plan = source
        .keep([0, 1])
        .h264()
        .copy_audio()
        .plan_as(MP4)
        .unwrap();
    assert_eq!(plan.tracks(), [1, 0]);
    let Stored::Mp4(made) = plan.result().stored() else {
        panic!()
    };
    assert_eq!((made.tracks[0].id, made.tracks[1].id), (2, 1));
    let wait = plan.result().tracks()[0].start.unwrap();
    assert_eq!(wait.ticks * 20, i64::from(wait.clock.ticks_per_second()));
    assert_eq!(plan.result().tracks()[1].start.unwrap().ticks, 0);
    let sound = made.samples[1].packets().next().unwrap();
    let picture = made.samples[0].packets().next().unwrap();
    assert!(
        sound.payload.ranges().next().unwrap().start
            < picture.payload.ranges().next().unwrap().start
    );
}

#[test]
fn copying_sound_is_explicit_and_requires_every_selected_track() {
    let input = media::open(Clip::path("talk.webm")).unwrap();
    let video = input.keep([0]).h264().copy_audio();
    assert!(matches!(
        video.plan_as(MP4).unwrap_err().kind,
        ErrorKind::NoSound
    ));
    for to in [
        Container::Matroska,
        Container::Mp4 {
            fragments: Some(Duration::ZERO),
        },
    ] {
        assert!(matches!(
            input.h264().copy_audio().plan_as(to).unwrap_err().kind,
            ErrorKind::AudioContainer
        ));
    }
    let source = media::open(Clip::path("voices.mkv")).unwrap();
    let plan = source
        .keep([0, 2])
        .h264()
        .copy_audio()
        .plan_as(MP4)
        .unwrap();
    assert_eq!(plan.tracks(), [0, 2]);
    let start = plan.result().tracks()[1].start.unwrap();
    assert_eq!(start.ticks * 4, i64::from(start.clock.ticks_per_second()));
    let too_early = source
        .range(..Duration::from_millis(150))
        .h264()
        .copy_audio();
    assert!(matches!(
        too_early.plan_as(MP4).unwrap_err().kind,
        ErrorKind::NoSound
    ));
}

#[test]
fn a_track_with_only_a_wait_is_not_sound() {
    let sound = Strip::pcm(4_800).with_edits(&[[100, u32::MAX, 0x1_0000]]);
    let clip = Movie::new(1000, [variable(), sound]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    assert!(matches!(
        source.h264().copy_audio().plan_as(MP4).unwrap_err().kind,
        ErrorKind::NoSound
    ));
}

#[test]
fn a_delayed_video_and_its_audio_share_one_cut_origin() {
    let video = variable().with_edits(&[[50, u32::MAX, 0x1_0000], [160, 0, 0x1_0000]]);
    let clip = Movie::new(1000, [video, Strip::pcm(12_000)]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    let cut = Duration::from_millis(20)..Duration::from_millis(230);
    let plan = source
        .range(cut.clone())
        .h264()
        .copy_audio()
        .plan_as(MP4)
        .unwrap();
    assert_eq!(plan.range(), Some(&cut));
    let tracks = plan.result().tracks();
    let start = tracks[0].start.unwrap();
    assert_eq!(
        start.ticks * 100,
        3 * i64::from(start.clock.ticks_per_second())
    );
    assert_eq!(tracks[1].start.unwrap().ticks, 0);
    assert_eq!(
        tracks[0].length.unwrap().span().to_duration(),
        Duration::from_millis(160)
    );
    assert_eq!(
        tracks[1].length.unwrap().span().to_duration(),
        Duration::from_millis(210)
    );
}

#[test]
fn an_audio_discontinuity_cannot_be_hidden_by_a_video_cut() {
    // Move the second sound packet over the first or leave a hole.
    for name in ["talk.mkv", "talk.webm"] {
        let original = Clip::load(name);
        let starts = crate::remux::events(&original.0)
            .into_iter()
            .filter_map(|event| {
                let media_matroska::Event::Block(block) = event else {
                    return None;
                };
                if block.track != 1 {
                    return None;
                }
                let p = block.packets().next()?;
                let at = usize::try_from(p.payload.ranges().next()?.start).unwrap();
                assert_eq!(original.0[at - 4], 0x82);
                Some(at - 3)
            })
            .take(2)
            .collect::<Vec<_>>();
        let first = u16::from_be_bytes(original.0[starts[0]..starts[0] + 2].try_into().unwrap());
        for at in [first, first + 150] {
            let mut data = original.0.clone();
            data[starts[1]..starts[1] + 2].copy_from_slice(&at.to_be_bytes());
            let source = media::spool(&data[..]).unwrap();
            let cut = source.range(Duration::from_millis(60)..Duration::from_millis(90));
            for h264 in [source.h264(), cut.h264()] {
                assert!(
                    matches!(
                        h264.copy_audio().plan_as(MP4).unwrap_err().kind,
                        ErrorKind::Refused {
                            track: Some(1),
                            reason: Refusal::AudioTiming,
                            ..
                        }
                    ),
                    "{name} {at}"
                );
            }
        }
    }
}

#[test]
fn aac_preroll_is_measured_in_decoded_samples_even_with_a_padded_first_packet() {
    let source = media::open(Clip::path("talk.frag.mp4")).unwrap();
    // The first AAC frame decodes to 1024 samples, but the next one
    // starts at 3204. Keep that gap out of the number of samples to skip.
    for (from, wait, skip) in [(40, 1284, 1024), (107, 0, 2956)] {
        let cut = source.range(Duration::from_millis(from)..Duration::from_millis(791));
        let plan = cut.h264().copy_audio().plan_as(MP4).unwrap();
        let Stored::Mp4(movie) = plan.result().stored() else {
            panic!()
        };
        let audio = &movie.tracks[1].timing;
        let first = movie.samples[1].packets().next().unwrap();
        assert_eq!(first.duration, Some(1024));
        assert_eq!(audio.edits.last().unwrap().start(), Some(skip));
        let waited = match audio.edits.first() {
            Some(media_types::Edit::Empty(length)) => length.ticks_of(audio.clock).unwrap(),
            _ => 0,
        };
        assert_eq!(waited, wait);
        let samples = &movie.samples[1];
        // The 40 ms cut needs a hidden packet beyond the edit. Without
        // it a reader that clamps playback to stts loses 208 samples.
        assert_eq!(samples.packets().count(), if from == 40 { 36 } else { 35 });
        assert!(
            !plan
                .caveats()
                .contains(&media::Caveat::AudioEnd { track: 1 })
        );
    }
}

#[test]
fn delayed_sound_keeps_only_a_short_complete_tail() {
    let source = media::open(Clip::path("voices.mkv")).unwrap();
    // Track 2 starts at 250 ms and each packet lasts 64 ms. The first
    // cut needs two extra packets. The second would hide over 250 ms.
    for (from, until, count, warn) in [
        (107, 791, 11, false),
        (0, 620, 6, true),
        (0, 791, 9, true),
        (107, 826, 9, false),
        (187, 826, 10, false),
    ] {
        let cut = source.range(Duration::from_millis(from)..Duration::from_millis(until));
        let plan = cut.h264().copy_audio().plan_as(MP4).unwrap();
        let Stored::Mp4(movie) = plan.result().stored() else {
            panic!()
        };
        assert_eq!(movie.samples[2].packets().count(), count);
        assert_eq!(
            plan.caveats()
                .contains(&media::Caveat::AudioEnd { track: 2 }),
            warn
        );
        let hidden = plan.hidden().iter().find(|h| h.track == 2);
        assert_eq!(
            hidden.map_or(Duration::ZERO, |h| h.after),
            Duration::from_millis(250 + count as u64 * 64 - until)
        );
    }
}

#[test]
fn a_fragment_gap_or_duplicate_time_is_rejected_before_cutting() {
    use crate::clip::words;
    let aac = || Clip::load("talk.frag.mp4");
    // Delay the last fragment by 100 ms, or make the second packet
    // last no time and the third twice as long in the first trun.
    let tfdt = |at| atom(*b"tfdt", &words(&[1 << 24, 0, at]));
    let gap = aac().patch(&tfdt(72_836), &tfdt(77_636));
    let duplicate = aac().patch(
        &words(&[3204, 69, 1024, 74, 1024]),
        &words(&[3204, 69, 0, 74, 2048]),
    );
    for clip in [gap, duplicate] {
        let source = media::spool(&clip.0[..]).unwrap();
        let cut = source.range(Duration::from_millis(1540)..Duration::from_millis(1560));
        for job in [source.h264(), cut.h264()] {
            assert!(matches!(
                job.copy_audio().plan_as(MP4).unwrap_err().kind,
                ErrorKind::Refused {
                    track: Some(1),
                    reason: Refusal::AudioTiming,
                    ..
                }
            ));
        }
    }
}

#[test]
fn a_second_play_edit_must_not_reuse_the_first_edits_clock() {
    let sound = Strip::pcm(4_800).with_edits(&[[20, 0, 0x1_0000], [20, 2_400, 0x1_0000]]);
    let clip = Movie::new(1000, [variable(), sound]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    assert!(matches!(
        source.h264().copy_audio().plan_as(MP4).unwrap_err().kind,
        ErrorKind::Refused {
            track: Some(1),
            reason: Refusal::Edits,
            ..
        }
    ));
    let one = source.range(..Duration::from_millis(15));
    assert_eq!(
        one.h264().copy_audio().plan_as(MP4).unwrap().tracks(),
        &[0, 1]
    );
}

#[test]
fn unknown_audio_is_reported_before_interpreting_its_setup() {
    let clip = Clip::load("talk.mkv").patch(b"A_AAC", b"A_???");
    let source = media::spool(&clip.0[..]).unwrap();
    assert!(
        matches!(source.h264().copy_audio().plan_as(MP4).unwrap_err().kind,
        ErrorKind::Refused { track: Some(1), reason: Refusal::Codec(name), .. } if name == "A_???")
    );
}

#[test]
fn open_ended_delayed_aac_warns_when_the_source_lacks_trailing_packets() {
    let source = media::open(Clip::path("talk.frag.mp4")).unwrap();
    for from in [Duration::from_millis(22), Duration::from_millis(40)] {
        let cut = source.range(from..);
        let encoded = cut.h264().copy_audio().plan_as(MP4).unwrap();
        let copied = source.range(from..).plan_as(MP4).unwrap();
        for plan in [encoded, copied] {
            assert!(
                plan.caveats()
                    .contains(&media::Caveat::AudioEnd { track: 1 })
            );
        }
    }
}

#[test]
fn no_extra_pcm_is_hidden_even_with_multiple_sample_descriptions() {
    let audio = Strip::pcm(1920)
        .followed_by(Strip::pcm(3840))
        .with_edits(&[[20, u32::MAX, 0x1_0000], [120, 0, 0x1_0000]]);
    let clip = Movie::new(1000, [variable(), audio]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    assert_eq!(source.tracks()[1].setups.len(), 2);
    let until = Duration::from_millis(100);
    let encoded = source
        .range(..until)
        .h264()
        .copy_audio()
        .plan_as(MP4)
        .unwrap();
    let copied = source.range(..until).plan_as(MP4).unwrap();
    for plan in [encoded, copied] {
        let Stored::Mp4(output) = plan.result().stored() else {
            panic!()
        };
        let bytes: u64 = output.samples[1]
            .packets()
            .map(|p| p.payload.stored_len())
            .sum();
        assert_eq!(bytes, 3840 * 4);
    }
}

#[test]
fn a_one_tick_first_picture_plays_once_before_the_next_keyframe() {
    let input = Movie::new(1000, [variable(), Strip::pcm(7680)]).clip();
    let mut source = media::spool(&input.0[..]).unwrap();
    let ms = Duration::from_millis;
    let mut from = ms(39);
    for _ in 0..2 {
        let plan = source
            .range(from..)
            .h264()
            .copy_audio()
            .plan_as(MP4)
            .unwrap();
        let [video] = plan.hidden() else { panic!() };
        assert_eq!((video.track, video.bytes), (0, 0));
        assert_eq!(
            (video.before, video.between, video.after),
            (ms(0), ms(39), ms(0))
        );
        let mut data = Vec::new();
        plan.write(&mut data).unwrap();
        source = media::spool(&data[..]).unwrap();
        for track in source.tracks() {
            assert_eq!(track.length.unwrap().span().to_duration(), ms(121));
        }
        let Stored::Mp4(movie) = source.stored() else {
            panic!()
        };
        let video = &movie.tracks[0].timing;
        let [first, rest] = video.edits.as_slice() else {
            panic!()
        };
        assert_eq!(first.start(), Some(0));
        assert_eq!(first.length().unwrap().to_duration(), ms(1));
        assert_eq!(rest.start(), Some(40));
        assert_eq!(rest.length().unwrap().to_duration(), ms(120));
        let frames = movie.samples[0]
            .packets()
            .map(|p| (p.pts.unwrap(), p.duration.unwrap(), p.key))
            .collect::<Vec<_>>();
        assert_eq!(
            frames,
            [
                (0, 40, true),
                (40, 20, true),
                (60, 60, false),
                (120, 40, false)
            ]
        );
        from = Duration::ZERO;
    }
    let later = source.range(ms(1)..).h264().plan_as(MP4).unwrap();
    assert_eq!(later.hidden(), []);
    let Stored::Mp4(movie) = later.result().stored() else {
        panic!()
    };
    assert_eq!(movie.samples[0].packets().count(), 3);
    assert_eq!(movie.tracks[0].timing.edits, []);
}

#[test]
fn a_real_gap_between_edits_is_not_a_short_first_picture() {
    for at in [20, 41, 60] {
        let track = variable().with_edits(&[[1, 0, 0x1_0000], [80, at, 0x1_0000]]);
        let input = Movie::new(1000, [track]).clip();
        let source = media::spool(&input.0[..]).unwrap();
        assert!(matches!(
            source.h264().plan_as(MP4).unwrap_err().kind,
            ErrorKind::Refused {
                reason: Refusal::Edits,
                ..
            }
        ));
    }
}

#[test]
fn a_real_short_interval_still_has_to_fit_the_level() {
    let mut first = variable();
    first.samples[0].duration = 1;
    let input = Movie::new(1000, [first]).clip();
    let source = media::spool(&input.0[..]).unwrap();
    assert!(matches!(
        source.h264().plan_as(MP4).unwrap_err().kind,
        ErrorKind::Refused {
            reason: Refusal::H264Encode(media_h264::EncodeError::Level),
            ..
        }
    ));

    // Fragmented MP4 and Matroska have no way to express this edit.
    let input = Movie::new(1000, [variable()]).clip();
    let source = media::spool(&input.0[..]).unwrap();
    for to in [
        Container::Mp4 {
            fragments: Some(Duration::ZERO),
        },
        Container::Matroska,
    ] {
        let first = source.range(Duration::from_millis(39)..).h264();
        assert!(matches!(
            first.plan_as(to).unwrap_err().kind,
            ErrorKind::Refused {
                reason: Refusal::H264Encode(media_h264::EncodeError::Level),
                ..
            }
        ));
    }
}

#[test]
fn a_width_limit_preserves_the_cut_and_copied_audio() {
    let input = media::open(Clip::path("talk.mp4")).unwrap();
    let cut = Duration::from_millis(107)..Duration::from_millis(491);
    let source = input.range(cut.clone());
    let audio = input
        .only(Kind::Audio)
        .range(cut.clone())
        .plan_as(MP4)
        .unwrap();
    let mut expected = Vec::new();
    audio.write(&mut expected).unwrap();
    let Stored::Mp4(reference) = audio.result().stored() else {
        panic!()
    };
    for (plan, width) in [
        (
            source.h264().width(81).copy_audio().plan_as(MP4).unwrap(),
            80,
        ),
        (
            source.av1().width(81).copy_audio().plan_as(MP4).unwrap(),
            81,
        ),
    ] {
        assert_eq!(plan.range(), Some(&cut));
        let mut data = Vec::new();
        plan.write(&mut data).unwrap();
        let read = media::spool(&data[..]).unwrap();
        let picture = read.tracks()[0].setups[0].picture.unwrap();
        assert_eq!((picture.width, picture.height), (width, 46));
        assert_eq!(plan.result().tracks()[0].setups[0].picture, Some(picture));
        let Stored::Mp4(made) = read.stored() else {
            panic!()
        };
        compare_edits(&made.tracks[1], &reference.tracks[0]);
        assert_eq!(
            audio_packets(made, 1, &data),
            audio_packets(reference, 0, &expected)
        );
    }
}

#[test]
fn a_nonbinding_width_is_byte_identical_and_impossible_limits_are_errors() {
    let input = media::open(Clip::path("talk.mp4")).unwrap();
    let first = input.range(..Duration::from_millis(32));
    for (plain, limited) in [
        (
            first.h264().plan_as(MP4),
            first.h264().width(160).plan_as(MP4),
        ),
        (
            first.av1().plan_as(MP4),
            first.av1().width(u32::MAX).plan_as(MP4),
        ),
    ] {
        let mut expected = Vec::new();
        plain.unwrap().write(&mut expected).unwrap();
        let mut actual = Vec::new();
        limited.unwrap().write(&mut actual).unwrap();
        assert_eq!(actual, expected);
    }
    for result in [
        first.h264().width(0).plan_as(MP4),
        first.h264().width(1).plan_as(MP4),
        first.av1().width(0).plan_as(MP4),
    ] {
        assert!(matches!(
            result.unwrap_err().kind,
            ErrorKind::Refused {
                reason: Refusal::VideoWidth,
                ..
            }
        ));
    }
}
