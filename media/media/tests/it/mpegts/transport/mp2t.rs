//! Compare the complete stream, its own program clock and every scheduled datagram.

use std::fs;
use std::io;
use std::time::Duration;

use media::rtp::{Mp2t, Packet, Sender};
use media::{Action, Container, ErrorKind, Kind, Plan};
use media_mpegts::Packet as Transport;

use super::{TS, source, video};
use crate::clip::Clip;
use crate::plan::Folder;

const FIRST: u32 = u32::MAX - 3;

fn compare(plan: &Plan<Container>, budget: u16) -> Vec<Duration> {
    let mut stream = Vec::new();
    plan.write(&mut stream).unwrap();
    let (transport, trailing) = stream.as_chunks::<188>();
    assert_eq!(trailing, b"");
    let mut original = transport.iter();
    let mut sender = Sender::new(23, u16::MAX - 2);
    let mut sequence = sender.next_sequence();
    let mut times = Vec::new();
    let mut clocks = Vec::new();
    let mut groups = Vec::new();
    plan.send_mp2t(&mut sender, FIRST, budget, |due, pending| {
        let datagram = pending.bytes();
        assert!(datagram.len() <= usize::from(budget));
        let packet = Packet::decode(datagram).unwrap();
        let group = Mp2t::read(&packet).unwrap();
        assert_eq!(packet.header.ssrc, 23);
        assert_eq!(packet.header.sequence, sequence);
        sequence = sequence.wrapping_add(1);
        assert!(!group.discontinuity);
        let ticks = group.timestamp.wrapping_sub(FIRST);
        let nanos = due.as_nanos();
        // Rounding to nanoseconds and to 90 kHz happens independently.
        assert!(u128::from(ticks) * 100_000 < (nanos + 1) * 9);
        assert!((u128::from(ticks) + 1) * 100_000 > nanos * 9);
        for (i, ts) in group.packets().enumerate() {
            assert_eq!(ts, original.next().unwrap());
            let packet = Transport::read(ts).unwrap();
            if let Some(pcr) = packet.adaptation().and_then(|field| field.pcr) {
                assert_eq!(i, 0, "a clock starts a new datagram");
                let index = stream.len() / 188 - original.len() - 1;
                clocks.push((index * 188 + 10, pcr.ticks(), nanos));
            }
        }
        groups.push(packet.payload.len());
        times.push(due);
        Ok(())
    })
    .unwrap();
    assert_eq!(original.len(), 0);
    assert_eq!(sender.next_sequence(), sequence);
    assert_eq!(sender.packet_count() as usize, times.len());
    assert_eq!(sender.octet_count() as usize, stream.len());
    assert_eq!(times[0], Duration::ZERO);
    assert!(times.windows(2).all(|t| t[1] > t[0]));

    // Leaving off the 12-byte header must preserve every byte and deadline.
    let mut raw = Vec::new();
    let mut at = 0;
    plan.send_mpeg_ts(budget - 12, |due, bytes| {
        assert_eq!(bytes, &stream[at..at + bytes.len()]);
        assert_eq!(bytes.len(), groups[raw.len()]);
        at += bytes.len();
        raw.push(due);
        Ok(())
    })
    .unwrap();
    assert_eq!(at, stream.len());
    assert_eq!(raw, times);

    // Reconstruct PCR instants from the scheduled sync bytes, using the
    // previous interval's rate for the ten bytes before the sample.
    let start = u128::try_from(clocks[0].0).unwrap() * u128::from(clocks[1].1 - clocks[0].1);
    let width = (clocks[1].0 - clocks[0].0) as u128;
    for pair in clocks.windows(2) {
        let [(left, a, _), (right, b, due)] = pair else {
            unreachable!()
        };
        let distance = (right - left) as u128;
        let since_start = u128::from(b - clocks[0].1) * width + start;
        let expected = (since_start * distance - 10 * u128::from(b - a) * width) * 1000
            / (27 * width * distance);
        assert_eq!(*due, expected);
    }
    assert_eq!(clocks.last().unwrap().0, stream.len() - 178);
    times
}

