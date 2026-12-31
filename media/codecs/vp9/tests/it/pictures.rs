//! Decoded pictures, including what the decoder retains and what errors leave unchanged.

#[path = "../../examples/ivf/mod.rs"]
mod ivf;

use std::sync::Arc;

use media_picture::{Frame, Picture, Sample};
use media_vp9::{Decoder, Error, Frames, Headers};
use proptest::prelude::*;

use crate::coding::{KEY, NEXT};

/// Eight keyframes in one packet. The original clips and checksums come from libvpx.
const KEYS: &[u8] = include_bytes!("../clips/keys.vp9");

fn checksum(picture: &Picture) -> u32 {
    fn bytes<S: Sample, const N: usize>(frame: &Frame<S>, sample: fn(S) -> [u8; N]) -> u32 {
        let mut value = !0_u32;
        for plane in 0..3 {
            for byte in frame
                .plane(plane)
                .rows()
                .flatten()
                .copied()
                .flat_map(sample)
            {
                value ^= u32::from(byte);
                for _ in 0..8 {
                    value = (value >> 1) ^ (0xedb8_8320 * (value & 1));
                }
            }
        }
        !value
    }
    match picture {
        Picture::Eight(frame) => bytes(frame, u8::to_le_bytes),
        Picture::Sixteen(frame) => bytes(frame, u16::to_le_bytes),
    }
}

#[test]
fn eight_keyframes_match_the_visible_planes_from_libvpx() {
    let mut decoder = Decoder::new(4 << 20);
    let frames = Frames::new(KEYS).unwrap();
    let expected = [
        0x9d41_7e11,
        0x5826_bf9d,
        0x26b8_6e02,
        0x6f6e_d188,
        0x5ae5_8801,
        0xed2c_41b6,
        0x5c6a_893c,
        0xcfc2_1739,
    ];
    assert_eq!(frames.len(), expected.len());
    for (bytes, wanted) in frames.zip(expected) {
        let shown = decoder.decode(bytes).unwrap().unwrap();
        assert_eq!(*shown.picture.format(), shown.image.format);
        assert_eq!(checksum(&shown.picture), wanted, "{:?}", shown.image);
    }
}

#[test]
fn a_hidden_keyframe_is_decoded_once_for_all_slots() {
    let mut key = KEY.to_vec();
    key[0] &= !2;
    let mut decoder = Decoder::new(1 << 20);
    assert!(decoder.decode(&key).unwrap().is_none());
    let a = decoder.decode(&[0x88]).unwrap().unwrap();
    let b = decoder.decode(&[0x8f]).unwrap().unwrap();
    assert_eq!(a.image, b.image);
    let (Picture::Eight(a), Picture::Eight(b)) = (a.picture, b.picture) else {
        panic!()
    };
    assert!(Arc::ptr_eq(&a, &b));
    for (i, value) in [16, 128, 128].into_iter().enumerate() {
        assert!(a.plane(i).rows().flatten().all(|&v| v == value));
    }
}

#[test]
fn a_damaged_refresh_never_replaces_a_picture_or_its_header() {
    let mut decoder = Decoder::new(4 << 20);
    let old = decoder.decode(KEY).unwrap().unwrap();
    let next = Frames::new(KEYS).unwrap().next().unwrap();
    let short = &next[..next.len() - 40];
    // The last tile has no length prefix, so truncation is detected only while decoding.
    assert!(Headers::new().read(short).is_ok());
    assert!(decoder.decode(short).is_err());
    assert_eq!(decoder.headers().slot(0), Some(old.image));

    // The whole partition is present but its padding is invalid.
    let mut broken = next.to_vec();
    *broken.last_mut().unwrap() = 1;
    assert!(Headers::new().read(&broken).is_ok());
    assert!(decoder.decode(&broken).is_err());
    let again = decoder.decode(&[0x8f]).unwrap().unwrap();
    assert_eq!(again.image, old.image);
    assert_eq!(checksum(&again.picture), checksum(&old.picture));
    let retried = decoder.decode(next).unwrap().unwrap();
    assert_eq!(checksum(&retried.picture), 0x9d41_7e11);
}

fn minimum_budget(frames: &[&[u8]]) -> u64 {
    let mut low = 0;
    let mut high = 1 << 18;
    while low + 1 < high {
        let mid = u64::midpoint(low, high);
        let mut decoder = Decoder::new(mid);
        if frames.iter().all(|frame| decoder.decode(frame).is_ok()) {
            high = mid;
        } else {
            low = mid;
        }
    }
    high
}

