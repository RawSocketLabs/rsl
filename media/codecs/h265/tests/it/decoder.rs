//! Small complete pictures with hand-encoded CABAC intervals.

mod references;

use media_h265::{Decoder, Error, Sets, Shown, Unit, Units};
use media_picture::Picture;
use proptest::prelude::*;

use crate::put::Put;

// QP 26, no coding split, planar via candidate zero, derived chroma,
// no residual. Each code ends at the top of its terminating interval.
const FLAT: &[u8] = &[0x06, 0x77];
const TWO: &[u8] = &[0x05, 0x08, 0x1e];

fn sets(sequence: Put, picture: Put) -> Sets {
    let mut sets = Sets::new();
    for bytes in [
        Put::video(4, 1, 0).finish(32),
        sequence.finish(33),
        picture.finish(34),
    ] {
        sets.add(&Unit::new(&bytes).unwrap()).unwrap();
    }
    sets
}

fn simple(width: u32, height: u32, depth: u32) -> Sets {
    sets(Put::sequence(0, width, height, depth), Put::picture(0, 0))
}

/// Dependent segments allowed, QP 26, no optional prediction tools.
fn pps() -> Put {
    Put::default()
        .ue(0)
        .ue(0)
        .bits("1 0 000 0 0")
        .ue(0)
        .ue(0)
        .se(0)
        .bits("0 0 0")
        .se(0)
        .se(0)
        .bits("0 0 0 0")
}

fn idr() -> Put {
    Put::default().bits("1 0").ue(0).ue(2).se(0)
}

/// Align the slice header. The final CABAC bin already contains the
/// trailing one, so remove the extra stop byte from the field writer.
fn unit(header: Put, body: &[u8]) -> Vec<u8> {
    let mut bytes = header.aligned().data(body).finish(19);
    assert_eq!(bytes.pop(), Some(0x80));
    bytes
}

fn push(decoder: &mut Decoder, data: &[u8], time: i64) -> Result<(), Error> {
    decoder.push(&Unit::new(data)?, Some(time))
}

fn flat(shown: Shown, width: u32, height: u32, depth: u8, time: i64) {
    assert_eq!(shown.time, Some(time));
    let f = shown.picture.format();
    assert_eq!((f.width, f.height, f.luma_bits), (width, height, depth));
    match shown.picture {
        Picture::Eight(frame) => {
            assert_eq!(depth, 8);
            for c in 0..3 {
                assert!(frame.plane(c).rows().flatten().all(|&v| v == 128));
            }
        }
        Picture::Sixteen(frame) => {
            for c in 0..3 {
                assert!(
                    frame
                        .plane(c)
                        .rows()
                        .flatten()
                        .all(|&v| v == 1 << (depth - 1))
                );
            }
        }
    }
}

#[test]
fn a_single_block_at_each_depth_uses_the_neutral_reference() {
    for depth in 8..=16u8 {
        let mut decoder = Decoder::new(simple(16, 16, u32::from(depth)), 4096);
        push(&mut decoder, &unit(idr(), FLAT), -3).unwrap();
        decoder.finish().unwrap();
        flat(decoder.next_picture().unwrap(), 16, 16, depth, -3);
        assert!(decoder.next_picture().is_none());
    }
}

