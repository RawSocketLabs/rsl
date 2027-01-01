//! Conversion to AV1. Inspect the container and decode the new samples independently.

use std::time::Duration;

use media::{Codec, Container, ErrorKind, Format, Kind, Stored};
use media_av1::{Decoder, Encoder, Header, Headers, Setup, Units};
use media_isobmff::Code;
use media_picture::{Color, Edges, Frame, Layout, Picture, Range, Siting};

use crate::clip::{Clip, atom};
use crate::h264::{audio_packets, compare_edits};
use crate::movie::{Movie, Strip};

const MP4: Container = Container::Mp4 { fragments: None };

fn odd() -> Clip {
    odd_with(Siting::TopLeft, 1)
}

fn odd_with(siting: Siting, transfer: u8) -> Clip {
    let mut format = media_picture::Format::new(35, 19, Layout::Yuv420, 8);
    format.color = Color {
        primaries: 1,
        transfer,
        matrix: 1,
        range: Range::Full,
    };
    format.siting = siting;
    let mut encoder = Encoder::lossless(format).unwrap();
    let mut track = Strip::video(1000, [40, 20, 60, 40])
        .with_size(35, 19)
        .with_codec(*b"av01", &atom(*b"av1C", encoder.setup()));
    for (sample, y) in track.samples.iter_mut().zip([32, 80, 128, 176]) {
        let mut frame = Frame::<u8>::new(format, Edges::default(), 1 << 16).unwrap();
        for (plane, value) in [y, 96, 160].into_iter().enumerate() {
            frame.stored_mut(plane).into_samples().fill(value);
        }
        encoder.encode(&frame.into(), &mut sample.body).unwrap();
        sample.is_key = true;
    }
    Movie::new(1000, [track]).clip()
}

#[test]
fn a_one_tick_first_picture_and_odd_sizes_survive_each_mp4_fragment() {
    let input = odd();
    let source = media::spool(&input.0[..]).unwrap();
    let range = Duration::from_millis(39)..Duration::from_millis(133);
    let job = source
        .range(range.clone())
        .av1()
        .quantizer(0)
        .key_interval(2);
    for fragments in [None, Some(Duration::ZERO)] {
        let plan = job.plan_as(Container::Mp4 { fragments }).unwrap();
        assert_eq!(plan.range(), Some(&range));
        assert_eq!(plan.hidden(), []);
        let mut bytes = Vec::new();
        plan.write(&mut bytes).unwrap();
        let mut second = Vec::new();
        plan.clone().write(&mut second).unwrap();
        assert_eq!(bytes, second);
        let read = media::spool(&bytes[..]).unwrap();
        assert_eq!(read.tracks()[0].setups[0].codec, Codec::Av1);
        let Stored::Mp4(movie) = read.stored() else {
            panic!()
        };
        let brands = &movie.file_type.as_ref().unwrap().compatible;
        assert!(brands.contains(&Code(*b"av01")));
        let entry = &movie.tracks[0].entries[0];
        let setup = entry.get(Code::AV1C).unwrap();
        let config = Setup::new(setup).unwrap();
        assert_eq!(config.chroma_sample_position, 2);
        assert_eq!(
            entry.get(Code(*b"colr")).unwrap(),
            b"nclx\0\x01\0\x01\0\x01\x80"
        );
        let mut number = 0;
        let mut at = 0;
        let mut groups = 0;
        for samples in &movie.samples {
            if samples.packets().next().is_none() {
                continue;
            }
            groups += 1;
            let mut decoder = Decoder::new(1 << 25);
            for (i, packet) in samples.packets().enumerate() {
                let (duration, value) = [(1, 32), (20, 80), (60, 128), (13, 176)][number];
                assert_eq!(packet.pts, Some(at));
                assert_eq!(packet.dts, packet.pts);
                assert_eq!(packet.duration, Some(duration));
                assert_eq!(packet.key, number % 2 == 0);
                assert!(i != 0 || packet.key);
                let data: Vec<_> = packet
                    .payload
                    .ranges()
                    .flat_map(|r| {
                        &bytes[usize::try_from(r.start).unwrap()..usize::try_from(r.end).unwrap()]
                    })
                    .copied()
                    .collect();
                assert_eq!(data.starts_with(&setup[4..]), packet.key);
                for unit in Units::new(&data) {
                    decoder.push(&unit.unwrap(), Some(at)).unwrap();
                }
                let shown = decoder.next_picture().unwrap();
                assert!(!shown.is_damaged);
                assert_eq!(shown.time, Some(at));
                let Picture::Eight(frame) = shown.picture else {
                    panic!()
                };
                assert_eq!((frame.format().width, frame.format().height), (35, 19));
                for (p, expected) in [value, 96, 160].into_iter().enumerate() {
                    assert!(frame.plane(p).rows().flatten().all(|v| *v == expected));
                }
                at += i64::try_from(duration).unwrap();
                number += 1;
            }
        }
        assert_eq!(number, 4);
        assert_eq!(at, 94);
        assert_eq!(groups, if fragments.is_some() { 2 } else { 1 });
    }
}

