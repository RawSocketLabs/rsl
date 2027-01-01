//! Check transport output against the stored MP4 samples and times.

mod direct;
mod mp2t;

use std::fs;
use std::time::Duration;

use media::{Caveat, Codec, Container, ErrorKind, Format, Kind, Refusal, Source, Stored};
use media_h264::{Kind as Nal, Setup, Units};
use media_isobmff::Code;
use media_mpegts::{AvcMuxer, Continuity, MuxError, Packet, Pes, PesEvent};

use crate::clip::{Clip, atom};
use crate::movie::{Movie, Strip};
use crate::plan::Folder;

const TS: Container = Container::MpegTs;

/// Compare every picture separately, including SEI and injected parameter sets.
fn check(input: &[u8], count: usize, first_pts: u64) -> Vec<u8> {
    let source = media::spool(input).unwrap();
    let plan = source.only(Kind::Video).plan_as(TS).unwrap();
    assert_eq!(plan.result().format(), Format::MpegTs);
    assert_eq!(plan.tracks(), [0]);
    assert!(plan.to_string().contains("copies "));
    assert!(!plan.to_string().contains("encodes"));
    assert!(plan.caveats().iter().any(|c| matches!(c,
        Caveat::TransportStart { track: 0, dts: 18_000, pts, .. } if *pts == first_pts
    )));
    let mut bytes = Vec::new();
    plan.write(&mut bytes).unwrap();
    let mut second = Vec::new();
    plan.clone().write(&mut second).unwrap();
    assert_eq!(bytes, second);
    assert_eq!(bytes.len() as u64, plan.result().size());
    assert_eq!(bytes.len() % Packet::SIZE, 0);
    let Stored::Mp4(stored) = source.stored() else {
        panic!()
    };
    let entry = &stored.tracks[0].entries[0];
    let setup = Setup::new(entry.get(Code::AVCC).unwrap()).unwrap();
    let rate = stored.tracks[0].timing.clock.ticks_per_second();
    let adjusted = |ticks: i64| 18_000 + u64::try_from(ticks).unwrap() * 90_000 / u64::from(rate);
    let mut original = stored
        .samples
        .iter()
        .filter(|s| s.track == 0)
        .flat_map(|s| s.packets());
    let mut pes = Pes::new(AvcMuxer::VIDEO_PID).unwrap();
    let mut continuity = Continuity::default();
    let mut expected = Vec::new();
    let mut actual = Vec::new();
    let mut pictures = 0;
    for chunk in bytes.as_chunks::<{ Packet::SIZE }>().0 {
        let packet = Packet::read(chunk).unwrap();
        for event in pes.push(&packet, continuity.check(&packet)) {
            match event.unwrap() {
                PesEvent::Header(header) => {
                    let sample = original.next().unwrap();
                    assert_eq!(header.pts(), sample.pts.map(adjusted));
                    assert_eq!(header.dts().or(header.pts()), sample.dts.map(adjusted));
                    let range = sample.payload.ranges().next().unwrap();
                    let raw = &input[usize::try_from(range.start).unwrap()
                        ..usize::try_from(range.end).unwrap()];
                    let nals: Vec<_> = Units::sized(raw, setup.size_len)
                        .map(Result::unwrap)
                        .collect();
                    let idr = nals.iter().any(|u| u.kind == Nal::IdrSlice);
                    assert_eq!(packet.adaptation().unwrap().random_access(), idr);
                    expected.extend_from_slice(&[0, 0, 0, 1, 9, 0xf0]);
                    let sets = setup.sets.iter().filter(|_| idr);
                    for unit in sets.chain(&nals) {
                        expected.extend_from_slice(&[0, 0, 0, 1]);
                        expected.extend_from_slice(unit.bytes);
                    }
                }
                PesEvent::Data(part) => actual.extend_from_slice(part),
                PesEvent::End(_) => {
                    assert_eq!(actual, expected);
                    pictures += 1;
                }
            }
        }
    }
    assert!(pes.finish().unwrap().is_none());
    assert_eq!(pictures, count);
    assert!(original.next().is_none());
    let result = media::spool(&bytes[..]).unwrap();
    assert_eq!(result.tracks()[0].setups[0].codec, Codec::H264);
    let mut recovered = Vec::new();
    result.elementary(0).unwrap().write(&mut recovered).unwrap();
    assert_eq!(recovered, expected);
    bytes
}