#[test]
fn dependent_segments_keep_probabilities_and_the_first_timestamp() {
    let picture = pps().bits("0 0 0 0 0 0").ue(0).bits("0 0");
    let mut decoder = Decoder::new(sets(Put::sequence(0, 32, 16, 8), picture), 4096);
    let first = unit(idr(), FLAT);
    let dependent = Put::default().bits("0 0").ue(0).bits("1 1");
    // The second tree uses the first tree's adapted states.
    let second = unit(dependent, &[0x09, 0x66]);
    push(&mut decoder, &first, 997).unwrap();
    assert!(decoder.next_picture().is_none());
    let mut enhancement = unit(idr(), FLAT);
    enhancement[1] = 9;
    assert_eq!(push(&mut decoder, &enhancement, 123), Err(Error::Layer(1)));
    push(&mut decoder, &[78, 9, 0x80], 124).unwrap(); // Layer 1 prefix SEI.
    push(&mut decoder, &second, 998).unwrap();
    decoder.finish().unwrap();
    flat(decoder.next_picture().unwrap(), 32, 16, 8, 997);

    // Neither a gap nor a failed segment can seed a later continuation.
    assert!(push(&mut decoder, &second, 999).is_err());
    push(&mut decoder, &first, 1000).unwrap();
    assert!(push(&mut decoder, &second[..second.len() - 1], 1001).is_err());
    assert!(push(&mut decoder, &second, 1002).is_err());
    push(&mut decoder, &first, 1003).unwrap();
    assert_eq!(decoder.finish(), Err(Error::Short));
    push(&mut decoder, &unit(idr(), TWO), 1004).unwrap();
    decoder.finish().unwrap();
    flat(decoder.next_picture().unwrap(), 32, 16, 8, 1004);
}

#[test]
fn tile_boundaries_reset_but_wavefront_rows_synchronize_after_two_trees() {
    // Two columns of one tree each. The first subset ends with both
    // end_of_slice_segment_flag=0 and end_of_subset_one_bit=1.
    let tiles = pps()
        .bits("1 0")
        .ue(1)
        .ue(0)
        .bits("1 0 0 0 0 0")
        .ue(0)
        .bits("0 0");
    let mut decoder = Decoder::new(sets(Put::sequence(0, 32, 16, 8), tiles), 4096);
    let header = idr().ue(1).ue(0).u(1, 1);
    let body = [0x06, 0x75, 0x06, 0x77];
    push(&mut decoder, &unit(header.clone(), &body), 1).unwrap();
    decoder.finish().unwrap();
    flat(decoder.next_picture().unwrap(), 32, 16, 8, 1);
    let mut wrong = body;
    wrong[1] = 0x77;
    assert!(push(&mut decoder, &unit(header.clone(), &wrong), 2).is_err());

    let rows = pps().bits("0 1 0 0 0 0").ue(0).bits("0 0");
    let mut narrow = Decoder::new(sets(Put::sequence(0, 16, 32, 8), rows.clone()), 4096);
    push(&mut narrow, &unit(header, &body), 3).unwrap();
    narrow.finish().unwrap();
    flat(narrow.next_picture().unwrap(), 16, 32, 8, 3);
    let mut wide = Decoder::new(sets(Put::sequence(0, 32, 32, 8), rows), 4096);
    let header = idr().ue(1).ue(1).u(2, 2);
    let body = [0x05, 0x08, 0x1a, 0x06, 0xb3, 0x38];
    push(&mut wide, &unit(header, &body), 4).unwrap();
    wide.finish().unwrap();
    flat(wide.next_picture().unwrap(), 32, 32, 8, 4);
}

/// One flat intra picture with explicit POC and empty reference set.
fn intra(number: u8, poc: u32) -> Vec<u8> {
    let first = if number >= 16 { "1 0" } else { "1" };
    let header = Put::default()
        .bits(first)
        .ue(0)
        .ue(2)
        .u(8, poc)
        .bits("0")
        .ue(0)
        .ue(0)
        .se(0);
    let mut data = unit(header, FLAT);
    data[0] = number << 1;
    data
}

#[test]
fn a_delayed_picture_can_be_released_or_discarded() {
    for discard in [false, true] {
        let mut decoder = Decoder::new(simple(16, 16, 8), 4096);
        let mut next = unit(idr(), FLAT);
        push(&mut decoder, &next, 10).unwrap();
        assert!(decoder.is_delayed(10));
        assert!(!decoder.is_delayed(11));
        assert!(decoder.next_picture().is_none());
        if discard {
            next[2] |= 0x40;
        }
        push(&mut decoder, &next, 11).unwrap();
        assert!(!decoder.is_delayed(10));
        assert!(decoder.is_delayed(11));
        let output = decoder.next_picture().and_then(|picture| picture.time);
        assert_eq!(output, (!discard).then_some(10));
        decoder.finish().unwrap();
        assert!(!decoder.is_delayed(11));
        assert_eq!(decoder.next_picture().unwrap().time, Some(11));
    }
}

