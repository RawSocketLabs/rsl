//! Independently written slice segment headers and entropy data boundaries.

use media_h265::{Error, Sets, SliceKind, Unit};
use proptest::prelude::*;

use crate::put::Put;

fn parameters(sequence: Put, picture: Put) -> Sets {
    let mut sets = Sets::new();
    for bytes in [
        picture.finish(34),
        sequence.finish(33),
        Put::video(16, 1, 0).finish(32),
    ] {
        sets.add(&Unit::new(&bytes).unwrap()).unwrap();
    }
    sets
}

fn simple() -> Sets {
    parameters(Put::sequence(0, 64, 32, 8), Put::picture(0, 0))
}

fn segment(data: Put, number: u8) -> Vec<u8> {
    data.aligned().data(&[0x56, 0x34]).finish(number)
}

fn idr() -> Put {
    Put::default().bits("1 1").ue(0).ue(2).se(0)
}

fn reject(sets: &Sets, bytes: &[u8]) -> Error {
    sets.slice(&Unit::new(bytes).unwrap()).unwrap_err()
}

fn tools() -> Put {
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
}

fn tiled() -> Sets {
    let p = tools()
        .bits("0 0 0 0 1 0")
        .ue(1)
        .ue(1)
        .bits("1 0 0 0 0 0")
        .ue(0)
        .bits("1 0");
    parameters(Put::sequence(0, 64, 32, 8), p)
}

fn sequence() -> Put {
    Put::default()
        .bits("0000 000 1")
        .profile()
        .ue(0)
        .ue(1)
        .ue(64)
        .ue(32)
        .bits("0")
        .ue(0)
        .ue(0)
        .ue(4)
        .bits("0")
        .ue(7)
        .ue(1)
        .ue(0)
        .ue(0)
        .ue(1)
        .ue(0)
        .ue(2)
        .ue(0)
        .ue(0)
        .bits("0 0 0 0")
}

#[test]
fn a_first_slice_reports_output_from_a_bounded_prefix_and_just_the_pps() {
    let mut sets = Sets::new();
    for id in [0, 1, 31, 63] {
        for extra in 0..=7 {
            let pps = Put::default()
                .ue(id)
                .ue(0)
                .bits("0 1")
                .u(3, extra)
                .bits("0 0")
                .ue(0)
                .ue(0)
                .se(0)
                .bits("0 0 0")
                .se(0)
                .se(0)
                .bits("0 0 0 0 0 0 0 0 0 0")
                .ue(0)
                .bits("0 0")
                .finish(34);
            sets.add(&Unit::new(&pps).unwrap()).unwrap();
            for (number, kind) in [(1, 0), (7, 1), (21, 2)] {
                for output in [false, true] {
                    let start = if number == 21 { "1 0" } else { "1" };
                    let data = Put::default()
                        .bits(start)
                        .ue(id)
                        .u(extra, 0)
                        .ue(kind)
                        .bits(if output { "1" } else { "0" })
                        .u(24, 0)
                        .finish(number);
                    let prefix = Unit::new(&data[..6]).unwrap();
                    assert_eq!(sets.first_slice_output(&prefix), Ok(Some(output)));
                }
            }
        }
    }
    let read = |bytes| sets.first_slice_output(&Unit::new(bytes).unwrap());
    assert_eq!(read(&[2, 1, 0]), Ok(None));
    assert_eq!(read(&[2, 1]), Err(Error::Short));
    assert_eq!(read(&[2, 1, 0xc0]), Err(Error::Short));
    assert_eq!(read(&[2, 1, 0xb0]), Err(Error::MissingPicture(2)));
    assert_eq!(read(&[2, 9, 0xff]), Err(Error::Layer(1)));
    assert_eq!(read(&[68, 1]), Err(Error::Value("nal_unit_type")));

    let pps = Put::picture(0, 0).finish(34);
    sets.add(&Unit::new(&pps).unwrap()).unwrap();
    assert_eq!(
        sets.first_slice_output(&Unit::new(&[2, 1, 0xe0]).unwrap()),
        Ok(Some(true))
    );
}

