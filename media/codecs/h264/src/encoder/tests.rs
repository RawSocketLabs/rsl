//! Reference pictures must match a fresh decode down to the last sample, including the hidden edges.

use crate::{Decoder, Encoder, Sets, Setup, Units};
use alloc::vec::Vec;
use media_picture::{Edges, Format, Frame, Layout, Picture};

#[test]
fn every_quantizer_and_coded_edge_reconstructs_exactly() {
    let mut seed = 141_u32;
    for qp in 0..=51 {
        let f = Format::new(50, 42, Layout::Yuv420, 8);
        let mut encoder = Encoder::new(f, (24, 1), qp).unwrap();
        let setup = Setup::new(encoder.setup()).unwrap();
        let width = setup.size_len;
        let mut sets = Sets::new();
        for unit in setup.sets {
            sets.add(&unit).unwrap();
        }
        let mut input = Frame::<u8>::new(f, Edges::default(), 1 << 20).unwrap();
        for plane in 0..3 {
            for (y, row) in input.stored_mut(plane).rows_mut().enumerate() {
                for (x, value) in row.iter_mut().enumerate() {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    *value = match (x / 16 + y / 16 + plane) % 5 {
                        0 => 0,
                        1 => 255,
                        2 => seed.to_be_bytes()[0],
                        3 => (3 * x + 2 * y).to_le_bytes()[0],
                        _ => {
                            if (x + y) % 2 == 0 {
                                255
                            } else {
                                0
                            }
                        }
                    };
                }
            }
        }
        let mut sample = Vec::new();
        encoder.encode(&Picture::from(input), &mut sample).unwrap();
        assert!(sample.len() - 4 <= encoder.headers.bytes);
        let mut decoder = Decoder::new(sets, 1 << 20);
        for unit in Units::sized(&sample, width) {
            decoder.push(&unit.unwrap(), None).unwrap();
        }
        decoder.finish();
        let shown = decoder.next_picture().unwrap();
        assert!(!shown.is_damaged);
        let Picture::Eight(frame) = shown.picture else {
            panic!()
        };
        for plane in 0..3 {
            let actual = frame.stored(plane);
            let wanted = encoder.frame.stored(plane);
            assert_eq!(
                (actual.width(), actual.height()),
                (wanted.width(), wanted.height())
            );
            for (y, (a, b)) in actual.rows().zip(wanted.rows()).enumerate() {
                assert_eq!(a, b, "QP {qp}, plane {plane}, row {y}");
            }
        }
    }
}