#[test]
fn delayed_frames_keep_the_display_information_they_were_decoded_with() {
    let sequence = Put::before_pcm(0, 16, 16, 8)
        .bits("0")
        .ue(0)
        .bits("0 0 0 1 1")
        .u(8, 16)
        .bits("0 0 0 0 0 0 1")
        .ue(0)
        .ue(1)
        .ue(2)
        .ue(0)
        .bits("0 0 0");
    let mut decoder = Decoder::new(sets(sequence, Put::picture(0, 0)), 4096);
    push(&mut decoder, &unit(idr(), FLAT), 10).unwrap();
    assert!(decoder.next_picture().is_none());

    // The next IDR releases the first frame after replacing the SPS at ID 0.
    push(&mut decoder, &Put::sequence(0, 16, 16, 8).finish(33), 11).unwrap();
    push(&mut decoder, &unit(idr(), FLAT), 12).unwrap();
    let first = decoder.next_picture().unwrap();
    let vui = first.usability.unwrap();
    assert_eq!(vui.aspect_ratio, Some((2, 1)));
    let edges = vui.display.unwrap();
    assert_eq!((edges.right, edges.top), (2, 4));
    flat(first, 16, 16, 8, 10);
    decoder.finish().unwrap();
    let second = decoder.next_picture().unwrap();
    assert_eq!(second.usability, None);
    flat(second, 16, 16, 8, 12);
}

#[test]
fn rasl_output_depends_on_the_associated_irap_and_sequence_boundary() {
    let mut decoder = Decoder::new(simple(16, 16, 8), 4096);
    for (number, poc) in [(21, 3), (8, 1), (6, 2)] {
        push(&mut decoder, &intra(number, poc), i64::from(poc)).unwrap();
        push(&mut decoder, &[70, 1, 0x10], -1).unwrap();
    }
    decoder.finish().unwrap();
    let times: Vec<_> = core::iter::from_fn(|| decoder.next_picture())
        .map(|s| s.time.unwrap())
        .collect();
    assert_eq!(times, [2, 3]);

    // An enhancement-layer EOS must not reset base-layer random access.
    push(&mut decoder, &unit(idr(), FLAT), 0).unwrap();
    let mut enhancement = unit(idr(), FLAT);
    enhancement[1] = 9;
    assert_eq!(push(&mut decoder, &enhancement, 123), Err(Error::Layer(1)));
    push(&mut decoder, &[78, 9, 0x80], 124).unwrap(); // Layer 1 prefix SEI.
    push(&mut decoder, &[72, 9], -1).unwrap();
    push(&mut decoder, &intra(21, 3), 3).unwrap();
    push(&mut decoder, &intra(8, 1), 1).unwrap();
    push(&mut decoder, &[72, 1], -1).unwrap();
    push(&mut decoder, &intra(21, 5), 5).unwrap();
    push(&mut decoder, &intra(8, 4), 4).unwrap();
    decoder.finish().unwrap();
    let times: Vec<_> = core::iter::from_fn(|| decoder.next_picture())
        .map(|s| s.time.unwrap())
        .collect();
    // The post-EOS CRA discards the old delayed CRA at time 3.
    assert_eq!(times, [0, 1, 5]);
}