#[test]
fn an_idr_segment_has_no_picture_order_or_references() {
    let sets = simple();
    let mut bytes = segment(idr(), 19);
    bytes.extend([0, 0, 3]);
    let unit = Unit::new(&bytes).unwrap();
    let s = sets.slice(&unit).unwrap();
    assert!(s.first && s.no_output_of_prior_pics);
    assert_eq!(s.address, 0);
    let slice = s.slice.as_ref().unwrap();
    assert_eq!((slice.kind, slice.qp, slice.poc_lsb), (SliceKind::I, 26, 0));
    assert!(slice.output && slice.prediction.is_none());
    assert_eq!(slice.references.used(), 0);
    assert_eq!(slice.deblocking_div2, Some([0, 0]));
    assert_eq!(s.entries()[0].stored, 3);
    assert_eq!(s.entries()[0].unescaped, 1);
    assert_eq!(s.subsets().next().unwrap(), [0x56, 0x34, 0x80, 0, 0]);
}

#[test]
fn even_a_byte_aligned_header_needs_the_alignment_one() {
    // Four flags and IDs through the reserved bit, then 011 and 1.
    let p = Put::default()
        .ue(0)
        .ue(0)
        .bits("0 0 001 0 0")
        .ue(0)
        .ue(0)
        .se(0)
        .bits("000")
        .se(0)
        .se(0)
        .u(10, 0)
        .ue(0)
        .bits("00");
    let sets = parameters(Put::sequence(0, 64, 32, 8), p);
    let data = Put::default().bits("1 0 1 0").ue(2).se(0);
    let bytes = segment(data.clone(), 20);
    let s = sets.slice(&Unit::new(&bytes).unwrap()).unwrap();
    assert_eq!(bytes[3], 0x80);
    assert_eq!(s.entries()[0].stored, 4);
    let bad = data.data(&[0x7f, 0x34]).finish(20);
    assert_eq!(reject(&sets, &bad), Error::Value("byte_alignment"));
}

#[test]
fn escapes_in_the_header_and_between_entries_are_counted_in_stored_positions() {
    let sets = tiled();
    let data = idr()
        .ue(2)
        .ue(2)
        .u(3, 4)
        .u(3, 3)
        .ue(6)
        .u(32, 0)
        .u(16, 0)
        .aligned();
    let bytes = data.data(&[0, 0, 1, 0x91, 0, 0, 2, 0x43, 0xff]).finish(19);
    let s = sets.slice(&Unit::new(&bytes).unwrap()).unwrap();
    assert_eq!(s.extension.as_deref(), Some([0; 6].as_slice()));
    let e = s.entries();
    assert_eq!(e.len(), 3);
    assert!(e[0].stored > e[0].unescaped + 2);
    assert_eq!(e[1].stored - e[0].stored, 5);
    assert_eq!(e[1].unescaped - e[0].unescaped, 4);
    assert_eq!(e[2].stored - e[1].stored, 4);
    assert_eq!(e[2].unescaped - e[1].unescaped, 3);
    assert_eq!(bytes[e[2].stored], 0x43);
    let parts = s.subsets().collect::<Vec<_>>();
    assert_eq!(parts[0], [0, 0, 1, 0x91]);
    assert_eq!(parts[1], [0, 0, 2]);
    assert_eq!(parts[2], [0x43, 0xff, 0x80]);
}

#[test]
fn dependent_segments_carry_their_own_address_entries_and_extension() {
    let sets = tiled();
    let data = Put::default()
        .bits("0")
        .ue(0)
        .bits("1")
        .u(3, 2)
        .ue(1)
        .ue(0)
        .bits("0")
        .ue(1)
        .u(8, 0xa1);
    let bytes = segment(data, 1);
    let s = sets.slice(&Unit::new(&bytes).unwrap()).unwrap();
    assert!(!s.first && !s.no_output_of_prior_pics && s.slice.is_none());
    assert_eq!(s.address, 2);
    assert_eq!(s.extension, Some(vec![0xa1]));
    assert_eq!(
        s.subsets().collect::<Vec<_>>(),
        [&[0x56][..], &[0x34, 0x80]]
    );
}