#[test]
fn tables_and_fragments_preserve_the_same_b_pictures_at_30000_over_1001() {
    let flat = check(&Clip::load("talk.mp4").0, 60, 24_006);
    let fragments = check(&Clip::load("talk.frag.mp4").0, 60, 24_006);
    assert_eq!(flat, fragments);
    let mov = Clip::load("talk.mp4").patch(b"ftypisom", b"ftypqt  ");
    assert_eq!(flat, check(&mov.0, 60, 24_006));
    check(&Clip::load("x264.mp4").0, 24, 25_500);
}

#[test]
fn every_native_encoder_idr_starts_with_new_parameter_sets() {
    let source = media::open(Clip::path("talk.mp4")).unwrap();
    for gap in [1, 7] {
        let plan = source
            .h264()
            .key_interval(gap)
            .plan_as(Container::Mp4 { fragments: None })
            .unwrap();
        let mut bytes = Vec::new();
        plan.write(&mut bytes).unwrap();
        check(&bytes, 60, 18_000);
    }
}

#[test]
fn no_implicit_track_loss_cut_or_conversion() {
    let source = media::open(Clip::path("talk.mp4")).unwrap();
    let cut = source.only(Kind::Video).range(..Duration::from_secs(1));
    assert!(matches!(
        cut.plan_as(TS).unwrap_err().kind,
        ErrorKind::TransportRange
    ));
    for wrong in [
        source.plan_as(TS),
        source.only(Kind::Audio).plan_as(TS),
        media::open(Clip::path("talk.mkv"))
            .unwrap()
            .only(Kind::Video)
            .plan_as(TS),
        media::open(Clip::path("turn.mp4"))
            .unwrap()
            .only(Kind::Video)
            .plan_as(TS),
    ] {
        assert!(matches!(wrong.unwrap_err().kind, ErrorKind::TransportInput));
    }

    let encrypted = media::open(Clip::path("talk.enc.mp4")).unwrap();
    assert!(matches!(
        encrypted.only(Kind::Video).plan_as(TS).unwrap_err().kind,
        ErrorKind::Refused {
            reason: Refusal::Encrypted,
            ..
        }
    ));
}

#[test]
fn the_planned_copy_still_checks_source_and_destination() {
    assert_eq!(Container::of_name("a.TS"), Some(TS));
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let plan = source.keep([0]).plan(folder.path("program.ts")).unwrap();
    assert!(plan.to_string().contains("copies track 0"));
    assert!(plan.to_string().contains("©nam"));
    assert_eq!(folder.names(), ["talk.mp4"]);
    let bytes = plan.result().size();
    let late = plan.clone();
    let changed = source.keep([0]).plan_as(TS).unwrap();
    plan.run().unwrap();
    assert_eq!(folder.open("program.ts").size(), bytes);
    assert!(matches!(late.run().unwrap_err().kind, ErrorKind::Exists));
    fs::write(folder.path("talk.mp4"), b"changed").unwrap();
    let mut output = Vec::new();
    assert!(matches!(
        changed.write(&mut output).unwrap_err().kind,
        ErrorKind::Changed
    ));
    assert_eq!(output, []);
}

/// Two real access units whose timing and framing can be varied independently.
pub(crate) fn video() -> Strip {
    with_record(|_| {})
}

fn with_record(change: impl FnOnce(&mut Vec<u8>)) -> Strip {
    let clip = Clip::load("talk.mp4");
    let source = clip.open().unwrap();
    let Stored::Mp4(stored) = source.stored() else {
        panic!()
    };
    let mut record = stored.tracks[0].entries[0]
        .get(Code::AVCC)
        .unwrap()
        .to_vec();
    change(&mut record);
    let mut track =
        Strip::video(30_000, [1001, 1001]).with_codec(*b"avc1", &atom(*b"avcC", &record));
    for (sample, packet) in track.samples.iter_mut().zip(stored.samples[0].packets()) {
        let range = packet.payload.ranges().next().unwrap();
        sample.body = clip.0
            [usize::try_from(range.start).unwrap()..usize::try_from(range.end).unwrap()]
            .to_vec();
    }
    track
}