#[test]
fn only_live_motion_and_scratch_space_count_toward_the_budget() {
    // Each inter frame replaces slot 0. Slots 1 to 7 still share the keyframe.
    let third = &[134, 0, 64, 146, 152, 0, 78, 224, 0, 3, 32, 0, 0, 65, 192, 0][..];
    let saved = 64 * 64 * 3 / 2;
    let one = minimum_budget(&[KEY]);
    let two = minimum_budget(&[KEY, NEXT]);
    let three = minimum_budget(&[KEY, NEXT, third]);
    // For this size the new motion field (four cells) fits in the space released
    // by the three above-context arrays. The previous field must stay live.
    assert_eq!(two, one + saved);
    assert!(three > two + saved);

    // A failure one byte below the peak must leave the second picture in slot 0.
    let mut decoder = Decoder::new(three - 1);
    decoder.decode(KEY).unwrap();
    let next = decoder.decode(NEXT).unwrap().unwrap();
    assert!(matches!(decoder.decode(third), Err(Error::Limit(n)) if n == three - 1));
    let again = decoder.decode(&[0x88]).unwrap().unwrap();
    let (Picture::Eight(a), Picture::Eight(b)) = (next.picture, again.picture) else {
        panic!()
    };
    assert!(Arc::ptr_eq(&a, &b));
}

#[test]
fn unique_picture_storage_is_charged_once_and_before_replacement() {
    let high = minimum_budget(&[KEY]);
    let low = high - 1;
    assert!(matches!(Decoder::new(low).decode(KEY), Err(Error::Limit(n)) if n == low));
    let saved = 64 * 64 * 3 / 2;
    let mut short = Decoder::new(low + saved);
    short.decode(KEY).unwrap();
    assert!(matches!(short.decode(KEY), Err(Error::Limit(_))));
    assert!(short.decode(&[0x8e]).unwrap().is_some());
    let mut enough = Decoder::new(high + saved);
    for _ in 0..3 {
        enough.decode(KEY).unwrap();
    }
}

#[test]
fn an_inter_frame_needs_its_references() {
    assert!(matches!(
        Decoder::new(1 << 20).decode(NEXT),
        Err(Error::NoReference)
    ));
}

#[test]
fn out_of_range_transform_intermediates_are_rejected() {
    // The dequantized inputs fit in 16 signed bits. The 4 by 4 DCT sum reaches
    // 51383 in the first frame. In the second, ADST4 v reaches 32901 even
    // though all four rounded results fit.
    let cosine = &[
        0x82, 0x49, 0x83, 0x42, 0x20, 0x00, 0x70, 0x00, 0x72, 0x00, 0x1f, 0xe0, 0x00, 0x02, 0x00,
        0x00, 0x11, 0xbf, 0xfd, 0x7b, 0xa2, 0x00, 0x00, 0x00,
    ][..];
    let sine = &[
        0x82, 0x49, 0x83, 0x42, 0x20, 0x00, 0x70, 0x00, 0x72, 0x00, 0x1f, 0xa0, 0x00, 0x02, 0x00,
        0x00, 0x29, 0xcf, 0xec, 0x04, 0x46, 0xff, 0xc6, 0x90, 0x00, 0x00,
    ][..];
    for bytes in [cosine, sine] {
        let mut decoder = Decoder::new(1 << 20);
        assert!(matches!(
            decoder.decode(bytes),
            Err(Error::Value("inverse transform"))
        ));
        assert!(matches!(decoder.decode(&[0x88]), Err(Error::NoReference)));
    }
}

#[test]
fn a_failed_keyframe_does_not_reset_adapted_probabilities() {
    // The hidden intra-only frame loads probabilities learned by the preceding key.
    // Redisplay it from slot 2 and then show the original again from slot 0.
    let key = &[
        0x82, 0x49, 0x83, 0x42, 0x20, 0x00, 0x70, 0x00, 0x74, 0x00, 0x00, 0x20, 0x00, 0x02, 0x00,
        0x00, 0x11, 0xbf, 0xfd, 0x7b, 0xa2, 0x00, 0x00, 0x00,
    ];
    let hidden = &[
        0x84, 0x89, 0x30, 0x68, 0x40, 0x80, 0x00, 0xe0, 0x00, 0xe4, 0x00, 0x00, 0x40, 0x00, 0x04,
        0x00, 0x00, 0x11, 0xbf, 0xd2, 0xfa, 0xa0, 0x00, 0x00,
    ];
    let mut decoder = Decoder::new(4 << 20);
    let first = decoder.decode(key).unwrap().unwrap();
    assert_eq!(checksum(&first.picture), 0x5c14_48e5);
    let mut damaged = KEY.to_vec();
    *damaged.last_mut().unwrap() = 1;
    assert!(decoder.decode(&damaged).is_err());
    assert!(decoder.decode(hidden).unwrap().is_none());
    for (command, expected) in [(0x8a, 0x5c6d_e039), (0x88, 0x5c14_48e5)] {
        let shown = decoder.decode(&[command]).unwrap().unwrap();
        assert_eq!(checksum(&shown.picture), expected);
    }
}