#[test]
fn long_term_cycles_restart_at_the_first_slice_supplied_reference() {
    let seq = sequence()
        .ue(0)
        .bits("1")
        .ue(2)
        .u(8, 4)
        .bits("1")
        .u(8, 50)
        .bits("0 0 0 0 0");
    let sets = parameters(seq, Put::picture(0, 0));
    let data = Put::default()
        .bits("1")
        .ue(0)
        .ue(1)
        .u(8, 60)
        .bits("0")
        .ue(0)
        .ue(0)
        .ue(2)
        .ue(3)
        .bits("1 1")
        .ue(1)
        .bits("0 1")
        .ue(2)
        .u(8, 6)
        .bits("1 1")
        .ue(0)
        .u(8, 57)
        .bits("0 0")
        .u(8, 1)
        .bits("1 1")
        .ue(2)
        .bits("0")
        .ue(0)
        .se(0);
    let bytes = segment(data, 1);
    let slice = sets
        .slice(&Unit::new(&bytes).unwrap())
        .unwrap()
        .slice
        .unwrap();
    let refs = &slice.references;
    assert_eq!(refs.used(), 3);
    let actual = refs
        .long_term
        .iter()
        .map(|r| (r.index, r.poc_lsb, r.cycles))
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            (Some(1), 50, Some(1)),
            (Some(0), 4, Some(3)),
            (None, 6, Some(0)),
            (None, 57, None),
            (None, 1, Some(2))
        ]
    );
}

#[test]
fn an_empty_long_term_list_still_allows_slice_entries() {
    let seq = sequence().ue(0).bits("1").ue(0).bits("0 0 0 0");
    let sets = parameters(seq, Put::picture(0, 0));
    let data = Put::default()
        .bits("1")
        .ue(0)
        .ue(1)
        .u(8, 2)
        .bits("0")
        .ue(0)
        .ue(0)
        .ue(1)
        .u(8, 1)
        .bits("1 0 0")
        .ue(0)
        .se(0);
    let bytes = segment(data, 1);
    let slice = sets
        .slice(&Unit::new(&bytes).unwrap())
        .unwrap()
        .slice
        .unwrap();
    assert_eq!(slice.references.long_term[0].poc_lsb, 1);
    assert_eq!(slice.prediction.unwrap().active, [1, 0]);
}

#[test]
fn a_slice_can_predict_from_an_older_sequence_candidate() {
    let seq = sequence()
        .ue(2)
        .ue(1)
        .ue(0)
        .ue(0)
        .bits("1")
        .bits("0")
        .ue(0)
        .ue(0)
        .bits("0 0 0 0 0");
    let sets = parameters(seq, Put::picture(0, 0));
    let data = Put::default()
        .bits("1")
        .ue(0)
        .ue(1)
        .u(8, 3)
        .bits("0 1")
        .ue(1)
        .bits("1")
        .ue(0)
        .bits("1 01")
        .bits("0")
        .ue(2)
        .se(-2);
    let bytes = segment(data, 1);
    let slice = sets
        .slice(&Unit::new(&bytes).unwrap())
        .unwrap()
        .slice
        .unwrap();
    let refs = slice.references.short_term;
    assert_eq!((refs[0].delta, refs[0].used), (-1, false));
    assert_eq!((refs[1].delta, refs[1].used), (-2, true));
    assert_eq!(slice.prediction.unwrap().max_merge, 3);
    assert_eq!(slice.qp, 24);
}