fn source(track: Strip) -> Source {
    media::spool(&Movie::new(30_000, [track]).clip().0[..]).unwrap()
}

#[track_caller]
fn refused(track: Strip) -> Refusal {
    let error = source(track).plan_as(TS).unwrap_err();
    let ErrorKind::Refused {
        track: Some(0),
        reason,
    } = error.kind
    else {
        panic!("{error:?}")
    };
    reason
}

#[test]
fn reject_rounding_overlap_trim_setup_changes_and_display_transforms() {
    let track = video();
    assert!(source(track.clone()).plan_as(TS).is_ok());
    let mut fractional = track.clone();
    fractional.clock = 24_000;
    assert_eq!(refused(fractional), Refusal::TransportTiming);
    for offsets in [[1001, 0], [0, 1], [-1, 0]] {
        assert_eq!(
            refused(track.clone().shifted(offsets)),
            Refusal::TransportTiming
        );
    }
    let shorter = track.clone().with_edits(&[[1001, 0, 1 << 16]]);
    assert_eq!(refused(shorter), Refusal::Edits);
    let later = track.clone().with_edits(&[[2002, 1, 1 << 16]]);
    assert_eq!(refused(later), Refusal::Edits);
    let rotated = track.clone().with_matrix([0, 65536, -65536, 0]);
    assert_eq!(refused(rotated), Refusal::TransportDisplay);
    let interlaced = track.clone().with_codec(*b"avc1", &atom(*b"fiel", &[2, 1]));
    assert_eq!(refused(interlaced), Refusal::VideoDisplay);
    let scaled = track.clone().with_matrix([131_072, 0, 0, 131_072]);
    assert_eq!(refused(scaled), Refusal::TransportDisplay);
    assert_eq!(
        refused(track.clone().with_size(100, 100)),
        Refusal::TransportDisplay
    );
    let changed = track.clone().followed_by(track);
    assert_eq!(refused(changed), Refusal::VideoSetups);
}

#[test]
fn delimiters_and_random_access_come_from_the_actual_pictures() {
    let mut track = video().with_keys(&[1]);
    let aud = [0, 0, 0, 2, 9, 0x10];
    // Encoder SEI can precede a single delimiter in an MP4 sample.
    let first = &mut track.samples[0].body;
    let sei = Units::sized(first, media_h264::SizeLen::Four)
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(sei.kind, Nal::Information);
    let after = 4 + sei.bytes.len();
    let original = sei.bytes.to_vec();
    first.splice(after..after, aud);
    let mut bytes = Vec::new();
    source(track.clone())
        .plan_as(TS)
        .unwrap()
        .write(&mut bytes)
        .unwrap();
    let mut stream = Vec::new();
    media::spool(&bytes[..])
        .unwrap()
        .elementary(0)
        .unwrap()
        .write(&mut stream)
        .unwrap();
    assert!(stream.starts_with(&[0, 0, 0, 1, 9, 0x10, 0, 0, 0, 1, 0x67]));

    let units = Units::after_start_codes(&stream)
        .unwrap()
        .map(Result::unwrap);
    let mut sei = units.filter(|unit| unit.kind == Nal::Information);
    assert_eq!(sei.next().unwrap().bytes, original);
    track.samples[0].body.splice(..0, aud);
    assert_eq!(refused(track), Refusal::TransportPicture);
    let mut mismatch = video();
    mismatch.samples[1].body.splice(..0, aud);
    assert_eq!(refused(mismatch), Refusal::TransportPicture);
    let mut wrong = video();
    wrong.samples.swap(0, 1);
    wrong.samples[0].is_key = true;
    assert_eq!(refused(wrong), Refusal::TransportMux(MuxError::Start));
}

