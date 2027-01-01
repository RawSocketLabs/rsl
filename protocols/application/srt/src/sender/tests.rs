use super::*;
use crate::{Measurements, Position, Rates};
use alloc::vec::Vec;

const LOCAL: u32 = 42;
const PEER: u32 = 88;
const FIRST: u32 = 100;
const MASK: u32 = 0x7fff_ffff;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn connection() -> Connection {
    Connection {
        local: LOCAL,
        peer: PEER,
        initial: FIRST,
        latency: ms(120),
        window: 8,
        payload_limit: 1456,
    }
}

fn full(next: u32, available: u32) -> Vec<u8> {
    let mut bytes = Measurements {
        next,
        available,
        rtt: 10_000,
        variation: 150,
    }
    .to_bytes()
    .unwrap();
    bytes.extend(
        Rates {
            packets: 0,
            capacity: 0,
            bytes: 0,
        }
        .to_bytes()
        .unwrap(),
    );
    bytes
}

fn ack(sender: &mut Sender, now: u64, serial: u32, body: &[u8]) -> Option<Packet<'static>> {
    sender
        .receive(
            ms(now),
            &Packet::control(control::ACK, serial, 0, LOCAL, body),
        )
        .unwrap()
}

fn loss(sender: &mut Sender, now: u64, words: &[u32]) {
    let bytes: Vec<_> = words.iter().flat_map(|x| x.to_be_bytes()).collect();
    let report = Packet::control(control::NAK, 0, 0, LOCAL, &bytes);
    assert_eq!(sender.receive(ms(now), &report).unwrap(), None);
}

fn send(sender: &mut Sender, now: u64, byte: u8) {
    assert!(sender.send(ms(now), &[byte]).unwrap().is_some());
}

fn repair(sender: &mut Sender, now: u64, original: u64, seq: u32, number: u32, byte: u8) {
    let packet = sender.poll(ms(now)).unwrap().unwrap();
    assert_eq!(
        packet.header,
        Header::Data {
            sequence: seq,
            message: number,
            key: 0,
            ordered: false,
            retransmitted: true,
            position: Position::Single
        }
    );
    assert_eq!(packet.destination, PEER);
    assert_eq!(packet.timestamp, timestamp(ms(original)));
    assert_eq!(packet.payload, [byte]);
}

//~ models ietf-sharabayko-srt#4.8.1
#[test]
fn cumulative_ack_respects_flow_credit_and_only_full_acks_elicit_ackack() {
    let mut s = Connection {
        window: 2,
        ..connection()
    }
    .sender();
    let first = s.send(ms(9), b"one").unwrap().unwrap();
    assert_eq!(first, Packet::data(FIRST, 1, 9_000, PEER, b"one"));
    send(&mut s, 10, 2);
    assert_eq!(s.send_at(), None);
    assert_eq!(s.send(ms(11), b"wait").unwrap(), None);
    assert_eq!(s.in_flight(), 2);
    assert_eq!(ack(&mut s, 12, 0, &(FIRST + 1).to_be_bytes()), None);
    assert_eq!(s.in_flight(), 1);
    assert_eq!(ack(&mut s, 13, 0, &full(FIRST + 1, 3)[..16]), None);
    send(&mut s, 14, 3);
    assert_eq!(s.send_at(), None);
    let body = full(FIRST + 3, 0);
    assert_eq!(
        ack(&mut s, 15, 7, &body),
        Some(Packet::control(control::ACK_ACK, 7, 15_000, PEER, &[0; 4]))
    );
    assert_eq!(s.in_flight(), 0);
    assert_eq!(s.send_at(), None);
    assert!(ack(&mut s, 16, 8, &full(FIRST + 3, 8)).is_some());
    assert!(ack(&mut s, 17, 7, &body).is_some());
    assert!(s.send_at().is_some());
    assert_eq!(s.drain_at(), Some(ms(134)));
}