#[test]
fn bidirectional_weights_list_changes_and_filter_overrides() {
    let seq = sequence()
        .ue(1)
        .ue(1)
        .ue(1)
        .ue(0)
        .bits("1")
        .ue(0)
        .bits("1")
        .bits("0 1 0 0 0");
    let picture = Put::default()
        .ue(0)
        .ue(0)
        .bits("0 1 000 0 1")
        .ue(0)
        .ue(0)
        .se(3)
        .bits("0 0 0")
        .se(-3)
        .se(7)
        .bits("1 0 1 0 0 0 1 1 1 1 0 1")
        .ue(0)
        .bits("0 0");
    let sets = parameters(seq, picture);

    // Two references in each list. Reverse the first list, choose the
    // second entry in list 1 for temporal motion vector prediction.
    let data = Put::default()
        .bits("1")
        .ue(0)
        .ue(0)
        .bits("0")
        .u(8, 1)
        .bits("1 1")
        .bits("1")
        .ue(1)
        .ue(1)
        .bits("1 10 0 1 1 0")
        .ue(1)
        .ue(2)
        .se(-1)
        .bits("10 01")
        .se(-1)
        .se(8)
        .se(2)
        .se(3)
        .se(-2)
        .se(11)
        .bits("01 00")
        .se(-5)
        .se(-128)
        .ue(1)
        .se(-4)
        .se(1)
        .se(-1)
        .bits("1 0")
        .se(-2)
        .se(5)
        .bits("0");
    let bytes = segment(data, 1);
    let slice = sets
        .slice(&Unit::new(&bytes).unwrap())
        .unwrap()
        .slice
        .unwrap();
    assert!(!slice.output && slice.temporal_mvp);
    assert_eq!(slice.references.short_term_index, Some(0));
    assert_eq!((slice.qp, slice.chroma_qp), (25, [-2, 6]));
    assert_eq!(slice.deblocking_div2, Some([-2, 5]));
    assert!(!slice.filter_across_slices);
    let pred = slice.prediction.unwrap();
    assert_eq!(pred.active, [2, 2]);
    assert_eq!(pred.modification, [vec![1, 0], vec![]]);
    assert!(pred.zero_mvd_l1 && pred.swap_init);
    assert_eq!(pred.collocated, Some((1, 1)));
    let weights = pred.weights.unwrap();
    assert_eq!(weights.denominators, [2, 1]);
    let l0 = &weights.lists[0];
    assert_eq!(
        l0[0].map(|w| (w.factor, w.offset)),
        [(3, 8), (2, 0), (2, 0)]
    );
    assert_eq!(
        l0[1].map(|w| (w.factor, w.offset)),
        [(4, 0), (4, -125), (0, 127)]
    );
    let y = weights.lists[1][1][0];
    assert_eq!((y.factor, y.offset), (-1, -128));
}

#[test]
fn sixteen_bit_offsets_use_the_signalled_precision() {
    let seq = Put::default()
        .bits("0000 000 1")
        .profile()
        .ue(0)
        .ue(1)
        .ue(64)
        .ue(32)
        .bits("0")
        .ue(8)
        .ue(8)
        .ue(4)
        .bits("0")
        .ue(7)
        .ue(1)
        .ue(0)
        .ue(0)
        .ue(1)
        .ue(0)
        .ue(2)
        .ue(0)
        .ue(0)
        .bits("0 0 0 0")
        .ue(0)
        .bits("0 0 0 0 1")
        .u(8, 128)
        .bits("000000100");
    let picture = tools().bits("0 1 0 0 0 0 0 0 0 0").ue(0).bits("0 0");
    let sets = parameters(seq, picture);
    let data = Put::default()
        .bits("1")
        .ue(0)
        .ue(1)
        .u(8, 1)
        .bits("0")
        .ue(1)
        .ue(0)
        .ue(0)
        .bits("1 0")
        .ue(0)
        .se(0)
        .bits("1 1")
        .se(-128);
    let body = data
        .clone()
        .se(-32_768)
        .se(127)
        .se(131_071)
        .se(-128)
        .se(-131_072)
        .ue(0)
        .se(-74);
    let bytes = segment(body, 1);
    let slice = sets
        .slice(&Unit::new(&bytes).unwrap())
        .unwrap()
        .slice
        .unwrap();
    assert_eq!(slice.qp, -48);
    let weights = slice.prediction.unwrap().weights.unwrap();
    assert_eq!(
        weights.lists[0][0].map(|w| (w.factor, w.offset)),
        [(-127, -32768), (128, -32768), (-127, 32767)]
    );
    assert_eq!(
        reject(&sets, &segment(data.se(-32_769), 1)),
        Error::Value("prediction offset")
    );
}