#[test]
fn reject_in_band_changes_embedded_start_codes_and_multiple_pictures() {
    for prefix in [
        &[0, 0, 0, 2, 0x67, 1][..],
        &[0, 0, 0, 4, 6, 0, 0, 1],
        &[0, 0, 0, 2, 6, 0],
        &[0, 0, 0, 5, 6, 0, 0, 3, 4],
    ] {
        let mut track = video();
        track.samples[0].body.splice(..0, prefix.iter().copied());
        assert_eq!(refused(track), Refusal::TransportPicture);
    }
    let mut track = video();
    let first = &track.samples[0].body;
    let idr = Units::sized(first, media_h264::SizeLen::Four)
        .map(Result::unwrap)
        .find(|unit| unit.kind == Nal::IdrSlice)
        .unwrap();
    let slice = first[first.len() - idr.bytes.len() - 4..].to_vec();
    track.samples[0].body.extend(slice);
    assert_eq!(refused(track), Refusal::SeveralImages);
    let mut track = video();
    track.samples[0].body.pop();
    assert!(matches!(refused(track), Refusal::H264(_)));
}

#[test]
fn samples_must_start_distinct_pictures() {
    let mut pair = video();
    pair.samples[1].body = pair.samples[0].body.clone();
    assert_eq!(refused(pair), Refusal::TransportPicture);
    let mut repeated = video();
    repeated.samples.push(repeated.samples[1].clone());
    assert_eq!(refused(repeated), Refusal::TransportPicture);
}

#[test]
fn square_pixels_do_not_cancel_a_track_header_size_override() {
    for (width, height) in [(200_u32, 175_u32), (80, 45)] {
        let clip = Clip::load("talk.mp4").rewrite(&[b"moov", b"trak", b"tkhd"], |body| {
            let at = body.len() - 8;
            body[at..at + 4].copy_from_slice(&(width << 16).to_be_bytes());
            body[at + 4..].copy_from_slice(&(height << 16).to_be_bytes());
        });
        let movie = media::spool(&clip.0[..]).unwrap();
        let error = movie.keep([0]).plan_as(TS).unwrap_err();
        assert!(matches!(
            error.kind,
            ErrorKind::Refused {
                reason: Refusal::TransportDisplay,
                ..
            }
        ));
    }
}

#[test]
fn classic_mac_language_codes_are_reported_when_lost() {
    for code in [0_u16, 1] {
        let clip = Clip::load("talk.mp4")
            .patch(b"ftypisom", b"ftypqt  ")
            .rewrite(&[b"moov", b"trak", b"mdia", b"mdhd"], |body| {
                let at = body.len() - 4;
                body[at..at + 2].copy_from_slice(&code.to_be_bytes());
            });
        let movie = media::spool(&clip.0[..]).unwrap();
        let plan = movie.keep([0]).plan_as(TS).unwrap();
        assert!(plan.caveats().iter().any(|note| matches!(note,
            Caveat::NotCopied { name, .. } if name == "language")));
    }
}

#[test]
fn the_record_and_sps_cannot_agree_on_a_reserved_profile_field() {
    for (field, value) in [(2, 1), (2, 2), (2, 0x20), (1, 0), (3, 19), (3, 63)] {
        let track = with_record(|record| {
            assert_eq!(&record[1..4], &[100, 0, 21]);
            assert_eq!(&record[9..12], &[100, 0, 21]);
            record[field] = value;
            record[field + 8] = value;
        });
        let original = source(track);
        let selected = original.keep([0]);
        for error in [
            selected.prepare_h264().unwrap_err(),
            selected.plan_as(TS).unwrap_err(),
        ] {
            assert!(matches!(
                error.kind,
                ErrorKind::Refused {
                    track: Some(0),
                    reason: Refusal::TransportPicture
                }
            ));
        }
    }
}

#[test]
fn high_profile_cannot_enable_transform_bypass() {
    let track = with_record(|r| r[12] |= 2);
    assert_eq!(refused(track), Refusal::TransportPicture);
}

