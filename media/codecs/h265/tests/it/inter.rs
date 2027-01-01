//! Small moving ramps with an occluding edge, encoded by libx265 at
//! QP 29. HM 19.0 supplied the visible samples. The encoder packet PTS
//! determines which coded picture belongs to each output position.

use media_h265::{Decoder, Error, Kind, Sets, Units};
use proptest::prelude::*;

use crate::decoder::checksum;

// AUD before each picture. The P picture at index 1 has POC 4.
// Both reorder depth and the number of delayed pictures at EOF are two.
const PAN: &[u8] = include_bytes!("../clips/pan420.hevc");
const LOW_DELAY: &[u8] = include_bytes!("../clips/pan422.hevc");
const FULL: &[u8] = include_bytes!("../clips/pan444.hevc");

fn collect(bytes: &[u8], delayed: usize, order: &[i64], expected: &[u32]) {
    let mut decoder = Decoder::new(Sets::new(), 128 << 10);
    let mut out = Vec::new();
    let mut index = 0;
    for u in Units::after_start_codes(bytes).unwrap() {
        let u = u.unwrap();
        if matches!(u.kind, Kind::Slice(_)) {
            // A prefix SEI, like the delimiter in the fixture, separates
            // access units without releasing delayed pictures or references.
            decoder
                .push(&media_h265::Unit::new(&[78, 1, 0x80]).unwrap(), None)
                .unwrap();
            decoder.push(&u, Some(index)).unwrap();
            index += 1;
        } else {
            decoder.push(&u, None).unwrap();
        }
        while let Some(shown) = decoder.next_picture() {
            out.push(shown);
        }
    }
    assert_eq!(out.len() + delayed, order.len());
    decoder.finish().unwrap();
    decoder.finish().unwrap();
    out.extend(core::iter::from_fn(|| decoder.next_picture()));
    assert_eq!(out.len(), order.len());
    assert_eq!(out.len(), expected.len());
    for ((shown, &time), &crc) in out.iter().zip(order).zip(expected) {
        assert_eq!(shown.time, Some(time));
        assert_eq!(checksum(&shown.picture), crc);
    }
}

#[test]
fn b_pictures_keep_the_timestamp_of_their_first_slice() {
    collect(
        PAN,
        2,
        &[0, 3, 2, 4, 1, 7, 6, 8, 5],
        &[
            0xf516_878a,
            0x6a48_be09,
            0x7b33_0d7b,
            0x3462_fd80,
            0x98ec_3e6d,
            0x7795_3f95,
            0xde9b_851b,
            0x0423_5524,
            0x83dd_1599,
        ],
    );
    collect(
        FULL,
        2,
        &[0, 3, 2, 1, 5, 4],
        &[
            0x2bbe_5fa9,
            0x6b8a_38a2,
            0xb7ff_74e0,
            0x72dc_ff5b,
            0x8179_e548,
            0xf4a9_a2e1,
        ],
    );
}

#[test]
fn low_delay_ten_bit_422_is_immediately_available() {
    collect(
        LOW_DELAY,
        0,
        &[0, 1, 2, 3, 4, 5],
        &[
            0x2d50_9918,
            0xece9_fb80,
            0xc526_9e96,
            0x68be_12fc,
            0x4393_15d9,
            0xb23b_7564,
        ],
    );
}

#[test]
fn a_missing_reference_is_not_silently_replaced() {
    let mut decoder = Decoder::new(Sets::new(), 128 << 10);
    let mut index = 0;
    for u in Units::after_start_codes(PAN).unwrap() {
        let u = u.unwrap();
        if matches!(u.kind, Kind::Slice(_)) {
            index += 1;
            if index == 2 {
                continue;
            }
            if index == 3 {
                assert_eq!(
                    decoder.push(&u, None),
                    Err(Error::Value("missing short-term reference"))
                );
                return;
            }
        }
        decoder.push(&u, None).unwrap();
    }
    panic!("expected a B picture");
}

#[test]
fn a_failed_inter_slice_requires_a_new_access_point_even_without_flush() {
    let mut decoder = Decoder::new(Sets::new(), 128 << 10);
    let mut units = Units::after_start_codes(LOW_DELAY)
        .unwrap()
        .map(Result::unwrap);
    let mut saw_key = false;
    for unit in &mut units {
        if saw_key && matches!(unit.kind, Kind::Slice(_)) {
            let short = media_h265::Unit::new(&unit.bytes[..3]).unwrap();
            assert!(decoder.push(&short, None).is_err());
            assert_eq!(
                decoder.push(&unit, None),
                Err(Error::Value("missing random access picture"))
            );
            break;
        }
        decoder.push(&unit, Some(0)).unwrap();
        saw_key |= matches!(unit.kind, Kind::Slice(16..=21));
    }
    assert!(units.next().is_some());
    while decoder.next_picture().is_some() {}
    for unit in Units::after_start_codes(LOW_DELAY).unwrap() {
        decoder.push(&unit.unwrap(), Some(9)).unwrap();
        if let Some(shown) = decoder.next_picture() {
            assert_eq!(shown.time, Some(9));
            assert_eq!(checksum(&shown.picture), 0x2d50_9918);
            return;
        }
    }
    panic!("missing IDR");
}

#[test]
fn queue_and_references_share_samples_but_repeated_pocs_are_distinct() {
    fn run(limit: u64, drain: bool, repetitions: u8) -> Result<usize, Error> {
        let mut decoder = Decoder::new(Sets::new(), limit);
        let mut count = 0;
        for _ in 0..repetitions {
            for u in Units::after_start_codes(LOW_DELAY)? {
                decoder.push(&u?, Some(0))?;
                if drain {
                    while decoder.next_picture().is_some() {
                        count += 1;
                    }
                }
            }
        }
        decoder.finish()?;
        Ok(count + core::iter::from_fn(|| decoder.next_picture()).count())
    }
    // The first four pictures remain available to the next prediction
    // until the oldest slot is released. Taking output does not free a
    // reference, and each later IDR starts a new set of allocations.
    assert_eq!(run(40 << 10, true, 4), Ok(24));
    assert_eq!(run(48 << 10, false, 1), Ok(6));
    assert!(matches!(run(48 << 10, false, 2), Err(Error::Limit(_))));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn damaged_prediction_data_cannot_seed_a_new_sequence(
        picture in 1..9usize,
        edits in prop::collection::vec((0..4096usize,any::<u8>()),1..12),
    ){
        let mut decoder=Decoder::new(Sets::new(),128<<10);
        let mut index=0;
        for u in Units::after_start_codes(PAN).unwrap(){
            let u=u.unwrap();
            if matches!(u.kind,Kind::Slice(_)){
                if index==picture{
                    let mut corrupted=u.bytes.to_vec();
                    for (i,mask) in edits{
                        let pos=2+i%(corrupted.len()-2);
                        corrupted[pos]^=mask;
                    }
                    let damaged=media_h265::Unit::new(&corrupted).unwrap();
                    let _=decoder.push(&damaged,None);
                    break;
                }
                index+=1;
            }
            decoder.push(&u,None).unwrap();
            while decoder.next_picture().is_some(){}
        }
        let _=decoder.finish();
        while decoder.next_picture().is_some(){}
        for u in Units::after_start_codes(LOW_DELAY).unwrap(){
            decoder.push(&u.unwrap(),Some(37)).unwrap();
            if let Some(shown)=decoder.next_picture(){
                prop_assert_eq!(shown.time,Some(37));
                prop_assert_eq!(checksum(&shown.picture),0x2d50_9918);
                return Ok(());
            }
        }
        prop_assert!(false,"missing independent picture");
    }
}