#[test]
fn a_cra_and_its_leading_pictures_must_follow_earlier_output() {
    for (pictures, error) in [
        (
            &[(21, 3), (1, 5), (21, 4)][..],
            "random access picture order",
        ),
        (&[(21, 3), (1, 5), (21, 7), (6, 4)], "RADL picture order"),
        (&[(21, 3), (21, 7), (6, 4), (8, 5)], "RASL picture order"),
        (&[(21, 3), (21, 7), (8, 5), (6, 4)], "RADL picture order"),
        (&[(21, 3), (21, 7), (8, 2)], "RASL picture order"),
        (&[(21, 7), (8, 5), (7, 4)], "RADL picture order"),
    ] {
        let mut decoder = Decoder::new(simple(16, 16, 8), 4096);
        let (&(last, count), earlier) = pictures.split_last().unwrap();
        for &(number, poc) in earlier {
            push(&mut decoder, &intra(number, poc), i64::from(poc)).unwrap();
        }
        assert_eq!(
            push(&mut decoder, &intra(last, count), 0),
            Err(Error::Value(error))
        );
    }
}

#[test]
fn active_sets_can_be_repeated_but_may_only_change_for_a_new_sequence() {
    let sps = Put::sequence(0, 16, 16, 8).finish(33);
    let vps = Put::video(4, 1, 0).finish(32);
    let mut decoder = Decoder::new(simple(16, 16, 8), 4096);
    for replacement in [
        Put::sequence(0, 16, 16, 10).finish(33),
        Put::video(5, 1, 0).finish(32),
        Put::before_pcm(0, 16, 16, 8)
            .bits("0")
            .ue(0)
            .bits("0 0 0 0 1")
            .u(8, 1)
            .bits("1")
            .finish(33),
    ] {
        for bytes in [&unit(idr(), FLAT), &vps, &sps, &intra(1, 1)] {
            push(&mut decoder, bytes, 1).unwrap();
        }

        // Restoring the active set does not make the intervening change legal.
        for bytes in [&replacement, &vps, &sps] {
            push(&mut decoder, bytes, 2).unwrap();
        }
        assert_eq!(
            push(&mut decoder, &intra(21, 2), 2),
            Err(Error::Value("active sequence parameter sets"))
        );
        while decoder.next_picture().is_some() {}
    }
    let next = Put::sequence(0, 16, 16, 10).finish(33);
    push(&mut decoder, &next, 3).unwrap();
    push(&mut decoder, &unit(idr(), FLAT), 4).unwrap();
    decoder.finish().unwrap();
    while let Some(shown) = decoder.next_picture() {
        if shown.time == Some(4) {
            flat(shown, 16, 16, 10, 4);
            return;
        }
    }
    panic!("new sequence missing");
}

#[test]
fn display_order_cannot_cross_the_access_point_or_revisit_a_released_picture() {
    for (kind, poc) in [(6, 4), (7, 3), (1, 2), (1, 3)] {
        let mut decoder = Decoder::new(simple(16, 16, 8), 4096);
        push(&mut decoder, &intra(21, 3), 3).unwrap();
        assert_eq!(
            push(&mut decoder, &intra(kind, poc), 4),
            Err(Error::Value("picture order count"))
        );
    }

    // This SPS permits one delayed picture. By the time 7 arrives,
    // picture 5 has left both the reference set and the output queue.
    let mut decoder = Decoder::new(simple(16, 16, 8), 4096);
    for poc in [3, 5, 7] {
        let kind = if poc == 3 { 21 } else { 1 };
        push(&mut decoder, &intra(kind, poc), i64::from(poc)).unwrap();
    }
    assert_eq!(decoder.next_picture().unwrap().time, Some(3));
    assert_eq!(decoder.next_picture().unwrap().time, Some(5));
    assert_eq!(
        push(&mut decoder, &intra(1, 4), 4),
        Err(Error::Value("picture output order"))
    );
}

