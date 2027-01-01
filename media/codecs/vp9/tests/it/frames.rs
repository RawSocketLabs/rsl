//! Superframe indexes, including misleading final bytes and non-minimal widths.

use media_vp9::{Error, Frames, Headers};
use proptest::prelude::*;

fn packet(parts: &[Vec<u8>], width: usize) -> Vec<u8> {
    let marker = 0xc0 | u8::try_from(((width - 1) << 3) | (parts.len() - 1)).unwrap();
    let mut packet = parts.concat();
    packet.push(marker);
    for part in parts {
        let size = u32::try_from(part.len()).unwrap().to_le_bytes();
        packet.extend(&size[..width]);
    }
    packet.push(marker);
    packet
}

#[test]
fn all_index_widths_and_counts_include_a_single_indexed_frame() {
    for width in 1..=4 {
        for count in 1..=8 {
            let parts: Vec<_> = (1..=count).map(|n| vec![n; usize::from(n)]).collect();
            let bytes = packet(&parts, width);
            let mut frames = Frames::new(&bytes).unwrap();
            assert_eq!(frames.len(), count.into());
            assert_eq!(frames.next_back().unwrap(), parts.last().unwrap());
            assert_eq!(frames.len() + 1, count.into());
            assert!(frames.eq(parts[..parts.len() - 1].iter()));
        }
    }
}

#[test]
fn two_byte_sizes_are_little_endian() {
    let parts = [vec![0; 798], vec![1; 17]];
    let bytes = packet(&parts, 2);
    assert_eq!(&bytes[815..], &[0xc9, 0x1e, 3, 17, 0, 0xc9]);
    assert!(Frames::new(&bytes).unwrap().eq(parts.iter()));
}

#[test]
fn two_markers_are_needed_and_the_index_must_cover_the_whole_packet() {
    for bytes in [&[0xc0][..], &[0xff, 1, 0xc0], &[0x80, 0xc0, 1, 0xc1]] {
        assert!(Frames::new(bytes).unwrap().eq([bytes]));
    }
    assert_eq!(Frames::new(&[]).unwrap_err(), Error::Short);
    assert_eq!(
        Frames::new(&[0xc0, 0, 0xc0]).unwrap_err(),
        Error::Value("frame size")
    );
    assert_eq!(
        Frames::new(&[1, 2, 0xc0, 1, 0xc0]).unwrap_err(),
        Error::Extra
    );
    assert_eq!(
        Frames::new(&[0x88, 0xc1, 1, 2, 0xc1]).unwrap_err(),
        Error::Short
    );
    assert_eq!(
        Frames::new(&[0xd8, 255, 255, 255, 255, 0xd8]).unwrap_err(),
        Error::Short
    );
}

proptest! {
    #[test]
    fn every_frame_borrows_its_exact_part(parts in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..400), 1..=8), width in 2..=4_usize) {
        let bytes = packet(&parts, width);
        let mut at = 0;
        for (frame, source) in Frames::new(&bytes).unwrap().zip(&parts) {
            prop_assert_eq!(frame, source);
            prop_assert!(std::ptr::eq(frame.as_ptr(), bytes[at..].as_ptr()));
            at += frame.len();
        }
        prop_assert_eq!(at + 2 + width * parts.len(), bytes.len());
    }

    #[test]
    fn arbitrary_packets_and_headers_are_bounded(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        if let Ok(frames) = Frames::new(&bytes) {
            prop_assert!((1..=8).contains(&frames.len()));
            let mut headers = Headers::new();
            for data in frames {
                let _ = headers.read(data);
            }
        }
    }
}