#[test]
fn intra_export_checks_the_idr_flag_even_on_an_i_slice() {
    // Two solid 160x90 frames encoded by libx264 with keyint=1.
    // The SPS signals no reference frames or reorder buffer.
    let clip = |flags| {
        let mut track = with_record(|record| {
            record.clear();
            record.extend_from_slice(&[
                0x01, 0x64, 0x10, 0x0b, 0xff, 0xe1, 0x00, 0x14, 0x67, 0x64, 0x10, 0x0b, 0xac, 0xb8,
                0x51, 0xbf, 0x24, 0x20, 0x00, 0x00, 0x03, 0x00, 0x20, 0x00, 0x00, 0x07, 0x80, 0x80,
                0x01, 0x00, 0x05, 0x68, 0xee, 0x0f, 0x2c, 0x8b, 0xfd, 0xf8, 0xf8, 0x00,
            ]);
            record[2] = flags;
            record[10] = flags;
        });
        track.samples[0].body = vec![
            0x00, 0x00, 0x00, 0x2e, 0x65, 0x88, 0x84, 0x04, 0xbf, 0xfe, 0xf7, 0xad, 0xdf, 0x81,
            0x4d, 0x8e, 0x7d, 0xd5, 0xae, 0xe9, 0x5c, 0xe2, 0xd3, 0x2e, 0xae, 0x50, 0xd0, 0xf5,
            0x47, 0xdf, 0xcf, 0x05, 0x75, 0xa9, 0xa8, 0xbf, 0x16, 0x73, 0x27, 0xf9, 0x96, 0x02,
            0x82, 0x2e, 0x00, 0x09, 0xe8, 0x29, 0x87, 0xe1,
        ];
        track.samples[1].body = vec![
            0x00, 0x00, 0x00, 0x2e, 0x65, 0x88, 0x82, 0x01, 0x2f, 0xfe, 0xf7, 0xad, 0xdf, 0x81,
            0x4d, 0x67, 0x1b, 0x35, 0xae, 0xe9, 0x5c, 0xe2, 0xd3, 0x2e, 0xae, 0x50, 0xd0, 0xf5,
            0x47, 0xdf, 0xcf, 0x05, 0x75, 0xa9, 0xa8, 0xbf, 0x16, 0x73, 0x27, 0xf9, 0x96, 0x02,
            0x82, 0x2e, 0x00, 0x09, 0xe8, 0x29, 0x87, 0xe0,
        ];
        track
    };
    assert!(source(clip(0x10)).keep([0]).prepare_h264().is_ok());
    let replace = |flags| {
        let mut track = clip(flags);
        // Non-IDR, I, same PPS, frame_num 1. Keep the coded data.
        track.samples[1].body[4..9].copy_from_slice(&[0x01, 0x88, 0x88, 0x25, 0xff]);
        track
    };
    assert!(source(replace(0)).keep([0]).prepare_h264().is_ok());
    assert_eq!(refused(replace(0x10)), Refusal::TransportPicture);
}

#[test]
fn intra_only_profiles_cannot_reference_prior_frames() {
    let mut track = with_record(|record| {
        record[2] = 0x10;
        record[10] = 0x10;
    });
    track.samples[1].body = track.samples[0].body[27..].to_vec();
    track.samples[1].body[4..10].copy_from_slice(&[0x61, 0xb8, 8, 0x10, 0x31, 0xff]);
    assert_eq!(refused(track), Refusal::TransportPicture);
}

#[test]
fn export_checks_claimed_constraints_against_each_slice() {
    for (flags, permitted) in [(0x08, true), (0x10, false)] {
        let track = with_record(|record| {
            record[2] = flags;
            record[10] = flags;
        });
        assert_eq!(source(track).keep([0]).prepare_h264().is_ok(), permitted);
    }

    // The third picture of talk.mp4 is a B picture.
    let mut clip = Clip::load("talk.mp4");
    let at = clip
        .0
        .windows(4)
        .position(|bytes| bytes == b"avcC")
        .unwrap()
        + 4;
    clip.0[at + 2] |= 4;
    clip.0[at + 10] |= 4;
    let source = media::spool(&clip.0[..]).unwrap();
    assert!(matches!(
        source.keep([0]).prepare_h264().unwrap_err().kind,
        ErrorKind::Refused {
            reason: Refusal::TransportPicture,
            ..
        }
    ));
}