#[test]
fn only_an_associated_random_access_picture_permits_leading_pictures() {
    for kind in 16..=21 {
        for leading in 6..=9 {
            let mut decoder = Decoder::new(simple(16, 16, 8), 4096);
            let idr_kind = matches!(kind, 19 | 20);
            let start = if idr_kind {
                let mut data = unit(idr(), FLAT);
                data[0] = kind << 1;
                data
            } else {
                intra(kind, 3)
            };
            push(&mut decoder, &start, 1).unwrap();
            let before = if idr_kind { 255 } else { 2 };
            let result = push(&mut decoder, &intra(leading, before), 0);
            if matches!(kind, 16 | 21) || (matches!(kind, 17 | 19) && leading <= 7) {
                result.unwrap();
            } else {
                assert_eq!(result, Err(Error::Value("unexpected leading picture")));
            }
        }
    }
    let mut decoder = Decoder::new(simple(16, 16, 8), 4096);
    let mut invalid = intra(21, 3);
    let n = invalid.len();
    invalid[n - 2..].fill(0xff);
    assert!(push(&mut decoder, &invalid, 3).is_err());
    assert!(push(&mut decoder, &intra(8, 1), 1).is_err());
    assert!(decoder.next_picture().is_none());
    push(&mut decoder, &intra(21, 3), 3).unwrap();
    push(&mut decoder, &intra(1, 4), 4).unwrap();
    assert!(push(&mut decoder, &intra(6, 2), 2).is_err());
}

#[test]
fn a_dependent_wavefront_segment_cannot_extend_a_mid_row_slice_to_the_next_row() {
    let rows = pps().bits("0 1 0 0 0 0").ue(0).bits("0 0");
    let mut decoder = Decoder::new(sets(Put::sequence(0, 32, 32, 8), rows), 4096);
    push(&mut decoder, &[0x26, 1, 0xaf, 0x80, 6, 0x77], 1).unwrap();
    push(&mut decoder, &[0x26, 1, 0x25, 0xf0, 6, 0x77], 1).unwrap();
    assert_eq!(
        push(&mut decoder, &[0x26, 1, 0x3b, 9, 0x66], 1),
        Err(Error::Value("wavefront slice spans rows"))
    );
}

#[test]
fn inline_reference_syntax_must_match_even_when_both_lists_are_empty() {
    let sequence = Put::before_pcm(0, 32, 16, 8)
        .bits("0")
        .ue(1)
        .ue(0)
        .ue(0)
        .bits("0 0 0 0 0");
    let mut decoder = Decoder::new(sets(sequence, Put::picture(0, 0)), 4096);

    // First slice sends the empty set directly. The second predicts an
    // empty set from the SPS and discards the additional delta.
    push(&mut decoder, &[0x2a, 1, 0xac, 0, 0xf0, 6, 0x77], 1).unwrap();
    assert_eq!(
        push(&mut decoder, &[0x2a, 1, 0x36, 0, 0xd3, 6, 0x77], 1),
        Err(Error::Value("inconsistent slice headers"))
    );
}

#[test]
fn the_prediction_flags_for_a_zero_delta_also_have_to_match() {
    // The SPS has delta −1. Shifting by +1 removes this entry, regardless
    // of its two flags. The extra delta is explicitly discarded.
    let sequence = Put::before_pcm(0, 32, 16, 8)
        .bits("0")
        .ue(1)
        .ue(1)
        .ue(0)
        .ue(0)
        .bits("0 0 0 0 0 0");
    let template = sets(sequence, Put::picture(0, 0));
    let slice = |first, flags| {
        let header = if first {
            Put::default().bits("1 0").ue(0)
        } else {
            Put::default().bits("0 0").ue(0).bits("1")
        };
        let mut data = unit(
            header
                .ue(2)
                .u(8, 0)
                .bits("0 1")
                .ue(0)
                .bits("0")
                .ue(0)
                .bits(flags)
                .bits("0 0")
                .se(0),
            FLAT,
        );
        data[0] = 42;
        data
    };
    for a in ["00", "01", "1"] {
        for b in ["00", "01", "1"] {
            let mut decoder = Decoder::new(template.clone(), 4096);
            push(&mut decoder, &slice(true, a), 1).unwrap();
            let result = push(&mut decoder, &slice(false, b), 1);
            if a == b {
                result.unwrap();
            } else {
                assert_eq!(result, Err(Error::Value("inconsistent slice headers")));
            }
        }
    }
}