#[test]
fn full_rotations_preserve_the_range_of_the_rounded_result() {
    // A sum in the optional two-product shortcut would be 32800. No value
    // written by the full rotation exceeds 16 signed bits.
    let bytes = &[
        0x82, 0x49, 0x83, 0x42, 0x20, 0x00, 0x70, 0x00, 0x72, 0x00, 0x00, 0x20, 0x00, 0x02, 0x00,
        0x00, 0x11, 0xbf, 0xff, 0xff, 0xf9, 0xff, 0xf5, 0x03, 0xab, 0xbf, 0xff, 0xff, 0xfc, 0xff,
        0xfa, 0x81, 0xc0, 0x00, 0x00,
    ];
    let picture = Decoder::new(1 << 20)
        .decode(bytes)
        .unwrap()
        .unwrap()
        .picture;
    assert_eq!(checksum(&picture), 0x2074_99eb);
}

#[test]
fn motion_and_segment_history_survive_failed_decodes_and_redisplay() {
    // Two tile rows, 12-bit 4:2:2, three hidden references, compound prediction
    // and adaptive probabilities. Checksums cover only the visible samples.
    let expected = [
        0xebcb_0868,
        0xbbf5_0188,
        0x0cac_590e,
        0xbb9c_7a4c,
        0x6600_f2e7,
        0xd4b6_0301,
        0xde9c_c531,
        0x357b_4b70,
        0x77cb_f35e,
        0x8675_08f3,
        0xe78e_8ac9,
        0xe0ff_c3e3,
        0x2f0b_3af1,
        0xb728_6e23,
        0x267d_7373,
        0xd2ba_2ea0,
        0x9d8d_67e3,
        0x7e94_927b,
        0x246d_c8d8,
        0x96b1_cd3b,
        0x0883_5c51,
        0x4471_30f9,
        0xb651_b4c9,
        0x3592_f893,
        0x0f1e_ef17,
        0x0d19_c1db,
        0xf8d3_046f,
        0x1f31_29c8,
        0x2bd3_3f73,
        0xfb89_7528,
        0x86a6_951e,
        0x4147_074e,
    ];
    let mut decoder = Decoder::new(2 << 20);
    let mut shown = 0_usize;
    let mut hidden = Vec::new();
    ivf::read(&include_bytes!("../clips/motion.ivf")[..], |packet| {
        for frame in Frames::new(packet)? {
            // Fail after decoding the last block of the last tile. Repeating the
            // previous picture must not advance the motion or probability history.
            let mut damaged = frame.to_vec();
            damaged.push(1);
            assert!(matches!(
                decoder.decode(&damaged),
                Err(Error::Value("padding"))
            ));
            if shown != 0 && shown.is_multiple_of(8) {
                let again = decoder.decode(&[0x88])?.unwrap();
                assert_eq!(checksum(&again.picture), expected[shown - 1]);
            }
            if let Some(display) = decoder.decode(frame)? {
                assert_eq!(
                    checksum(&display.picture),
                    expected[shown],
                    "picture {shown}"
                );
                shown += 1;
            } else {
                hidden.push(shown);
            }
        }
        Ok(true)
    })
    .unwrap();
    assert_eq!(shown, expected.len());
    assert_eq!(hidden, [1, 13, 25]);
}

proptest! {
    #[test]
    fn retry_after_damaged_inter_frame(position in any::<usize>(), bit in 0..8_u8) {
        let mut decoder = Decoder::new(1 << 20);
        let key = decoder.decode(KEY).unwrap().unwrap();
        let mut damaged = NEXT.to_vec();
        damaged[position % NEXT.len()] ^= 1 << bit;
        if decoder.decode(&damaged).is_err() {
            prop_assert_eq!(decoder.headers().slot(0), Some(key.image));
            let next = decoder.decode(NEXT).unwrap().unwrap();
            prop_assert_eq!(checksum(&next.picture), checksum(&key.picture));
        }
    }

    /// A damaged frame may still be decodable. If it fails, the complete input must work next.
    #[test]
    fn a_failed_read_accepts_a_retry(index in 0..8_usize, position in any::<usize>(), bit in 0..8_u8) {
        let bytes = Frames::new(KEYS).unwrap().nth(index).unwrap();
        let mut altered = bytes.to_vec();
        altered[position % bytes.len()] ^= 1 << bit;
        let mut decoder = Decoder::new(2 << 20);
        if decoder.decode(&altered).is_err() {
            prop_assert_eq!(decoder.headers().slot(0), None);
            prop_assert!(decoder.decode(bytes).is_ok());
        }
    }
}