#[test]
fn a_broken_unused_picture_set_cannot_be_repeated_in_band() {
    for pps in [
        // PPS 1 names SPS 0 and ends after the two identifiers.
        &[0, 2, 0x68, 0x58][..],
        // PPS 1 enables CABAC and redundant picture counts together.
        &[0, 4, 0x68, 0x5b, 0x8f, 0x60],
        // A complete PPS followed by two zero bytes and an escape byte.
        &[0, 7, 0x68, 0x5a, 0xe3, 0xcb, 0, 0, 3],
    ] {
        let track = with_record(|record| {
            let setup = Setup::new(record).unwrap();
            let count = 8 + setup.sets[0].bytes.len();
            let end = count + 3 + setup.sets[1].bytes.len();

            record[count] += 1;
            record.splice(end..end, pps.iter().copied());
        });
        let original = source(track);
        let selected = original.keep([0]);
        for error in [
            selected.prepare_h264().unwrap_err(),
            selected.plan_as(TS).unwrap_err(),
        ] {
            assert!(matches!(
                error.kind,
                ErrorKind::Refused {
                    track: Some(0),
                    reason: Refusal::H264(_) | Refusal::TransportPicture
                }
            ));
        }
    }
}

#[test]
fn cavlc_cannot_end_in_a_cabac_zero_word() {
    let mut track = crate::stills::Stills::GRAY.of(Strip::video(30_000, [1001]), &[]);
    assert!(source(track.clone()).keep([0]).prepare_h264().is_ok());
    let sample = &mut track.samples[0].body;
    sample.extend_from_slice(&[0, 0, 3]);
    let size = u32::try_from(sample.len() - 4).unwrap();
    sample[..4].copy_from_slice(&size.to_be_bytes());
    assert_eq!(refused(track), Refusal::TransportPicture);
}

#[test]
fn filler_contains_only_ff_bytes_and_the_stop_bit() {
    for (bytes, valid) in [
        (&[0x80][..], true),
        (&[0xff, 0xff, 0x80], true),
        (&[1], false),
        (&[0xff], false),
        (&[0xff, 0x81], false),
        (&[0x7f, 0x80], false),
        (&[0, 0, 3], false),
    ] {
        let mut track = video();
        let body = &mut track.samples[0].body;
        body.extend(u32::try_from(bytes.len() + 1).unwrap().to_be_bytes());
        body.push(0x0c);
        body.extend_from_slice(bytes);
        let original = source(track);
        let selected = original.keep([0]);
        assert_eq!(selected.prepare_h264().is_ok(), valid, "{bytes:x?}");
        assert_eq!(selected.plan_as(TS).is_ok(), valid, "{bytes:x?}");
    }
}

#[test]
fn only_cabac_slice_data_can_end_in_escaped_zero_padding() {
    let padded = with_record(|record| {
        let size = u16::from_be_bytes([record[6], record[7]]);
        let end = 8 + usize::from(size);
        record[6..8].copy_from_slice(&(size + 3).to_be_bytes());
        record.splice(end..end, [0, 0, 3]);
    });
    assert_eq!(refused(padded), Refusal::TransportPicture);

    // Retain the exact bytes of a CABAC slice padded with a zero word.
    let mut track = video();
    let sample = &mut track.samples[0].body;
    let mut start = 0;
    loop {
        let size = u32::from_be_bytes(sample[start..start + 4].try_into().unwrap());
        let next = start + 4 + usize::try_from(size).unwrap();
        if next == sample.len() {
            assert_eq!(sample[start + 4] & 31, 5);
            sample[start..start + 4].copy_from_slice(&(size + 3).to_be_bytes());
            sample.extend_from_slice(&[0, 0, 3]);
            break;
        }
        start = next;
    }
    let original = source(track);
    assert!(original.keep([0]).prepare_h264().is_ok());
    assert!(original.plan_as(TS).is_ok());
}

#[test]
fn replacing_an_invalid_picture_set_in_the_record_cannot_hide_it() {
    let track = with_record(|record| {
        let setup = Setup::new(record).unwrap();
        let count = 8 + setup.sets[0].bytes.len();

        // An invalid PPS 0, followed by the valid PPS 0 used in every slice.
        record[count] += 1;
        let start = count + 1;
        record.splice(start..start, [0, 2, 0x68, 0xe0]);
    });
    assert_eq!(refused(track), Refusal::TransportPicture);
}

