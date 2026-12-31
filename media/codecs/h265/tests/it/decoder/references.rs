//! Boundary cases where the reference lists differ from the pictures in storage.

use super::{Decoder, Error, FLAT, Put, idr, pps, push, sets, unit};

// QP 26, no split, skip, inferred merge index zero, terminate.
const SKIP: &[u8] = &[0xca, 0xe0];

/// An empty list of long-term candidates in the SPS. Slices can add
/// their own and use temporal prediction and list modification.
fn decoder(width: u32) -> Decoder {
    let sequence = Put::before_pcm_with_poc(0, 16, 16, 8, width)
        .bits("0")
        .ue(0)
        .bits("1")
        .ue(0)
        .bits("1 0 0 0");
    let picture = pps().bits("0 0 0 0 0 1").ue(0).bits("0 0");
    Decoder::new(sets(sequence, picture), 16384)
}

/// First slice with the short-term list given directly.
fn start(kind: u32, width: u32, poc: u32) -> Put {
    Put::default()
        .bits("1")
        .ue(0)
        .ue(kind)
        .u(width, poc)
        .bits("0")
}

fn trailing(header: Put, body: &[u8]) -> Vec<u8> {
    let mut data = unit(header.se(0), body);
    data[0] = 2;
    data
}

#[test]
fn generated_following_pictures_count_towards_lsb_ambiguity() {
    for (kind, long) in [(16_u8, false), (16, true), (21, false), (21, true)] {
        // CRA or BLA at zero. An unavailable picture with POC −16 is
        // generated. It has the same low bits as the access picture.
        let header = Put::default().bits("1 0").ue(0).ue(2).u(4, 0).bits("0");
        let header = if long {
            header.ue(0).ue(0).ue(1).u(4, 0).bits("0 1").ue(1)
        } else {
            header.ue(1).ue(0).ue(15).bits("0").ue(0)
        };
        let mut access = unit(header.bits("0").se(0), FLAT);
        access[0] = kind << 1;
        for explicit in [true, false] {
            let mut d = decoder(4);
            push(&mut d, &access, 0).unwrap();
            let p = start(1, 4, 1).ue(0).ue(0).ue(1).u(4, 0).bits("1");
            let p = if explicit {
                p.bits("1").ue(0)
            } else {
                p.bits("0")
            };
            let p = trailing(p.bits("0 0").ue(4), SKIP);
            let result = push(&mut d, &p, 1);
            if explicit {
                result.unwrap();
            } else {
                assert_eq!(result, Err(Error::Value("ambiguous long-term reference")));
            }
        }
    }
}

#[test]
fn a_missing_following_picture_can_duplicate_an_implicit_current_count() {
    for cycles in [2, 1] {
        let mut d = decoder(4);
        push(&mut d, &unit(idr(), FLAT), 0).unwrap();
        for poc in [8, 16] {
            let i = start(2, 4, poc % 16).ue(0).ue(0).ue(0).bits("0");
            push(&mut d, &trailing(i, FLAT), i64::from(poc)).unwrap();
        }

        // LtCurr matches picture 16 by its low bits alone. A following
        // entry for missing picture 0 duplicates the syntax value 0.
        let p = start(1, 4, 1)
            .ue(0)
            .ue(0)
            .ue(2)
            .u(4, 0)
            .bits("1 0")
            .u(4, 0)
            .bits("0 1")
            .ue(cycles)
            .bits("0 0")
            .ue(4);
        let result = push(&mut d, &trailing(p, SKIP), 17);
        if cycles == 2 {
            result.unwrap();
        } else {
            assert_eq!(result, Err(Error::Value("duplicate reference picture")));
        }
    }
}

#[test]
fn both_predictor_choices_require_temporal_derivation() {
    // Explicit L0 prediction with zero difference and no residual, using
    // the first and second motion vector predictors respectively.
    for body in [&[0x4f, 0x0f][..], &[0x51, 0x2f, 0x80]] {
        for distance in [32767, 32768] {
            let mut d = decoder(16);
            push(&mut d, &unit(idr(), FLAT), 0).unwrap();
            let p = |poc, delta| start(1, 16, poc).ue(1).ue(0).ue(delta - 1).bits("1").ue(0);
            let first = trailing(p(1, 1).bits("0 0").ue(4), SKIP);
            push(&mut d, &first, 1).unwrap();
            let second = trailing(p(1 + distance, distance).bits("1 0").ue(4), body);
            let result = push(&mut d, &second, i64::from(1 + distance));
            if distance == 32767 {
                result.unwrap();
            } else {
                assert_eq!(result, Err(Error::Value("DiffPicOrderCnt")));
            }
        }
    }
}

#[test]
fn equal_vectors_compare_the_two_reference_counts_in_list_order() {
    for reversed in [false, true] {
        let mut d = decoder(16);
        push(&mut d, &unit(idr(), FLAT), 0).unwrap();
        let i = start(2, 16, 32768)
            .ue(1)
            .ue(0)
            .ue(32767)
            .bits("0")
            .ue(0)
            .bits("0");
        push(&mut d, &trailing(i, FLAT), 32768).unwrap();

        // B1 has two zero vectors. L0 and L1 refer to pictures 0 and
        // 32768. Reversing both lists changes the difference's sign.
        let b = start(0, 16, 1)
            .ue(1)
            .ue(1)
            .ue(0)
            .bits("1")
            .ue(32766)
            .bits("1")
            .ue(0)
            .bits("0 0")
            .bits(if reversed { "1 1 1 1" } else { "0 0" })
            .bits("0")
            .ue(4);
        let result = push(&mut d, &trailing(b, SKIP), 1);
        if reversed {
            assert_eq!(result, Err(Error::Value("DiffPicOrderCnt")));
        } else {
            result.unwrap();
        }
    }
}