#[test]
fn the_temporal_id_and_extensions_are_checked_before_reading_the_body() {
    let mut sets = simple();
    let mut picture = Put::picture(0, 0).finish(34);
    picture[1] = 2;
    sets.add(&Unit::new(&picture).unwrap()).unwrap();
    let bytes = segment(idr(), 20);
    assert_eq!(reject(&sets, &bytes), Error::Value("TemporalId"));

    let seq = sequence().ue(0).bits("0 0 0 0 1").u(8, 16);
    let sets = parameters(seq, Put::picture(0, 0));
    assert_eq!(reject(&sets, &bytes), Error::Extension("screen content"));
    let mut layered = bytes;
    layered[1] = 9;
    assert_eq!(reject(&sets, &layered), Error::Layer(1));
}

#[test]
fn malformed_slice_fields_do_not_consume_data_or_padding() {
    let sets = simple();
    let no_refs = Put::default()
        .bits("1")
        .ue(0)
        .ue(1)
        .u(8, 1)
        .bits("0")
        .ue(0)
        .ue(0);
    assert_eq!(
        reject(&sets, &segment(no_refs, 1)),
        Error::Value("NumPicTotalCurr")
    );
    let empty = Put::default().bits("1").ue(0).ue(1).u(8, 1).bits("1");
    assert_eq!(
        reject(&sets, &segment(empty, 1)),
        Error::Value("short_term_ref_pic_set_idx")
    );
    for data in [
        Put::default().bits("1 0").ue(0).ue(1),
        Put::default().bits("1 0").ue(0).ue(2).se(26),
        Put::default().bits("1 0").ue(0).ue(2).se(-27),
        Put::default().bits("0 0").ue(0).u(3, 0),
    ] {
        assert!(matches!(reject(&sets, &segment(data, 19)), Error::Value(_)));
    }
    assert!(
        sets.slice(&Unit::new(&idr().aligned().finish(19)).unwrap())
            .is_err()
    );
    let mut padded = segment(idr(), 19);
    padded.extend([0, 0, 3, 0, 0, 3]);
    assert!(sets.slice(&Unit::new(&padded).unwrap()).is_ok());

    let sets = tiled();
    for data in [
        idr().ue(4),
        idr().ue(1).ue(32),
        idr().ue(1).ue(31).u(32, u32::MAX).ue(0),
        idr().ue(1).ue(0).u(1, 1).ue(0),
        idr().ue(0).ue(257),
    ] {
        assert!(matches!(reject(&sets, &segment(data, 19)), Error::Value(_)));
    }
    let at_escape = idr()
        .ue(1)
        .ue(0)
        .bits("1")
        .ue(0)
        .aligned()
        .data(&[0, 0, 1, 0x55])
        .finish(19);
    assert_eq!(
        reject(&sets, &at_escape),
        Error::Value("entry_point_offset_minus1")
    );
}