#[test]
fn impossible_ack_cannot_open_or_close_the_window() {
    let mut s = connection().sender();
    send(&mut s, 0, 3);
    for n in [FIRST - 1, FIRST + 2, (1 << 31) | (FIRST + 1)] {
        assert_eq!(ack(&mut s, 1, 4, &full(n, 0)), None);
    }
    let body = full(FIRST + 1, 0);
    let wrong = Packet::control(control::ACK, 4, 0, LOCAL + 1, &body);
    assert_eq!(s.receive(ms(2), &wrong).unwrap(), None);
    assert_eq!(ack(&mut s, 2, 9, &body[..4]), None);
    assert_eq!(ack(&mut s, 2, 9, &body[..15]), None);
    assert_eq!(s.in_flight(), 1);
    assert!(s.send_at().is_some());
    assert_eq!(s.drain_at(), None);
}

//~ models ietf-sharabayko-srt#4.8.2
#[test]
fn overlapping_naks_are_clipped_merged_and_retired_in_sequence_order() {
    let mut s = connection().sender();
    for i in 0..6u8 {
        send(&mut s, u64::from(i), i);
    }
    loss(
        &mut s,
        7,
        &[105, 0x8000_0063, 103, 102, 0x8000_0065, 103, 999],
    );
    loss(&mut s, 8, &[105, 101, 105]);
    assert!(s.send(ms(9), b"wait").unwrap().is_none());
    repair(&mut s, 9, 0, 100, 1, 0);
    assert!(ack(&mut s, 10, 1, &full(103, 8)).is_some());
    repair(&mut s, 11, 3, 103, 4, 3);
    repair(&mut s, 12, 5, 105, 6, 5);
    assert_eq!(s.poll(ms(13)).unwrap(), None);
    assert_eq!(s.in_flight(), 3);
    send(&mut s, 14, 6);
    loss(&mut s, 15, &[103, 106]);
    repair(&mut s, 16, 3, 103, 4, 3);
    repair(&mut s, 17, 14, 106, 7, 6);
}

#[test]
fn damaged_lists_are_atomic_and_huge_ranges_are_never_expanded() {
    let mut s = connection().sender();
    send(&mut s, 0, 4);
    loss(&mut s, 1, &[FIRST, 0x8000_0064]);
    loss(&mut s, 1, &[FIRST, 0x8000_0064, 98]);
    loss(&mut s, 1, &[FIRST; 365]);
    assert_eq!(s.poll(ms(2)).unwrap(), None);
    loss(&mut s, 3, &[0x8000_0000, 0x3fff_ffff]);
    repair(&mut s, 4, 0, FIRST, 1, 4);
    assert_eq!(s.poll(ms(5)).unwrap(), None);
}

#[test]
fn a_range_and_cumulative_ack_can_cross_the_sequence_wrap() {
    let mut s = Connection {
        initial: MASK - 1,
        ..connection()
    }
    .sender();
    for i in 0..4u8 {
        send(&mut s, u64::from(i), i);
    }
    loss(&mut s, 4, &[u32::MAX, 1]);
    repair(&mut s, 5, 1, MASK, 2, 1);
    repair(&mut s, 6, 2, 0, 3, 2);
    assert!(ack(&mut s, 7, 2, &full(2, 8)).is_some());
    assert_eq!(s.in_flight(), 0);
    assert_eq!(s.poll(ms(8)).unwrap(), None);
    let next = s.send(ms(9), b"five").unwrap().unwrap();
    assert_eq!(next, Packet::data(2, 5, 9000, PEER, b"five"));
}

#[test]
fn a_lost_final_packet_is_retried_until_ack_or_expiry() {
    let mut s = connection().sender();
    send(&mut s, 0, 42);
    assert_eq!(s.deadline(), ms(60));
    assert_eq!(s.poll(ms(59)).unwrap(), None);
    repair(&mut s, 60, 0, FIRST, 1, 42);
    assert_eq!(s.deadline(), ms(710));
    assert_eq!(s.poll(ms(709)).unwrap(), None);
    repair(&mut s, 999, 0, FIRST, 1, 42);
    assert_eq!(s.deadline(), ms(1000));
    assert_eq!(s.poll(ms(1000)), Err(Error::Expired));
    assert_eq!(s.send(ms(1000), b"new"), Err(Error::Expired));
    assert_eq!(s.in_flight(), 1);
}