#[test]
fn a_non_idr_cannot_activate_another_sequence_parameter_set() {
    let mut track = with_record(|record| {
        // Duplicate the fixture's SPS and PPS as pair 15. In Exp-Golomb
        // coding, changing 0 to 15 takes exactly eight extra bits.
        let setup = Setup::new(record).unwrap();
        let mut sps = setup.sets[0].bytes.to_vec();
        let mut pps = setup.sets[1].bytes.to_vec();
        assert_eq!((sps[4], pps[1]), (0xac, 0xeb));
        let picture_count = 8 + sps.len();
        let extension_at = picture_count + 3 + pps.len();
        sps.splice(4..5, [0x08, 0x2c]);
        pps.splice(1..2, [0x08, 0x04, 0x2b]);
        let sized = |body: Vec<u8>| {
            let size = u16::try_from(body.len()).unwrap();
            [&size.to_be_bytes()[..], &body].concat()
        };
        record[5] += 1;
        record[picture_count] += 1;
        record.splice(extension_at..extension_at, sized(pps));
        record.splice(picture_count..picture_count, sized(sps));
    });
    assert!(source(track.clone()).plan_as(TS).is_ok());

    // A buffering period can also activate SPS 15 while the P slice
    // still names PPS 0. Its SEI payload has a nine-bit sequence ID.
    let mut alternate = track.clone();
    alternate.samples[1].body.splice(
        ..0,
        [0, 0, 0, 12, 6, 0, 8, 8, 1, 60, 104, 0, 35, 40, 64, 0x80],
    );
    assert_eq!(refused(alternate), Refusal::TransportPicture);

    // Point the P slice at PPS 15 without changing the preceding IDR.
    let second = &mut track.samples[1].body;
    let at = second.len() - 20;
    assert_eq!(&second[at..at + 6], &[0, 0, 0, 16, 0x61, 0xe0]);
    second[at + 3] = 17;
    second.splice(at + 5..at + 6, [0xc2, 0]);
    assert_eq!(refused(track), Refusal::TransportPicture);
}

#[test]
fn translations_and_perspective_in_either_matrix_need_the_container() {
    for (path, start) in [
        (&[b"moov", b"trak", b"tkhd"][..], 40),
        (&[b"moov", b"mvhd"][..], 36),
    ] {
        for index in [2, 5, 6, 7, 8] {
            let clip = Clip::load("talk.mp4").rewrite(path, |body| {
                assert_eq!(body[0], 0);
                let at = start + index * 4;
                body[at..at + 4].copy_from_slice(&(24_i32 << 16).to_be_bytes());
            });
            let movie = media::spool(&clip.0[..]).unwrap();
            let error = movie.keep([0]).plan_as(TS).unwrap_err();
            assert!(matches!(
                error.kind,
                ErrorKind::Refused {
                    reason: Refusal::TransportDisplay,
                    ..
                }
            ));
        }
    }
}

#[test]
fn place_a_period_before_x264_identification_only() {
    let mut track = video();
    let first = &mut track.samples[0].body;
    let period = first[4..15].to_vec();
    let timing = first[19..27].to_vec();
    let mut info = vec![6, 5, 17];
    info.extend_from_slice(&0xdc45_e9bd_e6d9_48b7_962c_d820_d923_eeef_u128.to_be_bytes());
    info.extend_from_slice(&[42, 0x80]);
    let mut prefix = vec![0, 0, 0, 21];
    prefix.extend_from_slice(&info);
    prefix.extend_from_slice(&[0, 0, 0, 2, 9, 0x10]);
    first.splice(..0, prefix);
    let mut ts = Vec::new();
    source(track.clone())
        .plan_as(TS)
        .unwrap()
        .write(&mut ts)
        .unwrap();
    let mut stream = Vec::new();
    media::spool(&ts[..])
        .unwrap()
        .elementary(0)
        .unwrap()
        .write(&mut stream)
        .unwrap();
    let units = Units::after_start_codes(&stream)
        .unwrap()
        .map(Result::unwrap)
        .take(7)
        .collect::<Vec<_>>();
    assert_eq!(units[0].kind, Nal::Delimiter);
    assert_eq!(units[1].kind, Nal::SequenceSet);
    assert_eq!(units[2].kind, Nal::PictureSet);
    assert_eq!(units[3].bytes, period);
    assert_eq!(units[4].bytes, info);
    assert_eq!(units[5].bytes, timing);
    assert_eq!(units[6].kind, Nal::IdrSlice);

    let mut unknown = track.clone();
    unknown.samples[0].body[7] ^= 1;
    assert_eq!(refused(unknown), Refusal::TransportPicture);
    let first = &mut track.samples[0].body;
    first[3] += 3;
    first.splice(24..24, [3, 1, 0xff]);
    assert_eq!(refused(track), Refusal::TransportPicture);
}