#[test]
fn entry_counts_depend_on_the_starting_tile_and_row() {
    let dependent = |address| {
        Put::default()
            .bits("0")
            .ue(0)
            .bits("1")
            .u(3, address)
            .ue(1)
            .ue(0)
            .bits("0")
    };
    let sets = tiled();

    // Starting inside the first tile or at the final tile leaves no transition.
    for at in [1, 6] {
        let bytes = segment(dependent(at).ue(0), 1);
        assert_eq!(
            reject(&sets, &bytes),
            Error::Value("num_entry_point_offsets")
        );
    }
    let p = tools().bits("0 0 0 0 0 1 0 0 0 0").ue(0).bits("0 0");
    let wave = parameters(Put::sequence(0, 64, 32, 8), p);
    assert_eq!(
        reject(&wave, &segment(dependent(1), 1)),
        Error::Value("num_entry_point_offsets")
    );
    let row = segment(idr().ue(1).ue(0).bits("0"), 19);
    assert_eq!(
        wave.slice(&Unit::new(&row).unwrap())
            .unwrap()
            .entries()
            .len(),
        2
    );
}

#[test]
fn a_wavefront_segment_cannot_span_a_tile_and_a_half() {
    let p = tools()
        .bits("0 0 0 0 1 1")
        .ue(1)
        .ue(0)
        .bits("1 0 0 0 0 0")
        .ue(0)
        .bits("0 0");
    let sets = parameters(Put::sequence(0, 64, 32, 8), p);
    for offsets in 1..=3 {
        let bytes = idr()
            .ue(offsets)
            .ue(0)
            .u(offsets, 0)
            .aligned()
            .data(&[1, 2, 3, 4])
            .finish(19);
        let result = sets.slice(&Unit::new(&bytes).unwrap());
        if offsets == 2 {
            assert_eq!(result.unwrap_err(), Error::Value("num_entry_point_offsets"));
        } else {
            assert!(result.is_ok());
        }
    }
}

#[test]
fn positive_temporal_ids_obey_nesting() {
    let prefix = Put::default().bits("0000 001 1").profile().u(16, 0);
    let video = Put::default()
        .bits("0000 1 1 000000 001 1")
        .u(16, 0xffff)
        .profile()
        .u(16, 0)
        .bits("0")
        .ue(3)
        .ue(1)
        .ue(0)
        .u(6, 0)
        .ue(0)
        .bits("0 0");
    let seq = prefix
        .ue(0)
        .ue(1)
        .ue(32)
        .ue(32)
        .bits("0")
        .ue(0)
        .ue(0)
        .ue(4)
        .bits("0")
        .ue(3)
        .ue(1)
        .ue(0)
        .ue(0)
        .ue(1)
        .ue(0)
        .ue(2)
        .ue(0)
        .ue(0)
        .bits("0 0 0 0")
        .ue(0)
        .bits("0 0 0 0 0");
    let mut sets = parameters(seq, Put::picture(0, 0));
    sets.add(&Unit::new(&video.finish(32)).unwrap()).unwrap();
    let data = Put::default()
        .bits("1")
        .ue(0)
        .ue(2)
        .u(8, 2)
        .bits("0")
        .ue(0)
        .ue(0)
        .se(0);
    for number in 0..=9 {
        let mut bytes = segment(data.clone(), number);
        bytes[1] = 2;
        let result = sets.slice(&Unit::new(&bytes).unwrap());
        if matches!(number, 2 | 3 | 6..=9) {
            assert!(result.is_ok());
        } else {
            assert_eq!(result.unwrap_err(), Error::Value("TemporalId"));
        }
    }
}

#[test]
fn references_must_select_distinct_pictures() {
    let seq = sequence().ue(0).bits("1").ue(0).bits("0 0 0 0");
    let sets = parameters(seq, Put::picture(0, 0));
    let prefix = Put::default()
        .bits("1")
        .ue(0)
        .ue(1)
        .u(8, 2)
        .bits("0")
        .ue(1)
        .ue(0)
        .ue(0)
        .bits("1")
        .ue(1)
        .u(8, 1)
        .bits("1");
    let tail = |data: Put| segment(data.bits("0").ue(0).se(0), 1);
    for data in [prefix.clone().bits("0"), prefix.clone().bits("1").ue(0)] {
        assert_eq!(
            reject(&sets, &tail(data)),
            Error::Value("duplicate reference picture")
        );
    }
    let other = tail(prefix.bits("1").ue(1));
    assert!(sets.slice(&Unit::new(&other).unwrap()).is_ok());
    let two = Put::default()
        .bits("1")
        .ue(0)
        .ue(1)
        .u(8, 2)
        .bits("0")
        .ue(0)
        .ue(0)
        .ue(2)
        .u(8, 7)
        .bits("1 0")
        .u(8, 7)
        .bits("0 0");
    assert_eq!(
        reject(&sets, &tail(two)),
        Error::Value("duplicate reference picture")
    );
}

