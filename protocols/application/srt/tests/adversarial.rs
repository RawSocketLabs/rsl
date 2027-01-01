//! Exercise every short prefix and fields just outside their wire widths.

use srt::{Ack, Error, Header, Loss, Packet};

#[test]
fn headers_need_exactly_sixteen_bytes_before_the_payload() {
    for fill in [0, 0x7f, 0x80, 0xff] {
        let bytes = [fill; 17];
        for len in 0..16 {
            assert_eq!(Packet::decode(&bytes[..len]), Err(Error::Header));
        }
        for len in 16..=17 {
            let packet = Packet::decode(&bytes[..len]).unwrap();
            let mut out = Vec::new();
            packet.write(&mut out).unwrap();
            assert_eq!(out, bytes[..len]);
        }
    }
}

#[test]
fn wide_fields_leave_output_untouched() {
    let mut bad_key = Packet::data(0, 0, 0, 0, &[]);
    if let Header::Data { key, .. } = &mut bad_key.header {
        *key = 4;
    }
    for packet in [
        Packet::data(1 << 31, 0, 0, 0, &[]),
        Packet::data(0, 1 << 26, 0, 0, &[]),
        Packet::control(1 << 15, 0, 0, 0, &[]),
        bad_key,
    ] {
        let mut output = vec![3, 1, 4];
        assert!(matches!(packet.write(&mut output), Err(Error::Width(..))));
        assert_eq!(output, [3, 1, 4]);
    }
}

#[test]
fn only_complete_ack_layouts_are_typed() {
    for n in 0..=36 {
        let result = Ack::decode(&[0; 36][..n]);
        if !matches!(n, 4 | 16 | 28) {
            assert_eq!(result, Err(Error::AckSize(n)));
        }
    }
}

#[test]
fn a_broken_entry_returns_one_error_and_stops() {
    for n in 1..8 {
        let mut bytes = [0; 12];
        bytes[4] = 0x80;
        let mut list = Loss::read(&bytes[..4 + n]);
        assert_eq!(list.next(), Some(Ok(Loss::Single(0))));
        assert_eq!(list.next(), Some(Err(Error::LossList)));
        assert_eq!(list.next(), None);
    }
    let mut list = Loss::read(&[0xff; 20]);
    assert_eq!(list.next(), Some(Err(Error::LossList)));
    assert_eq!(list.next(), None);
    assert_eq!(Loss::read(&[]).next(), None);
}