#[test]
fn webm_and_matroska_preserve_the_initial_wait_and_round_boundaries_once() {
    let source = media::open(Clip::path("talk.frag.mp4")).unwrap();
    for (to, expected) in [
        (Container::WebM, Format::WebM),
        (Container::Matroska, Format::Matroska),
    ] {
        let plan = source
            .av1()
            .key_interval(7)
            .quantizer(52)
            .plan_as(to)
            .unwrap();
        let mut data = Vec::new();
        plan.write(&mut data).unwrap();
        let read = media::spool(&data[..]).unwrap();
        assert_eq!(read.format(), expected);
        let Stored::Matroska(movie) = read.stored() else {
            panic!()
        };
        assert_eq!(movie.tracks[0].codec, "V_AV1");
        let setup = movie.tracks[0].setup().unwrap();
        assert_eq!(Setup::new(&setup).unwrap().bits, 8);
        let mut headers = Headers::new();
        let frames = crate::remux::frames(&data);
        assert_eq!(frames.len(), 60);
        for (i, (_, pts, duration, key, bytes)) in (0_u64..).zip(frames) {
            let time = |n| (((n + 2) * 1001 + 15) / 30) * 1_000_000;
            assert_eq!(pts, Some(i64::try_from(time(i)).unwrap()));
            assert_eq!(duration, Some(time(i + 1) - time(i)));
            assert_eq!(key, i % 7 == 0);
            assert_eq!(bytes.starts_with(&setup[4..]), key);
            let mut indices = Vec::new();
            for unit in Units::new(&bytes) {
                if let Some(Header::New(frame)) = headers.read(&unit.unwrap()).unwrap() {
                    indices.push(frame.quantizer.base);
                }
            }
            assert_eq!(indices, [52]);
        }
        assert_eq!(
            read.length().unwrap().span().to_duration(),
            Duration::from_millis(2069)
        );
    }
}

#[test]
fn copying_aac_and_opus_matches_an_audio_only_cut() {
    for name in ["talk.mp4", "talk.webm"] {
        let source = media::open(Clip::path(name)).unwrap();
        let part = Duration::from_millis(107)..Duration::from_millis(491);
        let audio = source
            .only(Kind::Audio)
            .range(part.clone())
            .plan_as(MP4)
            .unwrap();
        let mut expected = Vec::new();
        audio.write(&mut expected).unwrap();
        let with_sound = source.range(part).av1().copy_audio();
        assert!(matches!(
            with_sound.plan_as(Container::WebM).unwrap_err().kind,
            ErrorKind::AudioContainer
        ));
        let plan = with_sound.plan_as(MP4).unwrap();
        assert_eq!(plan.tracks(), &[0, 1]);
        assert_eq!(plan.hidden(), audio.hidden());
        let mut bytes = Vec::new();
        plan.write(&mut bytes).unwrap();
        let read = media::spool(&bytes[..]).unwrap();
        let (Stored::Mp4(made), Stored::Mp4(reference)) = (read.stored(), audio.result().stored())
        else {
            panic!()
        };
        assert_eq!(made.tracks[1].id, reference.tracks[0].id);
        assert_eq!(
            made.tracks[1].timing.clock,
            reference.tracks[0].timing.clock
        );
        compare_edits(&made.tracks[1], &reference.tracks[0]);
        assert_eq!(
            audio_packets(made, 1, &bytes),
            audio_packets(reference, 0, &expected)
        );
        let mut headers = Headers::new();
        let mut count = 0;
        for packet in made.samples[0].packets() {
            let payload = packet.payload.ranges().next().unwrap();
            let data = &bytes
                [usize::try_from(payload.start).unwrap()..usize::try_from(payload.end).unwrap()];
            for unit in Units::new(data) {
                if let Some(Header::New(frame)) = headers.read(&unit.unwrap()).unwrap() {
                    assert_eq!(frame.quantizer.base, 90);
                    count += 1;
                }
            }
        }
        assert!(count > 1);
    }
}

