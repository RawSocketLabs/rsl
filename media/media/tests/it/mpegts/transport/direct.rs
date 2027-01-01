//! Compare direct H.264 RTP with original timing and the prepared elementary stream.

use std::fs;
use std::io;
use std::time::Duration;

use media::rtp::{self, H264, H264Assembler, Packet, Sender};
use media::{Action, AvcStream, Caveat, ErrorKind, Kind, Refusal, Source, Stored};
use media_isobmff::Code;
use media_mpegts::MuxError;

use super::{TS, source, video};
use crate::clip::Clip;
use crate::plan::Folder;

const INITIAL: u32 = u32::MAX - 12_345;

/// Rejoin datagrams without reading any of the private spool framing.
fn recover(stream: &AvcStream, budget: u16, times: &[(u32, u64, u64)]) -> Vec<u8> {
    let mut sender = Sender::new(88, u16::MAX - 2);
    let mut receiver = H264Assembler::new(123, 8 << 20);
    let mut sequence = sender.next_sequence();
    let mut result = Vec::new();
    let mut previous = Duration::ZERO;
    let mut first = true;
    let mut pictures = 0;
    let mut octets = 0;
    stream
        .send_h264(&mut sender, 123, INITIAL, budget, |due, pending| {
            let bytes = pending.bytes();
            assert!(bytes.len() <= usize::from(budget));
            let packet = Packet::decode(bytes).unwrap();
            let (pts, dts, duration) = times[pictures];
            assert_eq!(packet.header.timestamp, INITIAL.wrapping_add(pts));
            assert_eq!(packet.header.sequence, sequence);
            assert_eq!(packet.header.ssrc, 88);
            assert!(due >= previous);
            let nanos = |ticks| u128::from(ticks) * 1_000_000_000 / 90_000;
            if first {
                assert_eq!(due.as_nanos(), nanos(dts));
            }
            assert!(due.as_nanos() < nanos(dts + duration.min(4500)));
            previous = due;
            sequence = sequence.wrapping_add(1);
            octets += u32::try_from(packet.payload.len()).unwrap();
            let mut units = receiver.push(&packet).unwrap();
            assert!(!units.interrupted());
            if let Some(unit) = units.next() {
                if first {
                    assert_eq!(unit[0], 9);
                }
                result.extend_from_slice(&[0, 0, 0, 1]);
                result.extend_from_slice(unit);
                assert_eq!(units.next(), None);
            } else {
                assert!(!packet.header.marker);
            }
            first = packet.header.marker;
            pictures += usize::from(first);
            Ok(())
        })
        .unwrap();
    assert!(first);
    assert!(!receiver.reset());
    assert_eq!(pictures, times.len());
    assert_eq!(pictures, stream.pictures());
    assert_eq!(sender.next_sequence(), sequence);
    assert_eq!(sender.octet_count(), octets);
    assert_eq!(result.len() as u64, stream.annex_b_bytes());
    result
}

fn compare(original: &Source, reversals: usize) {
    let selected = original.only(Kind::Video);
    let stream = selected.prepare_h264().unwrap();
    let Stored::Mp4(stored) = original.stored() else {
        panic!()
    };
    let track = &stored.tracks[0];
    let config = track.entries[0].get(Code::AVCC).unwrap();
    assert_eq!(stream.track(), 0);
    assert_eq!(stream.profile_level_id(), config[1..4]);
    let rate = u64::from(track.timing.clock.ticks_per_second());
    let convert = |n: i64| u64::try_from(n).unwrap() * 90_000 / rate;
    let times: Vec<_> = stored
        .samples
        .iter()
        .filter(|s| s.track == 0)
        .flat_map(|s| s.packets())
        .map(|p| {
            (
                u32::try_from(convert(p.pts.unwrap())).unwrap(),
                convert(p.dts.unwrap()),
                p.duration.unwrap() * 90_000 / rate,
            )
        })
        .collect();
    assert_eq!(
        times.windows(2).filter(|t| t[0].0 > t[1].0).count(),
        reversals
    );
    let earliest = u64::from(times.iter().map(|t| t.0).min().unwrap());
    assert!(stream.caveats().iter().any(|c| matches!(c,
        Caveat::TransportStart { track: 0, pts, dts: 0, .. } if *pts == earliest
    )));
    assert_eq!(
        stream.duration_ticks(),
        times.iter().map(|t| t.2).sum::<u64>()
    );

    let mut expected = Vec::new();
    let program = selected.plan_as(TS).unwrap();
    let mut transport = Vec::new();
    program.write(&mut transport).unwrap();
    media::spool(&transport[..])
        .unwrap()
        .elementary(0)
        .unwrap()
        .write(&mut expected)
        .unwrap();
    for budget in [H264::MIN_DATAGRAM_BYTES, 37, 1200, u16::MAX] {
        assert_eq!(recover(&stream.clone(), budget, &times), expected);
    }
}

#[test]
fn direct_and_multiplexed_output_have_identical_pictures_and_reordered_timestamps() {
    for (file, reversals) in [("talk.mp4", 28), ("talk.frag.mp4", 28), ("x264.mp4", 0)] {
        compare(&media::open(Clip::path(file)).unwrap(), reversals);
    }
    let mov = Clip::load("talk.mp4").patch(b"ftypisom", b"ftypqt  ");
    compare(&media::spool(&mov.0[..]).unwrap(), 28);
}