#[test]
fn one_buffering_period_for_each_hrd_random_access_picture() {
    let mut missing = video();
    let period = missing.samples[0].body.drain(..15).collect::<Vec<_>>();
    assert_eq!(refused(missing), Refusal::TransportPicture);
    let mut duplicate = video();
    duplicate.samples[0].body.splice(..0, period.clone());
    assert_eq!(refused(duplicate), Refusal::TransportPicture);

    let mut track = video();
    track.samples[1]
        .body
        .splice(..0, [0, 0, 0, 5, 6, 6, 1, 0xc4, 0x80]);
    assert_eq!(refused(track.clone()), Refusal::TransportPicture);
    track.samples[1].body.splice(..0, period);
    assert!(source(track).plan_as(TS).is_ok());
}

#[track_caller]
fn delivery_refuses(clip: &Clip, why: &Refusal) {
    let movie = media::spool(&clip.0[..]).unwrap();
    for result in [
        movie.dash().prepare().map(|_| ()),
        movie.only(Kind::Video).prepare_h264().map(|_| ()),
        movie.plan_as(TS).map(|_| ()),
    ] {
        assert!(
            matches!(
                &result,
                Err(media::Error {
                    kind: ErrorKind::Refused { track: Some(0), reason }, ..
                }) if reason == why
            ),
            "{result:?}"
        );
    }
}

#[test]
fn delivery_rejects_protection_information_on_an_avc1_track() {
    use crate::clip::words;

    let flat = Movie::new(30_000, [video()]).clip();
    let mut bytes = Vec::new();
    media::spool(&flat.0[..])
        .unwrap()
        .dash()
        .prepare()
        .unwrap()
        .media()
        .write(&mut bytes)
        .unwrap();
    let fragment = Clip(bytes);

    for (code, details, why) in [
        (*b"senc", words(&[0, 2]), Refusal::Encrypted),
        (
            *b"sgpd",
            words(&[0, u32::from_be_bytes(*b"seig"), 1]),
            Refusal::Encrypted,
        ),
        (*b"saio", words(&[0, 1, 0]), Refusal::Packed),
        (*b"saiz", words(&[0, 0]), Refusal::Packed),
    ] {
        let extra = atom(code, &details);
        delivery_refuses(&flat.with_table_extra(&extra), &why);
        delivery_refuses(&fragment.with_fragment_extra(&extra), &why);
    }
}

#[test]
fn delivery_checks_the_original_picture_ranges_before_copying() {
    let mut clip = Movie::new(30_000, [video()]).clip().patch(b"mdat", b"free");

    // Leave enough media data to satisfy the total budget. Neither
    // offset points into that body, even though the pictures are intact.
    clip.0.extend(atom(*b"mdat", &vec![0; clip.0.len()]));
    delivery_refuses(&clip, &Refusal::DamagedVideo);

    let mut track = video();
    let size = track.samples[0].body.len();
    track.samples[1] = track.samples[0].clone();
    let repeated = Movie::new(30_000, [track.with_keys(&[0, 1])])
        .clip()
        .rewrite(
            &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
            |body| {
                body.copy_within(8..12, 12);
            },
        )
        .rewrite(&[b"mdat"], |body| body.truncate(size));
    delivery_refuses(&repeated, &Refusal::DamagedVideo);
}