#[test]
fn stopping_inside_a_code_or_its_padding_never_yields_a_picture() {
    let mut decoder = Decoder::new(simple(32, 16, 8), 4096);
    let data = unit(idr(), TWO);
    for end in 0..data.len() {
        assert!(push(&mut decoder, &data[..end], 0).is_err());
        assert!(decoder.next_picture().is_none());
    }
    for bad in [
        &[0xff, 0xff][..],
        &[5, 8, 0x1f],
        &[5, 8, 0x1e, 1],
        &[5, 8, 0x1e, 0, 3],
    ] {
        assert!(push(&mut decoder, &unit(idr(), bad), 0).is_err());
    }
    let mut padded = unit(idr(), TWO);
    padded.extend([0, 0, 3]);
    push(&mut decoder, &padded, 1234).unwrap();
    decoder.finish().unwrap();
    flat(decoder.next_picture().unwrap(), 32, 16, 8, 1234);
}

#[test]
fn queued_pictures_and_unescaped_payloads_share_the_limit() {
    let sets = simple(16, 16, 8);
    let mut decoder = Decoder::new(sets.clone(), 800);
    let data = unit(idr(), FLAT);
    push(&mut decoder, &data, 1).unwrap();
    assert!(matches!(push(&mut decoder, &data, 2), Err(Error::Limit(_))));
    flat(decoder.next_picture().unwrap(), 16, 16, 8, 1);
    push(&mut decoder, &data, 3).unwrap();
    decoder.finish().unwrap();
    flat(decoder.next_picture().unwrap(), 16, 16, 8, 3);
    let mut escaped = data.clone();
    for _ in 0..150 {
        escaped.extend([0, 0, 3]);
    }
    assert!(matches!(
        push(&mut decoder, &escaped, 4),
        Err(Error::Limit(_))
    ));
    let mut tiny = Decoder::new(sets, 0);
    assert!(matches!(push(&mut tiny, &data, 0), Err(Error::Limit(_))));
    assert!(matches!(push(&mut tiny, &escaped, 0), Err(Error::Limit(_))));
}

#[test]
fn pcm_restarts_the_arithmetic_registers_after_raw_samples() {
    let sequence = Put::before_pcm(0, 16, 16, 10)
        .bits("1")
        .u(4, 7)
        .u(4, 7)
        .ue(1)
        .ue(0)
        .bits("1")
        .ue(0)
        .bits("0 0 0 0 0");
    let mut decoder = Decoder::new(sets(sequence, Put::picture(0, 0)), 4096);

    // No coding split, PCM termination, zero padding, eight-bit samples,
    // then a fresh interval with a terminating bin and no other decisions.
    let mut raw = vec![0x86, 0x80];
    raw.extend(0..=255);
    raw.extend([0; 64]);
    raw.extend([239; 64]);
    raw.extend([0xfe, 0x80]);
    let bytes = unit(idr(), &raw);
    push(&mut decoder, &bytes, -9).unwrap();
    decoder.finish().unwrap();
    let Picture::Sixteen(frame) = decoder.next_picture().unwrap().picture else {
        panic!()
    };
    assert!(
        frame
            .plane(0)
            .rows()
            .flatten()
            .copied()
            .eq((0..=255u16).map(|v| v << 2))
    );
    assert!(frame.plane(1).rows().flatten().all(|&v| v == 0));
    assert!(frame.plane(2).rows().flatten().all(|&v| v == 956));
    raw[1] |= 1;
    assert!(push(&mut decoder, &unit(idr(), &raw), 0).is_err());
}

#[test]
fn reserved_extension_data_does_not_change_the_picture() {
    let sequence = Put::before_pcm(0, 16, 16, 8)
        .bits("0")
        .ue(0)
        .bits("0 0 0 0 1")
        .u(8, 0x0f)
        .bits("1 1 0 1");
    let mut decoder = Decoder::new(sets(sequence, Put::picture(0, 0)), 4096);
    push(&mut decoder, &unit(idr(), FLAT), 7).unwrap();
    decoder.finish().unwrap();
    flat(decoder.next_picture().unwrap(), 16, 16, 8, 7);
}

