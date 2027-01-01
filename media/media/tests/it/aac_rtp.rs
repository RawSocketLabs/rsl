//! Raw AAC over RTP, from the source byte ranges to a confirmed send.

use std::fs;
use std::io;
use std::time::Duration;

use media::rtp::{AacHbr, Packet, Sender};
use media::{AacStream, ErrorKind, Kind, Refusal, Stored};

use crate::clip::{Clip, atom};
use crate::codings::esds;
use crate::movie::{Movie, Sample, Strip};
use crate::plan::Folder;

fn track(rate: u32, config: &[u8], samples: Vec<Sample>) -> Strip {
    Strip::sound(*b"mp4a", rate, samples).with_codec(*b"mp4a", &esds(0x40, config))
}

fn mono(durations: &[u32]) -> Strip {
    let samples = durations.iter().map(|&d| Sample::new(1, d, 7)).collect();
    track(48_000, &[0x11, 0x88], samples)
}

fn prepare(clip: &Clip) -> Result<AacStream, ErrorKind> {
    media::spool(&clip.0[..])
        .and_then(|s| s.only(Kind::Audio).prepare_aac())
        .map_err(|e| e.kind)
}

fn stream(strip: Strip) -> Result<AacStream, ErrorKind> {
    prepare(&Movie::new(48_000, [strip]).clip())
}

#[test]
fn exact_access_units_and_container_trims() {
    let clip = Clip::load("talk.mp4");
    let source = media::spool(&clip.0[..]).unwrap();
    let audio = source.only(Kind::Audio).prepare_aac().unwrap();
    assert_eq!(audio.track(), 1);
    assert_eq!(audio.audio_specific_config(), &[0x11, 0x88, 0x56, 0xe5, 0]);
    assert_eq!((audio.sample_rate(), audio.channels()), (48_000, 1));
    assert_eq!((audio.packets(), audio.encoded_samples()), (95, 97_280));
    assert_eq!((audio.start_trim(), audio.end_trim()), (1024, 256));
    assert_eq!(audio.minimum_datagram_bytes(), 90);
    let mut sender = Sender::new(31, 8);
    let error = audio
        .send_aac(&mut sender, 97, 0, 90, |_, _| panic!())
        .unwrap_err();
    assert!(matches!(
        error.kind,
        ErrorKind::AacTrimmed {
            before: 1024,
            after: 256
        }
    ));
    assert_eq!(sender.next_sequence(), 8);

    let Stored::Mp4(stored) = source.stored() else {
        panic!()
    };
    let mut original = stored
        .samples
        .iter()
        .filter(|s| s.track == 1)
        .flat_map(|s| s.packets());
    let mut octets = 0;
    audio
        .include_trimmed()
        .send_aac(&mut sender, 97, 100, 90, |_, data| {
            let sample = original.next().unwrap();
            let pos = sample.payload.ranges().next().unwrap();
            let start = usize::try_from(pos.start).unwrap();
            let end = usize::try_from(pos.end).unwrap();
            let packet = Packet::decode(data.bytes()).unwrap();
            let frame = AacHbr::read_single(&packet, 97).unwrap();
            assert_eq!(frame.bytes(), &clip.0[start..end]);
            assert_eq!(
                frame.timestamp,
                100 + u32::try_from(sample.pts.unwrap()).unwrap()
            );
            octets += u32::try_from(end - start + 4).unwrap();
            Ok(())
        })
        .unwrap();
    assert!(original.next().is_none());
    assert_eq!((sender.packet_count(), sender.octet_count()), (95, octets));
}