#[test]
fn a_slow_picture_is_paced_without_the_program_clock_limit() {
    let mut track = video();
    track.samples[0].duration = 30_000;
    let original = source(track);
    assert!(original.plan_as(TS).is_err());
    let stream = original.keep([0]).prepare_h264().unwrap();
    let times = [(0, 0, 90_000), (90_000, 90_000, 3003)];
    let _ = recover(&stream, 50, &times);
}

#[test]
fn fragment_deadlines_use_original_bytes_and_round_independently() {
    let mut track = video();
    track.samples[0].duration = 30_000;
    let stream = source(track).keep([0]).prepare_h264().unwrap();
    let mut sender = Sender::new(1, 0);
    let mut sizes = Vec::new();
    let mut offset = 0;
    let mut index = 0;
    stream
        .send_h264(&mut sender, 96, 0, 23, |due, pending| {
            let packet = Packet::decode(pending.bytes()).unwrap();
            sizes.push((offset, due));
            offset += match H264::read(&packet, 96).unwrap() {
                H264::Single(unit) => 4 + unit.len(),
                H264::FuA { start, data, .. } => 5 * usize::from(start) + data.len(),
                _ => panic!("unexpected aggregate"),
            };
            if packet.header.marker {
                let (begin, window) = [(0_u128, 4500_u128), (90_000, 3003)][index];
                assert!(sizes.len() > 3);
                for (at, time) in sizes.drain(..) {
                    let total = offset as u128;
                    let ns =
                        (begin * total + window * at as u128) * 1_000_000_000 / (90_000 * total);
                    assert_eq!(time.as_nanos(), ns);
                }
                offset = 0;
                index += 1;
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(index, 2);
    assert_eq!(offset, 0);
}

#[test]
fn preparation_checks_real_slices_and_the_complete_selection() {
    let mut wrong = video();
    wrong.samples.swap(0, 1);
    wrong.samples[0].is_key = true;
    let err = source(wrong).keep([0]).prepare_h264().unwrap_err();
    assert!(matches!(
        err.kind,
        ErrorKind::Refused {
            track: Some(0),
            reason: Refusal::TransportMux(MuxError::Start)
        }
    ));
    let mut damaged = video();
    damaged.samples[1].body = vec![0, 0, 0, 9, 1];
    assert!(source(damaged).keep([0]).prepare_h264().is_err());
    let movie = media::open(Clip::path("talk.mp4")).unwrap();
    assert!(matches!(
        movie.keep([0, 1]).prepare_h264().unwrap_err().kind,
        ErrorKind::TransportInput
    ));
    assert!(matches!(
        movie
            .only(Kind::Video)
            .range(..Duration::from_secs(1))
            .prepare_h264()
            .unwrap_err()
            .kind,
        ErrorKind::TransportRange
    ));
}

#[test]
fn invalid_sessions_and_changed_sources_cannot_start_sending() {
    let folder = Folder::with_clip("talk.mp4");
    let stream = folder
        .open("talk.mp4")
        .only(Kind::Video)
        .prepare_h264()
        .unwrap();
    let mut sender = Sender::new(1, 2);
    for pt in [0, 33, 95, 128, 255] {
        let err = stream
            .send_h264(&mut sender, pt, 0, 1200, |_, _| panic!())
            .unwrap_err();
        assert!(matches!(err.kind, ErrorKind::H264PayloadType(n) if n == pt));
    }
    for limit in [0, 12, 14] {
        let err = stream
            .send_h264(&mut sender, 96, 0, limit, |_, _| panic!())
            .unwrap_err();
        assert!(matches!(err.kind, ErrorKind::Rtp(rtp::Error::H264Budget(n)) if n == limit));
    }
    assert_eq!(sender.packet_count(), 0);
    let file = folder.path("talk.mp4");
    let mut first = true;
    let err = stream
        .send_h264(&mut sender, 127, 0, 1200, |_, _| {
            if first {
                fs::write(&file, b"changed")?;
                first = false;
            }
            Ok(())
        })
        .unwrap_err();
    assert!(matches!(err.kind, ErrorKind::Changed));
    let err = stream
        .send_h264(&mut sender, 127, 0, 1200, |_, _| panic!())
        .unwrap_err();
    assert!(matches!(err.kind, ErrorKind::Changed));
}

#[test]
fn failing_mid_fragment_confirms_only_the_preceding_datagrams() {
    let stream = source(video()).keep([0]).prepare_h264().unwrap();
    let mut sender = Sender::new(3, u16::MAX);
    let mut octets = 0;
    let mut count = 0;
    let error = stream
        .send_h264(&mut sender, 96, 0, 15, |_, pending| {
            let packet = Packet::decode(pending.bytes()).unwrap();
            if matches!(
                H264::read(&packet, 96).unwrap(),
                H264::FuA { start: false, .. }
            ) {
                return Err(io::Error::other("interrupted"));
            }
            count += 1;
            octets += u32::try_from(packet.payload.len()).unwrap();
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.action, Action::Stream);
    assert!(matches!(error.kind, ErrorKind::Io(_)));
    assert!(count >= 2);
    assert_eq!(sender.packet_count(), count);
    assert_eq!(sender.octet_count(), octets);
    assert_eq!(sender.next_sequence(), u16::try_from(count - 1).unwrap());
}