/// CRC of visible samples, in plane order, high depths little endian.
pub(super) fn checksum(frame: &Picture) -> u32 {
    let mut crc = !0u32;
    let mut update = |byte: u8| {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 * (crc & 1));
        }
    };
    for c in 0..frame.format().layout.planes() {
        match frame {
            Picture::Eight(f) => f.plane(c).rows().flatten().copied().for_each(&mut update),
            Picture::Sixteen(f) => f
                .plane(c)
                .rows()
                .flatten()
                .flat_map(|v| v.to_le_bytes())
                .for_each(&mut update),
        }
    }
    !crc
}

const RAMP: &[u8] = include_bytes!("../clips/ramp420.hevc");

#[test]
fn partial_trees_and_the_visible_window_match_hm() {
    // Original 34x34 ramps encoded by x265 at QP 28, CTU 32, SAO,
    // deblocking offsets +3, transform skip enabled. HM 19.0 supplied
    // the visible samples, including the two subsampled layouts.
    for (bytes, depth, crc) in [
        (RAMP, 10, 0x699a_c749),
        (
            include_bytes!("../clips/ramp422.hevc").as_slice(),
            12,
            0x238d_0e56,
        ),
        (
            include_bytes!("../clips/ramp444.hevc").as_slice(),
            8,
            0x5cf5_4d7d,
        ),
        (
            include_bytes!("../clips/ramp-gray.hevc").as_slice(),
            8,
            0x6cfe_d7a2,
        ),
    ] {
        let mut decoder = Decoder::new(Sets::new(), 1 << 16);
        for u in Units::after_start_codes(bytes).unwrap() {
            decoder.push(&u.unwrap(), Some(491)).unwrap();
        }
        decoder.finish().unwrap();
        let shown = decoder.next_picture().unwrap();
        assert_eq!(shown.time, Some(491));
        let fmt = shown.picture.format();
        assert_eq!((fmt.width, fmt.height, fmt.luma_bits), (34, 34, depth));
        assert_eq!(checksum(&shown.picture), crc);
        assert!(decoder.next_picture().is_none());
    }
}

proptest! {
    #[test]
    fn arbitrary_cabac_never_leaves_state_in_the_next_independent_picture(
        body in prop::collection::vec(any::<u8>(),0..256),
        depth in 8..=16u8,
    ){
        let mut decoder=Decoder::new(simple(16,16,u32::from(depth)),4096);
        let _=push(&mut decoder,&unit(idr(),&body),1);
        let _=decoder.finish();
        let _=decoder.next_picture();
        push(&mut decoder,&unit(idr(),FLAT),2).unwrap();
        decoder.finish().unwrap();
        flat(decoder.next_picture().unwrap(),16,16,depth,2);
    }

    #[test]
    fn a_changed_ramp_is_bounded_and_recoverable(
        changes in prop::collection::vec((0..RAMP.len(),any::<u8>()),1..12)
    ){
        let mut data=RAMP.to_vec();
        for (i,mask) in changes{
            data[i]^=mask;
        }
        let mut decoder=Decoder::new(Sets::new(),1<<16);
        if let Ok(units)=Units::after_start_codes(&data) {
            for u in units.flatten(){
                let _=decoder.push(&u,None);
                while decoder.next_picture().is_some(){}
            }
        }
        let _=decoder.finish();
        while decoder.next_picture().is_some(){}
        for u in Units::after_start_codes(RAMP).unwrap(){
            decoder.push(&u.unwrap(),None).unwrap();
        }
        decoder.finish().unwrap();
        prop_assert_eq!(checksum(&decoder.next_picture().unwrap().picture),0x699a_c749);
    }
}
