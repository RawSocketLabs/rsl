//! Unprivileged application tests run the same reader as the live loader.
#![cfg(feature = "linux")]

use rsl_ebpf::testing;
use std::io;

const CAPACITY: u32 = 65536;

#[test]
fn busy_and_discard_preserve_a_snapshot() {
    let (mut tx, mut rx) = testing::ring(CAPACITY).unwrap();
    let busy = tx.reserve(b"ignore").unwrap();
    let end = rx.producer();
    assert_eq!(end, 16);
    assert!(rx.read().unwrap().is_none());
    drop(busy);
    tx.push(b"next").unwrap();
    assert!(rx.read_before(end).unwrap().is_none());
    assert_eq!(rx.position(), end);
    assert_eq!(rx.read().unwrap().unwrap().data(), b"next");
    rx.publish();
    assert_eq!(rx.published(), end);
}

#[test]
fn crossing_record_and_next_record_survive_replay() {
    let (mut tx, mut rx) = testing::ring(CAPACITY).unwrap();
    let payload = vec![123; CAPACITY as usize - 24];
    tx.push(&payload).unwrap();
    assert_eq!(tx.push(b"a").unwrap_err().kind(), io::ErrorKind::WouldBlock);
    rx.read().unwrap().unwrap().consume();
    assert!(tx.push(b"a").is_err());
    rx.publish();
    tx.push(b"crosses the wrap").unwrap();
    tx.push(b"next").unwrap();
    for _ in 0..2 {
        rx.rewind();
        let first = rx.read().unwrap().unwrap();
        assert_eq!(first.data(), b"crosses the wrap");
        let second = first.adjacent().unwrap().unwrap();
        assert_eq!(second.data(), b"next");
        second.consume();
        assert!(rx.read().unwrap().is_none());
    }
    rx.publish();
    assert_eq!(rx.producer(), rx.published());
}

#[test]
fn production_and_consumption_can_move_between_threads() {
    let (mut tx, mut rx) = testing::ring(CAPACITY).unwrap();
    let cursor = rx.consumer();
    let writer = std::thread::spawn(move || {
        for i in 0..1000u64 {
            tx.push(&i.to_ne_bytes()).unwrap();
        }
    });
    writer.join().unwrap();
    for i in 0..1000u64 {
        let record = rx.read().unwrap().unwrap();
        assert_eq!(record.data(), i.to_ne_bytes());
        record.consume();
    }
    assert_eq!(cursor.read(), 0);
    rx.publish();
    drop(rx);
    assert_eq!(cursor.read(), 16_000);
}

#[test]
fn busy_tail_and_published_space_are_visible_across_repeated_wraps() {
    use std::sync::mpsc::sync_channel;

    let (mut tx, mut rx) = testing::ring(CAPACITY).unwrap();
    let (written, ready) = sync_channel(0);
    let (advance, ack) = sync_channel(0);
    let writer = std::thread::spawn(move || {
        let mut payload = vec![0; 32_767];
        for seq in 0..64u8 {
            payload.fill(seq);
            let pending = tx.reserve(&payload).unwrap();
            written.send(()).unwrap();
            ack.recv().unwrap();
            pending.submit();
            assert_eq!(
                tx.push(&payload).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            written.send(()).unwrap();
            ack.recv().unwrap();
        }
    });
    for seq in 0..64u8 {
        ready.recv().unwrap();
        let end = rx.producer();
        assert!(rx.read_before(end).unwrap().is_none());
        advance.send(()).unwrap();
        ready.recv().unwrap();
        let record = rx.read_before(end).unwrap().unwrap();
        assert_eq!(record.data().len(), 32_767);
        assert!(record.data().iter().all(|&byte| byte == seq));
        record.consume();
        rx.publish();
        assert_eq!(rx.published(), end);
        advance.send(()).unwrap();
    }
    writer.join().unwrap();
}

#[test]
fn invalid_geometry_and_oversized_records_fail_before_publication() {
    for bad in [0, 1, 4095, CAPACITY + 1, u32::MAX] {
        assert!(testing::ring(bad).is_err());
    }
    let (mut tx, rx) = testing::ring(CAPACITY).unwrap();
    assert_eq!(
        tx.push(&vec![0; CAPACITY as usize]).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(rx.producer(), 0);
    tx.push(&[]).unwrap();
    assert_eq!(rx.read().unwrap().unwrap().data(), b"");
}