#[test]
fn b_pictures_and_transport_bytes_are_unchanged_at_every_datagram_budget() {
    for name in ["talk.mp4", "talk.frag.mp4", "x264.mp4"] {
        let plan = media::open(Clip::path(name))
            .unwrap()
            .only(Kind::Video)
            .plan_as(TS)
            .unwrap();
        let single = compare(&plan, 200);
        let grouped = compare(&plan, 1328);
        let largest = compare(&plan, u16::MAX);
        assert!(single.len() > grouped.len());
        assert!(grouped.len() >= largest.len());
        assert_eq!(single.last(), largest.last());
        assert_eq!(compare(&plan.clone(), 1328), grouped);
    }
}

#[test]
fn one_picture_and_sparse_pictures_keep_the_terminal_clock() {
    let mut one = video();
    one.samples.truncate(1);
    let single = source(one).plan_as(TS).unwrap();
    assert_eq!(compare(&single, u16::MAX).len(), 3);

    let mut sparse = video();
    sparse.samples[0].duration = 21_000;
    let two = source(sparse).plan_as(TS).unwrap();
    let times = compare(&two, u16::MAX);
    assert!(times.len() >= 10);
}

#[test]
fn a_refused_send_never_commits_the_failed_packet() {
    let plan = source(video()).plan_as(TS).unwrap();
    let mut sender = Sender::new(3, u16::MAX);
    let mut count = 0;
    let refused = plan
        .send_mp2t(&mut sender, 0, 200, |_, _| {
            count += 1;
            if count == 2 {
                Err(io::Error::other("no send"))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
    assert_eq!(refused.action, Action::Stream);
    assert!(matches!(refused.kind, ErrorKind::Io(_)));
    assert_eq!(count, 2);
    assert_eq!(sender.packet_count(), 1);
    assert_eq!(sender.octet_count(), 188);
    assert_eq!(sender.next_sequence(), 0);

    let mut calls = 0;
    let refused = plan
        .send_mpeg_ts(189, |_, bytes| {
            calls += 1;
            assert_eq!(bytes.len(), 188);
            Err(io::Error::other("closed"))
        })
        .unwrap_err();
    assert_eq!(refused.action, Action::Stream);
    assert!(matches!(refused.kind, ErrorKind::Io(_)));
    assert_eq!(calls, 1);
    compare(&plan, 201);
}

#[test]
fn incompatible_plans_budgets_and_changed_sources_fail_before_the_first_packet() {
    let mut sender = Sender::new(3, 4);
    let folder = Folder::with_clip("talk.mp4");
    let source = folder.open("talk.mp4");
    let other = source.plan_as(Container::Matroska).unwrap();
    let err = other
        .send_mp2t(&mut sender, 0, 200, |_, _| panic!())
        .unwrap_err();
    assert!(matches!(err.kind, ErrorKind::Mp2tPlan));
    let plan = source.only(Kind::Video).plan_as(TS).unwrap();
    let err = other.send_mpeg_ts(188, |_, _| panic!()).unwrap_err();
    assert!(matches!(err.kind, ErrorKind::Mp2tPlan));
    for budget in [0, 12, 187] {
        let err = plan.send_mpeg_ts(budget, |_, _| panic!()).unwrap_err();
        assert!(matches!(err.kind, ErrorKind::TransportBudget(b) if b == budget));
    }
    for budget in [0, 12, 199] {
        let err = plan
            .send_mp2t(&mut sender, 0, budget, |_, _| panic!())
            .unwrap_err();
        assert!(matches!(err.kind, ErrorKind::Mp2tBudget(b) if b == budget));
    }
    let file = folder.path("talk.mp4");
    let mut first = true;
    let err = plan
        .send_mp2t(&mut sender, 0, 1328, |_, _| {
            if first {
                fs::write(&file, b"changed")?;
                first = false;
            }
            Ok(())
        })
        .unwrap_err();
    assert!(matches!(err.kind, ErrorKind::Changed));
    let err = plan
        .send_mp2t(&mut sender, 0, 1328, |_, _| panic!())
        .unwrap_err();
    assert!(matches!(err.kind, ErrorKind::Changed));
    let err = plan.send_mpeg_ts(1316, |_, _| panic!()).unwrap_err();
    assert!(matches!(err.kind, ErrorKind::Changed));
}