#[test]
fn the_full_following_poc_can_differ_from_an_implicit_current_reference() {
    let seq = sequence().ue(0).bits("1").ue(0).bits("0 0 0 0");
    let sets = parameters(seq, Put::picture(0, 0));

    // At POC 514, an implicit LtCurr of 1 and an explicit LtFoll
    // value of 257 share low bits. The latter may be absent from the
    // buffer. The header alone cannot establish a duplicate.
    for reversed in [false, true] {
        let prefix = Put::default()
            .bits("1")
            .ue(0)
            .ue(1)
            .u(8, 2)
            .bits("0")
            .ue(0)
            .ue(0)
            .ue(2);
        let data = if reversed {
            prefix.u(8, 1).bits("0 1").ue(1).u(8, 1).bits("1 0")
        } else {
            prefix.u(8, 1).bits("1 0").u(8, 1).bits("0 1").ue(1)
        };
        let bytes = segment(data.bits("0").ue(0).se(0), 1);
        assert!(sets.slice(&Unit::new(&bytes).unwrap()).is_ok());
    }
}

#[test]
fn absent_chroma_delta_inherits_luma_denominator() {
    let seq = Put::default()
        .bits("0000 000 1")
        .profile()
        .ue(0)
        .ue(0)
        .ue(64)
        .ue(32)
        .bits("0")
        .ue(0)
        .ue(0)
        .ue(4)
        .bits("0")
        .ue(7)
        .ue(1)
        .ue(0)
        .ue(0)
        .ue(1)
        .ue(0)
        .ue(2)
        .ue(0)
        .ue(0)
        .bits("0 0 0 0")
        .ue(0)
        .bits("0 0 0 0 0");
    let picture = tools().bits("0 1 0 0 0 0 0 0 0 0").ue(0).bits("0 0");
    let sets = parameters(seq, picture);
    let data = Put::default()
        .bits("1")
        .ue(0)
        .ue(1)
        .u(8, 1)
        .bits("0")
        .ue(1)
        .ue(0)
        .ue(0)
        .bits("1 0")
        .ue(4)
        .bits("0")
        .ue(0)
        .se(0);
    let bytes = segment(data, 1);
    let slice = sets
        .slice(&Unit::new(&bytes).unwrap())
        .unwrap()
        .slice
        .unwrap();
    let weights = slice.prediction.unwrap().weights.unwrap();
    assert_eq!(weights.denominators, [4, 4]);
    assert_eq!(weights.lists[0][0].map(|w| w.factor), [16, 16, 16]);
}

proptest! {
    #[test]
    fn any_accepted_entries_partition_the_payload_after_the_header(
        body in prop::collection::vec(any::<u8>(),0..200),
        number in prop::sample::select(vec![1u8,19,21]),
    ) {
        let sets=tiled();
        let bytes=Put::default().bits("1").data(&body).finish(number);
        let unit=Unit::new(&bytes).unwrap();
        if let Ok(segment)=sets.slice(&unit){
            let entries=segment.entries();
            prop_assert!((1..=4).contains(&entries.len()));
            let rebuilt=segment.subsets().flatten().copied().collect::<Vec<_>>();
            prop_assert_eq!(rebuilt.as_slice(),&segment.payload()[entries[0].unescaped..]);
            for entry in entries {
                prop_assert_eq!(bytes[entry.stored],segment.payload()[entry.unescaped]);
            }
        }
    }
}