#[test]
fn zero_index_keeps_the_reduction_to_eight_bits_visible_in_the_plan() {
    let source = media::open(Clip::path("av1.webm")).unwrap();
    let plan = source
        .range(..Duration::from_millis(120))
        .av1()
        .quantizer(0)
        .plan_as(Container::WebM)
        .unwrap();
    assert!(plan.caveats().iter().any(|c| matches!(
        c,
        media::Caveat::VideoDepth {
            track: 0,
            bits: (10, 10)
        }
    )));
    assert!(matches!(
        source.av1().plan_as(Container::Wav).unwrap_err().kind,
        ErrorKind::Av1Container
    ));
}

#[test]
fn matroska_and_webm_keep_the_color_range_and_chroma_siting() {
    let clip = odd();
    let source = media::spool(&clip.0[..]).unwrap();
    for to in [Container::Matroska, Container::WebM] {
        let plan = source.av1().quantizer(255).plan_as(to).unwrap();
        let Stored::Matroska(movie) = plan.result().stored() else {
            panic!()
        };
        let video = movie.tracks[0].video.as_ref().unwrap();
        let color = video.color.as_ref().unwrap();
        assert_eq!((color.primaries, color.transfer, color.matrix), (1, 1, 1));
        assert_eq!(color.range, media_matroska::ColorRange::Full);
        assert_eq!(color.across, media_matroska::Siting::First);
        assert_eq!(color.down, media_matroska::Siting::First);
    }
}

fn sequence_transfer(setup: &[u8]) -> u8 {
    let header = Setup::new(setup).unwrap();
    header.units.colors().unwrap().unwrap().numbers.unwrap()[1]
}

#[test]
fn unspecified_chroma_position_requires_a_transfer_function_in_the_file() {
    let source = media::open(Clip::path("av1.webm")).unwrap();
    let job = source
        .range(..Duration::from_millis(120))
        .av1()
        .quantizer(0);
    for to in [MP4, Container::WebM, Container::Matroska] {
        let plan = job.plan_as(to).unwrap();
        assert!(
            plan.caveats()
                .contains(&media::Caveat::VideoTransferAssumed { track: 0 })
        );
        assert!(
            plan.to_string()
                .contains("assuming BT.709 transfer for AV1")
        );
        let mut bytes = Vec::new();
        plan.write(&mut bytes).unwrap();
        let read = media::spool(&bytes[..]).unwrap();
        match read.stored() {
            Stored::Mp4(movie) => {
                let entry = &movie.tracks[0].entries[0];
                assert_eq!(&entry.get(Code(*b"colr")).unwrap()[6..8], &[0, 1]);
                assert_eq!(sequence_transfer(entry.get(Code::AV1C).unwrap()), 1);
            }
            Stored::Matroska(movie) => {
                let video = movie.tracks[0].video.as_ref().unwrap();
                assert_eq!(video.color.as_ref().unwrap().transfer, 1);
                assert_eq!(sequence_transfer(&movie.tracks[0].setup().unwrap()), 1);
            }
            _ => panic!(),
        }
    }
}

#[test]
fn known_transfer_or_chroma_position_needs_no_assumption() {
    for (siting, transfer) in [
        (Siting::Unspecified, 13),
        (Siting::TopLeft, Color::UNSPECIFIED),
    ] {
        let clip = odd_with(siting, transfer);
        let source = media::spool(&clip.0[..]).unwrap();
        let plan = source.av1().plan_as(MP4).unwrap();
        assert!(
            !plan
                .caveats()
                .contains(&media::Caveat::VideoTransferAssumed { track: 0 })
        );
        let Stored::Mp4(movie) = plan.result().stored() else {
            panic!()
        };
        let entry = &movie.tracks[0].entries[0];
        assert_eq!(entry.get(Code(*b"colr")).unwrap()[7], transfer);
        assert_eq!(sequence_transfer(entry.get(Code::AV1C).unwrap()), transfer);
    }
}