//~ models ietf-sharabayko-srt#5.1.2
#[test]
fn pacing_is_shared_by_media_and_repairs_and_does_not_consume_blocked_input() {
    let mut s = connection()
        .sender()
        .with_bandwidth(NonZeroU32::new(1_000_000).unwrap());
    assert!(s.send(ms(0), &[1; 1456]).unwrap().is_some());
    assert_eq!(s.send_at(), Some(Duration::from_micros(1472)));
    assert!(s.send(ms(1), b"wait").unwrap().is_none());
    loss(&mut s, 1, &[FIRST]);
    assert_eq!(s.poll(ms(1)).unwrap(), None);
    assert_eq!(s.deadline(), Duration::from_micros(1472));
    assert_eq!(s.send_at(), None);
    assert_eq!(s.poll(ms(2)).unwrap().unwrap().timestamp, 0);
    assert_eq!(s.send_at(), Some(Duration::from_micros(3472)));
    assert!(s.send(ms(3), b"wait").unwrap().is_none());
    let new = s.send(ms(4), &[2; 656]).unwrap().unwrap();
    assert_eq!(new, Packet::data(FIRST + 1, 2, 4_000, PEER, &[2; 656]));
    assert_eq!(s.send_at(), Some(Duration::from_micros(5372)));
}

#[test]
fn empty_and_oversized_inputs_preserve_the_next_sequence() {
    let mut s = connection().sender();
    for payload in [&[][..], &[1; 1457]] {
        assert_eq!(
            s.send(ms(0), payload),
            Err(Error::Payload {
                bytes: payload.len(),
                limit: 1456
            })
        );
        assert_eq!(s.in_flight(), 0);
    }
    let clock = Duration::from_micros((1 << 32) + 13);
    let pkt = s.send(clock, b"first").unwrap().unwrap();
    assert_eq!(pkt, Packet::data(FIRST, 1, 13, PEER, b"first"));
    let retry = s.poll(clock + ms(60)).unwrap().unwrap();
    assert_eq!(retry.timestamp, 13);
}

#[test]
fn controls_report_disconnect_and_keep_the_idle_session_alive() {
    let mut s = connection().sender();
    assert_eq!(s.deadline(), ms(1_000));
    assert_eq!(s.poll(ms(999)).unwrap(), None);
    assert_eq!(
        s.poll(ms(1_000)).unwrap(),
        Some(Packet::control(
            control::KEEP_ALIVE,
            0,
            1_000_000,
            PEER,
            &[0; 4]
        ))
    );
    assert_eq!(s.deadline(), ms(2_000));
    for padding in [&[][..], &[0; 4]] {
        let remote = Packet::control(control::SHUTDOWN, 0, 0, LOCAL, padding);
        assert_eq!(s.receive(ms(1_001), &remote), Err(Error::Shutdown));
        let error = Packet::control(control::PEER_ERROR, 4000, 0, LOCAL, padding);
        assert_eq!(s.receive(ms(1_001), &error), Err(Error::Peer(4000)));
    }
    let junk = Packet::control(control::SHUTDOWN, 0, 0, LOCAL, &[0, 0]);
    assert_eq!(s.receive(ms(1_001), &junk).unwrap(), None);
    assert_eq!(
        s.shutdown(ms(1_009)),
        Packet::control(control::SHUTDOWN, 0, 1_009_000, PEER, &[0; 4])
    );
}

#[test]
fn queued_range_resets_after_a_partial_ack_and_slot_reuse() {
    let mut s = Connection {
        initial: MASK - 10,
        window: 64,
        ..connection()
    }
    .sender();
    for round in 0..200u32 {
        let now = u64::from(round) * 100;
        let first = (MASK - 10 + 64 * round) & MASK;
        for i in 0..64 {
            send(&mut s, now + i, u8::try_from(i).unwrap());
        }
        assert!(s.send_at().is_none());
        loss(
            &mut s,
            now + 64,
            &[first | 0x8000_0000, (first + 63) & MASK],
        );
        assert!(ack(&mut s, now + 65, round * 2, &full((first + 63) & MASK, 64)).is_some());
        repair(
            &mut s,
            now + 66,
            now + 63,
            (first + 63) & MASK,
            64 * (round + 1),
            63,
        );
        assert!(
            ack(
                &mut s,
                now + 67,
                round * 2 + 1,
                &full((first + 64) & MASK, 64)
            )
            .is_some()
        );
        assert_eq!(s.in_flight(), 0);
        assert!(s.send_at().is_some());
    }
}

