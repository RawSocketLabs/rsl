//! Reference pictures must match a fresh decode down to the last sample, including the hidden edges.

use crate::{Decoder, Encoder, Sets, Setup, Units};
use alloc::vec::Vec;
use media_picture::{Edges, Format, Frame, Layout, Picture};

#[test]
fn every_quantizer_and_coded_edge_reconstructs_exactly() {
    reconstruction(false);
}

#[test]
fn coarser_scales_for_high_detail_also_reconstruct_exactly() {
    reconstruction(true);
}

fn reconstruction(high_detail: bool) {
    let mut seed = 141_u32;
    for qp in 0..=51 {
        let f = Format::new(50, 42, Layout::Yuv420, 8);
        let rate = if high_detail { 24 } else { 1 };
        let mut encoder = Encoder::new(f, (rate, 1), qp).unwrap();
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
                    if !high_detail {
                        *value = (80 + x + y + plane).to_le_bytes()[0];
                        continue;
                    }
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
        let mut decoder = Decoder::new(sets.clone(), 1 << 20);
        for unit in Units::sized(&sample, width) {
            let unit = unit.unwrap();
            let actual = sets.slice(&unit).unwrap().quantizer;
            if high_detail {
                assert!(actual >= qp.cast_signed());
            } else {
                assert_eq!(actual, qp.cast_signed());
            }
            decoder.push(&unit, None).unwrap();
        }
        decoder.finish();
        compare(&mut decoder, &encoder.frame, qp);
    }
}

fn compare(decoder: &mut Decoder, reference: &Frame<u8>, qp: u8) {
    let shown = decoder.next_picture().unwrap();
    assert!(!shown.is_damaged);
    let Picture::Eight(frame) = shown.picture else {
        panic!()
    };
    for plane in 0..3 {
        let actual = frame.stored(plane);
        let wanted = reference.stored(plane);
        assert_eq!(
            (actual.width(), actual.height()),
            (wanted.width(), wanted.height())
        );
        for (y, (a, b)) in actual.rows().zip(wanted.rows()).enumerate() {
            assert_eq!(a, b, "QP {qp}, plane {plane}, row {y}");
        }
    }
}

#[test]
fn predicted_samples_and_hidden_edges_match_across_frame_number_wraps() {
    let f = Format::new(50, 42, Layout::Yuv420, 8);
    for qp in [0, 12, 20, 28, 40, 51] {
        let mut encoder = Encoder::new(f, (30, 1), qp).unwrap().key_interval(35);
        let setup = Setup::new(encoder.setup()).unwrap();
        let mut sets = Sets::new();
        for unit in setup.sets {
            sets.add(&unit).unwrap();
        }
        let mut decoder = Decoder::new(sets.clone(), 1 << 20);
        let size = setup.size_len;
        let mut sample = Vec::new();
        let mut fractional = false;
        for i in 0_usize..38 {
            let mut input = Frame::<u8>::new(f, Edges::default(), 1 << 20).unwrap();
            for plane in 0..3 {
                let step = if plane == 0 { 2 } else { 4 };
                for (y, row) in input.stored_mut(plane).rows_mut().enumerate() {
                    for (x, v) in row.iter_mut().enumerate() {
                        let scroll = x * step + i;
                        *v = if (i / 7) % 2 == 1 && x < 16 && y > 20 {
                            225
                        } else {
                            (3 * scroll + 5 * y + 91 * plane + 57 * ((scroll / 17 + y / 11) % 2))
                                .to_le_bytes()[0]
                        };
                    }
                }
            }
            encoder.encode(&input.into(), &mut sample).unwrap();
            let unit = Units::sized(&sample, size).next().unwrap().unwrap();
            let slice = sets.slice(&unit).unwrap();
            assert_eq!(usize::from(slice.frame_num), (i % 35) % 16);
            assert_eq!(slice.idr.is_some(), i % 35 == 0);
            if i % 35 != 0 {
                fractional |= encoder
                    .motion
                    .iter()
                    .any(|m| m.vectors[0].x % 4 != 0 || m.vectors[0].y % 4 != 0);
            }
            decoder.push(&unit, None).unwrap();
            compare(&mut decoder, encoder.reference.as_ref().unwrap(), qp);
        }
        assert!(fractional);
        decoder.finish();
        assert!(decoder.next_picture().is_none());
    }
}

#[test]
fn rejected_trial_preserves_the_reference_and_the_output() {
    let f = Format::new(30, 34, Layout::Yuv420, 8);
    let mut encoder = Encoder::new(f, (24, 1), 22).unwrap().key_interval(17);
    let mut control = Encoder::new(f, (24, 1), 22).unwrap().key_interval(17);
    let mut sample = Vec::new();
    let mut expected = Vec::new();
    let flat = Picture::from(Frame::<u8>::new(f, Edges::default(), 1 << 20).unwrap());
    let mut changed = Frame::<u8>::new(f, Edges::default(), 1 << 20).unwrap();
    for row in changed.stored_mut(0).rows_mut() {
        row.fill(200);
    }
    encoder.encode(&flat, &mut sample).unwrap();
    control.encode(&flat, &mut expected).unwrap();

    // Force a failure after prediction and reconstruction.
    let saved = encoder.headers.bytes;
    encoder.headers.bytes = 1;
    assert_eq!(
        encoder.encode(&changed.into(), &mut sample),
        Err(crate::EncodeError::Level)
    );
    assert_eq!(sample, expected);
    encoder.headers.bytes = saved;
    encoder.encode(&flat, &mut sample).unwrap();
    control.encode(&flat, &mut expected).unwrap();
    assert_eq!(sample, expected);
}