#[test]
fn a_lossless_encode_keeps_area_averages_on_the_luma_grid() {
    let mut format = media_picture::Format::new(5, 3, Layout::Yuv420, 8);
    format.siting = Siting::Left;
    format.color.range = Range::Full;
    let mut encoder = Encoder::lossless(format).unwrap();
    let mut track = Strip::video(1000, [40])
        .with_size(5, 3)
        .with_codec(*b"av01", &atom(*b"av1C", encoder.setup()));
    let mut frame = Frame::<u8>::new(format, Edges::default(), 128).unwrap();
    frame.stored_mut(0).into_samples().copy_from_slice(&[
        0, 10, 20, 30, 40, 60, 70, 80, 90, 100, 120, 130, 140, 150, 160,
    ]);
    frame
        .stored_mut(1)
        .into_samples()
        .copy_from_slice(&[0, 50, 100, 60, 110, 160]);
    frame
        .stored_mut(2)
        .into_samples()
        .copy_from_slice(&[160, 110, 60, 100, 50, 0]);
    encoder
        .encode(&frame.into(), &mut track.samples[0].body)
        .unwrap();
    track.samples[0].is_key = true;
    let input = Movie::new(1000, [track]).clip();
    let source = media::spool(&input.0[..]).unwrap();
    let mut bytes = Vec::new();
    source
        .av1()
        .width(3)
        .quantizer(0)
        .plan_as(MP4)
        .unwrap()
        .write(&mut bytes)
        .unwrap();
    let read = media::spool(&bytes[..]).unwrap();
    let Stored::Mp4(movie) = read.stored() else {
        panic!()
    };
    let packet = movie.samples[0].packets().next().unwrap();
    let payload = packet.payload.ranges().next().unwrap();
    let data =
        &bytes[usize::try_from(payload.start).unwrap()..usize::try_from(payload.end).unwrap()];
    let mut decoder = Decoder::new(1 << 25);
    for unit in Units::new(data) {
        decoder.push(&unit.unwrap(), Some(0)).unwrap();
    }
    let Picture::Eight(frame) = decoder.next_picture().unwrap().picture else {
        panic!()
    };
    assert_eq!(frame.format().siting, Siting::Left);
    assert_eq!((frame.format().width, frame.format().height), (3, 2));

    // Luma rows mix 2:1, then 1:2. The two left-sited chroma
    // samples use columns 7:3 and 3:7 and the same 2:1 row mix.
    assert_eq!(frame.plane(0).row(0), &[24, 40, 56]);
    assert_eq!(frame.plane(0).row(1), &[104, 120, 136]);
    assert_eq!(frame.plane(1).row(0), &[35, 105]);
    assert_eq!(frame.plane(2).row(0), &[125, 55]);
}

fn consecutive_sequences(second: (u32, u32), transfers: [u8; 2]) -> Clip {
    let frame = |(width, height), transfer| {
        let mut format = media_picture::Format::new(width, height, Layout::Yuv420, 8);
        format.color.transfer = transfer;
        let samples = Frame::<u8>::new(format, Edges::default(), 1 << 20).unwrap();
        let mut encoder = Encoder::lossless(format).unwrap();
        let mut bytes = Vec::new();
        encoder.encode(&samples.into(), &mut bytes).unwrap();
        (encoder.setup().to_vec(), bytes)
    };
    let (setup, first) = frame((160, 90), transfers[0]);
    let mut track = Strip::video(1000, [40, 40])
        .with_size(160, 90)
        .with_codec(*b"av01", &atom(*b"av1C", &setup));
    for (sample, bytes) in track
        .samples
        .iter_mut()
        .zip([first, frame(second, transfers[1]).1])
    {
        sample.body = bytes;
        sample.is_key = true;
    }
    Movie::new(1000, [track]).clip()
}

#[test]
fn consecutive_sequences_with_the_same_effective_transfer_still_encode() {
    let clip = consecutive_sequences((160, 90), [Color::UNSPECIFIED, 1]);
    let source = media::spool(&clip.0[..]).unwrap();
    for job in [
        source.av1(),
        source.av1().width(160),
        source.av1().width(80),
    ] {
        let plan = job.plan_as(MP4).unwrap();
        assert!(
            plan.caveats()
                .contains(&media::Caveat::VideoTransferAssumed { track: 0 })
        );
    }
}

#[test]
fn consecutive_sequences_cannot_hide_dimension_changes_by_resizing() {
    let clip = consecutive_sequences((320, 180), [1, 1]);
    let source = media::spool(&clip.0[..]).unwrap();
    for result in [
        source.av1().width(80).plan_as(MP4),
        source.h264().width(80).plan_as(MP4),
    ] {
        assert!(matches!(
            result.unwrap_err().kind,
            ErrorKind::Refused {
                reason: media::Refusal::Av1Encode(media_av1::EncodeError::Changed)
                    | media::Refusal::H264Encode(media_h264::EncodeError::Changed),
                ..
            }
        ));
    }
}