#[test]
fn small_and_full_credit_reports_use_the_same_wrapping_clock() {
    let mut s = connection().sender();
    send(&mut s, 0, 1);
    let open = full(FIRST + 1, 8);
    let closed = full(FIRST + 1, 0);
    let accept = |s: &mut Sender, time, serial, body: &[u8]| {
        s.receive(
            ms(10),
            &Packet::control(control::ACK, serial, time, LOCAL, body),
        )
        .unwrap()
    };
    assert!(accept(&mut s, u32::MAX - 4, 5, &open).is_some());
    assert!(accept(&mut s, u32::MAX - 5, 0, &closed[..16]).is_none());
    assert!(s.send_at().is_some());
    assert!(accept(&mut s, 2, 0, &closed[..16]).is_none());
    assert!(s.send_at().is_none());
    assert!(accept(&mut s, u32::MAX, 6, &open).is_some());
    assert!(s.send_at().is_none());
    assert!(accept(&mut s, 4, 7, &open).is_some());
    assert!(s.send_at().is_some());
}

#[test]
fn feedback_cannot_retire_a_packet_after_expiry() {
    let mut s = connection().sender();
    send(&mut s, 0, 42);
    let body = full(FIRST + 1, 8);
    let reply = Packet::control(control::ACK, 1, 0, LOCAL, &body);
    assert_eq!(s.receive(ms(1_000), &reply), Err(Error::Expired));
    assert_eq!(s.in_flight(), 1);
    assert_eq!(s.drain_at(), None);
    assert_eq!(s.poll(ms(1_000)), Err(Error::Expired));
}

#[test]
fn measured_round_trip_and_consecutive_timeouts_control_retries() {
    let mut s = Connection {
        latency: ms(1600),
        ..connection()
    }
    .sender();
    let mut report = full(FIRST, 8);
    report[4..8].copy_from_slice(&400_000u32.to_be_bytes());
    assert!(ack(&mut s, 0, 1, &report).is_some());
    send(&mut s, 0, 1);
    assert_eq!(s.deadline(), ms(570));
    send(&mut s, 300, 2);
    assert_eq!(s.poll(ms(400)).unwrap(), None);
    assert!(ack(&mut s, 400, 2, &full(FIRST + 1, 8)).is_some());
    assert_eq!(s.poll(ms(699)).unwrap(), None);
    assert!(ack(&mut s, 700, 3, &full(FIRST + 2, 8)).is_some());
    assert_eq!(s.in_flight(), 0);
}

#[test]
fn light_ack_consumes_advertised_space_before_the_flight_cap() {
    let mut s = Connection {
        window: 2,
        ..connection()
    }
    .sender();
    assert!(ack(&mut s, 0, 1, &full(FIRST, 4)).is_some());
    send(&mut s, 1, 1);
    send(&mut s, 2, 2);
    assert!(s.send_at().is_none());
    assert_eq!(ack(&mut s, 3, 0, &(FIRST + 2).to_be_bytes()), None);
    send(&mut s, 4, 3);
    send(&mut s, 5, 4);
    assert!(s.send_at().is_none());
}

#[test]
fn answer_overtaken_full_ack_without_applying_old_credit_across_wrap() {
    let mut s = Connection {
        initial: MASK - 1,
        window: 3,
        ..connection()
    }
    .sender();
    send(&mut s, 0, 1);
    send(&mut s, 1, 2);
    assert_eq!(ack(&mut s, 2, 0, &0u32.to_be_bytes()), None);
    let late = full(MASK, 0);
    assert_eq!(
        ack(&mut s, 3, 8, &late),
        Some(Packet::control(control::ACK_ACK, 8, 3000, PEER, &[0; 4]))
    );
    assert!(s.send_at().is_some());
    assert_eq!(s.in_flight(), 0);
    assert_eq!(ack(&mut s, 4, 7, &full(MASK - 2, 9)), None);
    assert_eq!(ack(&mut s, 5, 9, &full(u32::MAX, 9)), None);
    send(&mut s, 6, 3);
    assert!(s.send_at().is_none());
}
