//! Expected bytes use the independent, bit-at-a-time CRC in `sheet`.

use std::iter;

use media_ogg::{Event, WriteError, Writer};
use proptest::prelude::*;

use super::sheet::{FIRST, LAST, Sheet, bytes, file, read};

#[test]
fn boundaries_include_the_zero_that_ends_an_exact_multiple() {
    let mut writer = Writer::new(0xDEAD_BEEF);
    let mut data = vec![42, 43];
    let header = [&b"id"[..]];
    writer.write(header, 0, &mut data).unwrap();
    let packets = [&[][..], &[1; 254], &[2; 255], &[3; 256], &[4; 510]];
    writer.write(packets, 1793, &mut data).unwrap();
    let payload = vec![255; 65024];
    let last = [&payload[..]];
    writer.finish(last, u64::MAX - 1, &mut data).unwrap();
    let expected = file(&[
        Sheet::new(FIRST, 0, 0, &header).of(0xDEAD_BEEF),
        Sheet::new(0, 1, 1793, &packets).of(0xDEAD_BEEF),
        Sheet::new(LAST, 2, u64::MAX - 1, &last).of(0xDEAD_BEEF),
    ]);
    assert_eq!(&data[..2], [42, 43]);
    assert_eq!(&data[2..], expected);
    let (events, error) = read(&expected);
    assert_eq!(error, None);
    let [
        Event::Stream(stream),
        Event::Page(_),
        Event::Page(middle),
        Event::Page(end),
    ] = &events[..]
    else {
        panic!()
    };
    assert_eq!(stream.serial, 0xDEAD_BEEF);
    assert_eq!(middle.packets.len(), packets.len());
    for (packet, original) in middle.packets.iter().zip(packets) {
        assert_eq!(bytes(&expected, packet), original);
    }
    assert!(end.is_last);
    assert_eq!(end.position, Some(u64::MAX - 1));
}

#[test]
fn a_refused_page_can_be_retried_without_bytes_or_sequence_numbers_lost() {
    let mut writer = Writer::new(7);
    let mut output = Vec::new();
    let packet = &b"1"[..];
    assert_eq!(writer.write([], 0, &mut output), Err(WriteError::Empty));
    assert_eq!(
        writer.write([packet; 2], 0, &mut output),
        Err(WriteError::First)
    );
    assert_eq!(
        writer.finish([packet], u64::MAX, &mut output),
        Err(WriteError::Position)
    );
    assert_eq!(
        writer.write([&vec![0; 65025][..]], 0, &mut output),
        Err(WriteError::TooLarge)
    );
    writer.write([packet], 0, &mut output).unwrap();
    assert_eq!(
        writer.finish(iter::repeat(&[][..]), 1, &mut output),
        Err(WriteError::TooLarge)
    );
    assert_eq!(
        writer.finish([&[1; 255][..]; 128], 1, &mut output),
        Err(WriteError::TooLarge)
    );
    writer.finish([&[][..]; 255], 1, &mut output).unwrap();
    assert_eq!(
        writer.finish([packet], 2, &mut output),
        Err(WriteError::Finished)
    );
    assert_eq!(
        writer.write([packet], 2, &mut output),
        Err(WriteError::Finished)
    );
    assert_eq!(
        output,
        file(&[
            Sheet::new(FIRST, 0, 0, &[packet]),
            Sheet::new(LAST, 1, 1, &[&[][..]; 255])
        ])
    );
}

#[test]
fn a_one_page_stream_sets_both_flags() {
    let mut output = Vec::new();
    Writer::new(0)
        .finish([&b"header"[..]], 0, &mut output)
        .unwrap();
    assert_eq!(
        output,
        Sheet::new(FIRST | LAST, 0, 0, &[b"header"]).of(0).bytes()
    );
}

#[test]
fn page_capacity_counts_segments_without_wrapping() {
    for (size, count) in [
        (0, 255),
        (254, 255),
        (255, 127),
        (510, 85),
        (1275, 42),
        (65024, 1),
        (65025, 0),
        (usize::MAX, 0),
    ] {
        assert_eq!(Writer::capacity(size), count);
        assert_eq!(Writer::page_size(size, 0), None);
        assert_eq!(Writer::page_size(size, count + 1), None);
        assert_eq!(Writer::page_size(size, usize::MAX), None);
        if count > 0 {
            let mut writer = Writer::new(9);
            writer.write([&b"id"[..]], 0, &mut Vec::new()).unwrap();
            let packet = vec![1; size];
            let mut output = Vec::new();
            writer
                .finish(iter::repeat_n(&packet[..], count), 1, &mut output)
                .unwrap();
            assert_eq!(Writer::page_size(size, count), Some(output.len()));
        }
    }
}

proptest! {
    #[test]
    fn every_lace_matches_an_independent_page(
        serial in any::<u32>(), position in 0..u64::MAX,
        packets in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..1024), 1..12),
    ) {
        let mut writer = Writer::new(serial);
        let mut output = Vec::new();
        writer.write([&b"id"[..]], 0, &mut output).unwrap();
        let packets: Vec<_> = packets.iter().map(Vec::as_slice).collect();
        output.clear();
        writer.finish(packets.iter().copied(), position, &mut output).unwrap();
        prop_assert_eq!(output, Sheet::new(LAST, 1, position, &packets).of(serial).bytes());
    }
}
