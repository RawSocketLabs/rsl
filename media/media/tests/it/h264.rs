//! Decoded video written back to MP4 and Matroska.

use std::fs;
use std::time::Duration;

use media::{Codec, Container, ErrorKind, Kind, Refusal, Stored};
use media_h264::{Sets, Setup, Units};

use crate::clip::{Clip, atom};
use crate::movie::{Movie, Strip};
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
                let i = u64::try_from(i).unwrap();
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