#[test]
fn sample_clock_does_not_accumulate_rounding_and_wraps_only_on_the_wire() {
    let samples = (0..500).map(|i| Sample::new(i, 1024, 4)).collect();
    let stereo = track(44_100, &[0x12, 0x10], samples);
    let clip = Movie::new(44_100, [stereo]).clip().patch(
        &(48_000_u32 << 16).to_be_bytes(),
        &(44_100_u32 << 16).to_be_bytes(),
    );
    let audio = prepare(&clip).unwrap();
    assert_eq!(audio.audio_specific_config(), &[0x12, 0x10]);
    assert_eq!((audio.sample_rate(), audio.channels()), (44_100, 2));
    assert_eq!((audio.start_trim(), audio.end_trim()), (0, 0));
    let mut sender = Sender::new(9, u16::MAX);
    let mut count = 0_u32;
    let first = u32::MAX - 127;
    audio
        .send_aac(&mut sender, 127, first, 20, |due, data| {
            let packet = Packet::decode(data.bytes()).unwrap();
            let frame = AacHbr::read_single(&packet, 127).unwrap();
            assert_eq!(frame.bytes(), &count.to_be_bytes());
            assert_eq!(frame.timestamp, first.wrapping_add(count * 1024));
            assert_eq!(
                due.as_nanos(),
                u128::from(count) * 1024 * 1_000_000_000 / 44_100
            );
            count += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(count, 500);
    assert_eq!(sender.next_sequence(), 499);
}

#[test]
fn an_edit_and_a_short_last_duration_do_not_double_count_trim() {
    let strip = mono(&[1024, 1024, 400]);
    let audio = stream(strip.clone().with_edits(&[[1448, 1000, 0x1_0000]])).unwrap();
    assert_eq!((audio.start_trim(), audio.end_trim()), (1000, 624));
    let cut = stream(strip.with_edits(&[[1000, 0, 0x1_0000]])).unwrap();
    assert_eq!((cut.start_trim(), cut.end_trim()), (0, 2072));
    let mut sender = Sender::new(1, 2);
    assert!(matches!(
        cut.send_aac(&mut sender, 97, 0, 90, |_, _| panic!())
            .unwrap_err()
            .kind,
        ErrorKind::AacTrimmed {
            before: 0,
            after: 2072
        }
    ));
}

#[test]
fn bad_configuration_timing_and_ranges_are_not_packetized() {
    for config in [
        &[0x11, 0x8c][..],               // 960 samples
        &[0x11, 0x8a],                   // depends on core coder
        &[0x11, 0x89],                   // extension flag
        &[0x11, 0x80],                   // program config element
        &[0x11, 0xb0],                   // surround
        &[0x11, 0x88, 0x56, 0xe5, 0x80], // SBR
        &[0x29, 0x88],                   // HE-AAC
        &[0x12, 0x10],                   // wrong sample rate
        &[0x11, 0x88, 0],
    ] {
        let strip = track(48_000, config, vec![Sample::new(1, 1024, 8)]);
        assert!(
            matches!(stream(strip), Err(ErrorKind::AacRtpConfig)),
            "{config:?}"
        );
    }
    for strip in [
        mono(&[1023, 1024]),
        mono(&[1024, 1025]),
        mono(&[1024]).shifted([1]),
        mono(&[1024]).with_edits(&[[800, 225, 0x1_0000]]),
        mono(&[1024]).with_edits(&[[100, 0, 0x1_0000], [100, 300, 0x1_0000]]),
        mono(&[1024]).with_edits(&[[100, 0, 0x2_0000]]),
    ] {
        assert!(matches!(stream(strip), Err(ErrorKind::AacRtpTiming)));
    }
    let fractional = Movie::new(1001, [mono(&[1024]).with_edits(&[[1, 0, 0x1_0000]])]);
    assert!(matches!(
        prepare(&fractional.clip()),
        Err(ErrorKind::AacRtpTiming)
    ));
    assert!(matches!(
        stream(mono(&[1024]).followed_by(mono(&[1024]))),
        Err(ErrorKind::AacRtpConfig)
    ));
    assert!(matches!(
        prepare(&Clip::load("talk.frag.mp4")),
        Err(ErrorKind::AacRtpTiming)
    ));
    assert!(matches!(
        prepare(&Clip::load("talk.enc.mp4")),
        Err(ErrorKind::Refused {
            reason: Refusal::Encrypted,
            ..
        })
    ));
    let source = media::open(Clip::path("talk.mp4")).unwrap();
    assert!(matches!(
        source.keep([0, 1]).prepare_aac().unwrap_err().kind,
        ErrorKind::AacRtpInput
    ));
    assert!(matches!(
        source
            .only(Kind::Audio)
            .range(..Duration::from_secs(1))
            .prepare_aac()
            .unwrap_err()
            .kind,
        ErrorKind::AacRtpInput
    ));
}

#[test]
fn preflight_the_largest_packet_then_count_only_confirmed_transmissions() {
    let with_last = |size| {
        track(
            48_000,
            &[0x11, 0x90],
            vec![Sample::new(0, 1024, 6), Sample::new(1, 1024, size)],
        )
    };
    assert!(matches!(
        stream(with_last(8192)),
        Err(ErrorKind::Rtp(media::rtp::Error::AacLength(8192)))
    ));
    let audio = stream(with_last(8191)).unwrap();
    assert_eq!(audio.minimum_datagram_bytes(), 8207);
    let mut sender = Sender::new(9, 1);
    assert!(matches!(
        audio
            .send_aac(&mut sender, 97, 0, 8206, |_, _| panic!())
            .unwrap_err()
            .kind,
        ErrorKind::AacBudget {
            needed: 8207,
            available: 8206
        }
    ));
    for pt in [95, 128] {
        assert!(matches!(
            audio.send_aac(&mut sender, pt, 0, 8207, |_, _| panic!()).unwrap_err().kind,
            ErrorKind::AacPayloadType(actual) if actual == pt
        ));
    }
    assert_eq!(sender.packet_count(), 0);
    let failure = audio.send_aac(&mut sender, 96, 0, 8207, |due, data| {
        if due.is_zero() {
            Ok(())
        } else {
            assert_eq!(data.bytes().len(), 8207);
            Err(io::Error::other("send failed"))
        }
    });
    assert!(failure.is_err());
    assert_eq!(
        (
            sender.next_sequence(),
            sender.packet_count(),
            sender.octet_count()
        ),
        (2, 1, 10)
    );
    audio
        .send_aac(&mut sender, 96, 0, 8207, |_, _| Ok(()))
        .unwrap();
    assert_eq!(sender.packet_count(), 3);
}

#[test]
fn replacement_of_the_source_stops_delivery_before_the_first_callback() {
    let folder = Folder::with_clip("talk.mp4");
    let stream = folder
        .open("talk.mp4")
        .only(Kind::Audio)
        .prepare_aac()
        .unwrap()
        .include_trimmed();
    fs::write(folder.path("talk.mp4"), b"changed").unwrap();
    let mut sender = Sender::new(1, 0);
    let err = stream
        .send_aac(&mut sender, 97, 0, 1200, |_, _| panic!())
        .unwrap_err();
    assert!(matches!(err.kind, ErrorKind::Changed));
    assert_eq!(sender.packet_count(), 0);
}

#[test]
fn playback_metadata_must_not_silently_expose_audio() {
    let mut track = mono(&[1024; 95]);
    track.is_enabled = false;
    assert!(matches!(stream(track), Err(ErrorKind::AacDisabled(0))));

    let mut movie = Movie::new(48_000, [mono(&[1024; 95])]);
    let header = |duration: u32| {
        movie
            .clip()
            .rewrite(&[b"moov", b"trak", b"mdia", b"mdhd"], |body| {
                body[16..20].copy_from_slice(&duration.to_be_bytes());
            })
    };
    let untrimmed = prepare(&header(97_280)).unwrap();
    assert_eq!((untrimmed.start_trim(), untrimmed.end_trim()), (0, 0));
    for duration in [97_024, 97_281] {
        assert!(matches!(
            prepare(&header(duration)),
            Err(ErrorKind::AacRtpTiming)
        ));
    }

    // Gapless metadata can trim a track even without an edit list.
    let name = atom(*b"name", b"\0\0\0\0iTunSMPB");
    let mean = atom(*b"mean", b"\0\0\0\0com.apple.iTunes");
    let data = atom(
        *b"data",
        b"\0\0\0\x01\0\0\0\0 00000000 00000400 00000100 0000000000017700",
    );
    let item = atom(*b"----", &[mean, name, data].concat());
    let meta = atom(*b"meta", &[vec![0; 4], atom(*b"ilst", &item)].concat());
    for outside in [meta.clone(), atom(*b"udta", &meta)] {
        let mut clip = movie.clip();
        clip.0.extend(&outside);
        assert!(matches!(prepare(&clip), Err(ErrorKind::AacGapless)));

        // Delivery still sees the metadata after the inspection note limit.
        let mut crowded = movie.clip();
        for i in 0..1001 {
            let name = format!("{i:04}");
            crowded
                .0
                .extend(atom(*name.as_bytes().first_chunk().unwrap(), &[]));
        }
        crowded.0.extend(outside);
        assert!(matches!(prepare(&crowded), Err(ErrorKind::AacGapless)));
    }
    movie.extra = atom(*b"udta", &meta);
    assert!(matches!(prepare(&movie.clip()), Err(ErrorKind::AacGapless)));
}

#[test]
fn movie_and_track_headers_cannot_cut_short_the_audible_samples() {
    let headers = |strip, movie_ticks: u32, track_ticks: u32| {
        Movie::new(240_000, [strip])
            .clip()
            .rewrite(&[b"moov", b"mvhd"], |body| {
                body[16..20].copy_from_slice(&movie_ticks.to_be_bytes());
            })
            .rewrite(&[b"moov", b"trak", b"tkhd"], |body| {
                body[20..24].copy_from_slice(&track_ticks.to_be_bytes());
            })
    };
    let full = mono(&[1024; 95]);
    let exact = 486_400;
    assert!(prepare(&headers(full.clone(), exact, exact)).is_ok());
    for (movie, track) in [(245_760, exact), (exact - 1, exact), (exact, exact - 1)] {
        let bad = headers(full.clone(), movie, track);
        assert!(matches!(prepare(&bad), Err(ErrorKind::AacPresentation)));
    }
    let cut = full.with_edits(&[[480_000, 1024, 0x1_0000]]);
    let trimmed = prepare(&headers(cut, 480_000, 480_000)).unwrap();
    assert_eq!((trimmed.start_trim(), trimmed.end_trim()), (1024, 256));
}

/// Point the first and only chunk at an absolute byte position.
fn at(clip: Clip, offset: usize) -> Clip {
    clip.rewrite(
        &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
        |body| {
            body[8..12].copy_from_slice(&u32::try_from(offset).unwrap().to_be_bytes());
        },
    )
}

#[test]
fn a_complete_sample_must_be_inside_one_top_level_media_body() {
    let mut movie = Movie::new(48_000, [mono(&[1024])]);
    movie.extra = atom(*b"mdat", &[0; 7]);
    let mut clip = movie.clip();
    let last = clip.0.len() - 7;
    let nested = clip.0.windows(4).position(|s| s == b"mdat").unwrap() + 4;
    assert!(nested < last - 8);
    clip.0.extend(atom(*b"mdat", &[2; 7]));
    for offset in [4, nested, last - 8, last - 1, last + 1, last + 7] {
        assert!(
            matches!(
                prepare(&at(Clip(clip.0.clone()), offset)),
                Err(ErrorKind::AacMediaData)
            ),
            "offset {offset}"
        );
    }
    assert!(prepare(&at(clip, last + 15)).is_ok());

    let mut clip = movie.clip();
    clip.0[last - 8..last - 4].fill(0);
    assert!(prepare(&clip).is_ok());
    clip.0[last - 8..last - 4].copy_from_slice(&1_u32.to_be_bytes());
    clip.0.splice(last..last, 23_u64.to_be_bytes());
    assert!(matches!(prepare(&clip), Err(ErrorKind::AacMediaData)));
    assert!(prepare(&at(clip, last + 8)).is_ok());
}

#[test]
fn the_range_index_is_bounded_without_preventing_inspection() {
    let mut clip = Movie::new(48_000, [mono(&[1024])]).clip();
    let extra = atom(*b"mdat", &[0]);
    clip.0.extend(extra.repeat(65_535));
    clip.0.extend(atom(*b"mdat", &[]));
    assert!(prepare(&clip).is_ok());
    clip.0.extend(extra);
    let source = media::spool(&clip.0[..]).unwrap();
    assert_eq!(source.tracks().len(), 1);
    assert!(matches!(
        source.only(Kind::Audio).prepare_aac().unwrap_err().kind,
        ErrorKind::AacMediaData
    ));
}

fn fragmented_audio(interval: Duration) -> Clip {
    let clip = Movie::new(48_000, [mono(&[1024, 1024])]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    let mut bytes = Vec::new();
    source
        .plan_as(media::Container::Mp4 {
            fragments: Some(interval),
        })
        .unwrap()
        .write(&mut bytes)
        .unwrap();
    Clip(bytes)
}

#[test]
fn fragment_duration_and_first_decode_time_must_agree_with_playback() {
    let clip = fragmented_audio(Duration::from_secs(1));
    let plain = prepare(&clip).unwrap();
    assert_eq!((plain.start_trim(), plain.end_trim()), (0, 0));
    let cutoff = Clip(clip.0.clone()).rewrite(&[b"moov", b"mvex", b"mehd"], |body| {
        assert_eq!(&body[4..], &2048_u32.to_be_bytes());
        body[4..].copy_from_slice(&1024_u32.to_be_bytes());
    });
    assert!(matches!(prepare(&cutoff), Err(ErrorKind::AacPresentation)));

    let late = clip.rewrite(&[b"moof", b"traf", b"tfdt"], |body| {
        body[4..].copy_from_slice(&1024_u64.to_be_bytes());
    });
    assert!(matches!(prepare(&late), Err(ErrorKind::AacRtpTiming)));
}

#[test]
fn sample_encryption_information_overrides_a_plain_audio_entry() {
    use crate::clip::{TABLES, words};

    let table = Movie::new(48_000, [mono(&[1024, 1024])]).clip();
    let fragment = fragmented_audio(Duration::from_secs(1));
    for (name, details, reason) in [
        (*b"senc", words(&[0, 2]), Refusal::Encrypted),
        (
            *b"sgpd",
            words(&[0, u32::from_be_bytes(*b"seig"), 1]),
            Refusal::Encrypted,
        ),
        (*b"saio", words(&[0, 1, 0]), Refusal::Packed),
        (*b"saiz", words(&[0, 0]), Refusal::Packed),
    ] {
        let extra = atom(name, &details);

        let flat = Clip(table.0.clone())
            .rewrite(
                &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
                |body| advance_offset(body, extra.len()),
            )
            .rewrite(&TABLES, |body| body.extend(&extra));
        let split = with_fragment_extra(&fragment, &extra);
        for changed in [flat, split] {
            let result = prepare(&changed);
            assert!(
                matches!(&result, Err(ErrorKind::Refused { reason: actual, .. }) if *actual == reason),
                "{result:?}"
            );
        }
    }
}

#[test]
fn a_missing_final_fragment_is_not_a_complete_track() {
    let mut clip = fragmented_audio(Duration::from_millis(1)).rewrite(
        &[b"moov", b"trak", b"mdia", b"mdhd"],
        |body| {
            body[16..20].fill(0);
        },
    );
    assert!(prepare(&clip).is_ok());
    let second = clip
        .0
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == b"moof")
        .nth(1)
        .unwrap()
        .0;
    clip.0.truncate(second - 4);
    assert!(matches!(prepare(&clip), Err(ErrorKind::AacPresentation)));

    // In a streaming initialization segment the only nonzero duration
    // may be mehd. A movie-wide duration suffices for a single track.
    let clip = clip
        .rewrite(&[b"moov", b"mvhd"], |body| body[16..20].fill(0))
        .rewrite(&[b"moov", b"trak", b"tkhd"], |body| body[20..24].fill(0));
    assert!(matches!(prepare(&clip), Err(ErrorKind::AacPresentation)));
}

#[test]
fn only_rounding_can_make_the_track_header_longer() {
    let on = |ticks: u32| {
        Movie::new(1000, [mono(&[1024])])
            .clip()
            .rewrite(&[b"moov", b"trak", b"tkhd"], |body| {
                body[20..24].copy_from_slice(&ticks.to_be_bytes());
            })
    };
    assert!(prepare(&on(22)).is_ok());
    for wrong in [21, 23] {
        assert!(matches!(
            prepare(&on(wrong)),
            Err(ErrorKind::AacPresentation)
        ));
    }
    let mut movie = Movie::new(1000, [mono(&[1024]), Strip::video(1000, [500])]).clip();
    movie = movie.rewrite(&[b"moov", b"mvhd"], |body| {
        body[16..20].copy_from_slice(&500_u32.to_be_bytes());
    });
    assert!(prepare(&movie).is_ok());
}

#[test]
fn repeated_chunks_cannot_multiply_the_spooled_payload() {
    let clip = Movie::new(48_000, [mono(&[1024; 64])]).clip();
    assert!(prepare(&clip).is_ok());
    let repeated = clip
        .rewrite(
            &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
            |body| {
                let (offsets, tail) = body[8..].as_chunks_mut::<4>();
                assert_eq!(tail, []);
                offsets.fill(offsets[0]);
            },
        )
        .rewrite(&[b"mdat"], |body| body.truncate(7));
    assert!(matches!(prepare(&repeated), Err(ErrorKind::AacPayloadSize)));
}

/// Append metadata without moving the payload relative to the trun offset.
fn with_fragment_extra(clip: &Clip, extra: &[u8]) -> Clip {
    Clip(clip.0.clone())
        .rewrite(&[b"moof", b"traf", b"trun"], |body| {
            advance_offset(body, extra.len());
        })
        .rewrite(&[b"moof", b"traf"], |body| body.extend(extra))
}

fn advance_offset(body: &mut [u8], added: usize) {
    let old = u32::from_be_bytes(body[8..12].try_into().unwrap());
    let next = old + u32::try_from(added).unwrap();
    body[8..12].copy_from_slice(&next.to_be_bytes());
}

#[test]
fn metadata_in_a_track_fragment_can_also_hide_audio() {
    let clip = fragmented_audio(Duration::from_secs(1));
    for tag in [*b"udta", *b"meta", *b"ilst", *b"----"] {
        let changed = with_fragment_extra(&clip, &atom(tag, b"iTunSMPB"));
        assert!(matches!(prepare(&changed), Err(ErrorKind::AacGapless)));
    }
    let ordinary = with_fragment_extra(&clip, &atom(*b"free", &[0; 8]));
    assert!(prepare(&ordinary).is_ok());
}
