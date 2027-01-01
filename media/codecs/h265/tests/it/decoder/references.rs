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
        for poc in [6, 12, 16] {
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
fn seeking_into_an_open_gop_does_not_require_resolving_a_skipped_predictor() {
    // In decoding order, IDR0, CRA3, RASL_N P1 and TRAIL_R P4. CRA3
    // carries a long-term following entry for −13. Only random access
    // generates it. Its low bits coincide with those of CRA3, which
    // the RASL references implicitly and the trailing picture explicitly.
    let units: &[(i64, &[u8])] = &[
        (0, &[0x26, 1, 0xaf, 0x06, 0x77]),
        (3, &[0x2a, 1, 0xac, 0xda, 0x35, 0x30, 0x06, 0x77]),
        (1, &[0x10, 1, 0xd0, 0xb4, 0x70, 0x5c, 0xca, 0xe0]),
        (4, &[0x02, 1, 0xd2, 0x34, 0x7c, 0x2e, 0xca, 0xe0]),
    ];
    for (start, expected) in [(0, &[0, 1, 3, 4][..]), (1, &[3, 4])] {
        let mut d = decoder(4);
        for &(time, data) in &units[start..] {
            push(&mut d, data, time).unwrap();
        }
        d.finish().unwrap();
        let times: Vec<_> = core::iter::from_fn(|| d.next_picture())
            .map(|p| p.time.unwrap())
            .collect();
        assert_eq!(times, expected);
    }
}

#[test]
fn generated_counts_survive_short_and_long_term_marking() {
    for (keep, skip) in [(false, false), (true, false), (true, true)] {
        let mut d = decoder(4);

        // CRA0 generates a short-term picture at 17. I1 can promote
        // it to long term with just the low bits, or drop it.
        let header = Put::default()
            .bits("1 0")
            .ue(0)
            .ue(2)
            .u(4, 0)
            .bits("0")
            .ue(0)
            .ue(1)
            .ue(16)
            .bits("0")
            .ue(0)
            .bits("0");
        let mut cra = unit(header.se(0), FLAT);
        cra[0] = 42;
        push(&mut d, &cra, 0).unwrap();
        if skip {
            // A skipped RASL at −1 still retires the generated entry.
            let rasl = start(2, 4, 15).ue(0).ue(0).ue(0).bits("0");
            let mut data = trailing(rasl, FLAT);
            data[0] = 16;
            push(&mut d, &data, -1).unwrap();
        }
        let i = start(2, 4, 1).ue(0).ue(0);
        let i = if keep {
            i.ue(1).u(4, 1).bits("0 0")
        } else {
            i.ue(0)
        };
        push(&mut d, &trailing(i.bits("0"), FLAT), 1).unwrap();

        // Only the current I1 is in sample storage. Its previous
        // reference set may still contain a second low bit match.
        let p = start(1, 4, 2)
            .ue(0)
            .ue(0)
            .ue(1)
            .u(4, 1)
            .bits("1 0 0 0")
            .ue(4);
        let result = push(&mut d, &trailing(p, SKIP), 2);
        if keep && !skip {
            assert_eq!(result, Err(Error::Value("ambiguous long-term reference")));
        } else {
            result.unwrap();
        }
    }
}

/// The limit of 2^24 in 8.3.2 applies to the resolved count.
#[test]
fn generated_long_term_references_have_the_same_distance_limit_as_stored_ones() {
    for low in [2, 1] {
        let mut d = decoder(4);
        let header = Put::default()
            .bits("1 0")
            .ue(0)
            .ue(2)
            .u(4, 0)
            .bits("0")
            .ue(0)
            .ue(0)
            .ue(1)
            .u(4, low)
            .bits("0 1")
            .ue(1 << 20)
            .bits("0");
        let mut cra = unit(header.se(0), FLAT);
        cra[0] = 42;
        push(&mut d, &cra, 0).unwrap();
        let i = start(2, 4, 1).ue(0).ue(0).ue(1).u(4, low).bits("0 0 0");
        let result = push(&mut d, &trailing(i, FLAT), 1);
        if low == 1 {
            assert_eq!(result, Err(Error::Value("incompatible reference picture")));
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn a_skipped_rasl_can_disable_motion_from_an_earlier_radl() {
    for enabled in [true, false] {
        for (body, limit) in [([0x4f, 0x0f], 1), ([0xc1, 0x60], 2)] {
            let mut d = decoder(4);
            let header = Put::default()
                .bits("1 0")
                .ue(0)
                .ue(2)
                .u(4, 3)
                .bits("0")
                .ue(0)
                .ue(0)
                .ue(0)
                .bits("0");
            let mut cra = unit(header.se(0), FLAT);
            cra[0] = 42;
            push(&mut d, &cra, 3).unwrap();

            // RADL_R 1 references CRA3, then the skipped RASL_N 0
            // keeps picture 1 for the final RADL_R 2.
            let p = start(1, 4, 1)
                .ue(0)
                .ue(1)
                .ue(1)
                .bits("1")
                .ue(0)
                .bits("0 0")
                .ue(4);
            let mut first = trailing(p, SKIP);
            first[0] = 14;
            push(&mut d, &first, 1).unwrap();
            let i = start(2, 4, 0)
                .ue(0)
                .ue(1)
                .ue(0)
                .bits("0")
                .ue(0)
                .bits(if enabled { "1" } else { "0" });
            let mut skip = trailing(i, FLAT);
            skip[0] = 16;
            push(&mut d, &skip, 0).unwrap();
            let p = start(1, 4, 2)
                .ue(1)
                .ue(0)
                .ue(0)
                .bits("1")
                .ue(0)
                .bits("1 0")
                .ue(5 - limit);
            let mut last = trailing(p, &body);
            last[0] = 14;
            let result = push(&mut d, &last, 2);
            if enabled {
                result.unwrap();
            } else {
                assert_eq!(result, Err(Error::Value("temporal motion vector")));
            }
        }
    }
}

/// A single long-term entry, with no short-term entries.
fn long(kind: u32, poc: u32, reference: u32, used: bool) -> Put {
    start(kind, 16, poc)
        .ue(0)
        .ue(0)
        .ue(1)
        .u(16, reference)
        .bits(if used { "1 0" } else { "0 0" })
}

#[test]
fn both_predictor_choices_require_temporal_derivation() {
    // Explicit L0 prediction with zero difference and no residual,
    // then skips with two possible merge indices. Each pair selects
    // the first (temporal) and second (zero) candidate in turn.
    for (body, temporal, merge_limit) in [
        (&[0x4f, 0x0f][..], true, 1),
        (&[0x51, 0x2f, 0x80], false, 1),
        (&[0xc1, 0x60], true, 2),
        (&[0xca, 0xf8], false, 2),
    ] {
        for enabled in [true, false] {
            for distance in [32767, 32768] {
                let mut d = decoder(16);
                push(&mut d, &unit(idr(), FLAT), 0).unwrap();
                let first = trailing(long(1, 1, 0, true).bits("0 0").ue(4), SKIP);
                push(&mut d, &first, 1).unwrap();

                // I2 keeps P1 as a long-term reference. With temporal
                // prediction disabled, no later block may select its
                // motion, but even unselected candidates are derived.
                let i = long(2, 2, 1, false).bits(if enabled { "1" } else { "0" });
                push(&mut d, &trailing(i, FLAT), 2).unwrap();
                let p = long(1, 1 + distance, 1, true)
                    .bits("1 0")
                    .ue(5 - merge_limit);
                let result = push(&mut d, &trailing(p, body), i64::from(1 + distance));
                if distance == 32768 {
                    assert_eq!(result, Err(Error::Value("DiffPicOrderCnt")));
                } else if !enabled && temporal {
                    assert_eq!(result, Err(Error::Value("temporal motion vector")));
                } else {
                    result.unwrap();
                }
            }
        }
    }
}

#[test]
fn equal_vectors_compare_the_two_reference_counts_in_list_order() {
    for reversed in [false, true] {
        let mut d = decoder(16);
        push(&mut d, &unit(idr(), FLAT), 0).unwrap();
        for poc in [16384, 32768] {
            let i = long(2, poc, 0, false).bits("0");
            push(&mut d, &trailing(i, FLAT), i64::from(poc)).unwrap();
        }

        // B32767 has two zero vectors. L0 and L1 refer to pictures 0 and
        // 32768. Reversing both lists changes the difference's sign.
        let b = start(0, 16, 32767)
            .ue(0)
            .ue(1)
            .ue(0)
            .bits("1")
            .ue(1)
            .u(16, 0)
            .bits("1 0 0 0")
            .bits(if reversed { "0 1 1" } else { "1 1 0" })
            .bits("0")
            .ue(4);
        let result = push(&mut d, &trailing(b, SKIP), 32767);
        if reversed {
            assert_eq!(result, Err(Error::Value("DiffPicOrderCnt")));
        } else {
            result.unwrap();
        }
    }
}
