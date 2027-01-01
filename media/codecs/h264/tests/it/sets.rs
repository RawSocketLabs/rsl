//! Parameter sets.

use std::sync::Arc;

use media_h264::{
    Entropy, Error, Feature, Interlacing, Mix, Order, PictureSet, Scaling, SequenceSet, Sets, Unit,
};
use media_picture::{Color, Edges, Layout, Range, Siting};

use crate::put::Put;

/// Reads one sequence parameter set.
fn sequence(put: &Put) -> Result<SequenceSet, Error> {
    let bytes = put.unit();
    let mut sets = Sets::new();
    sets.add(&Unit::new(&bytes)?)?;
    let set = sets.sequences().next();
    Ok(set.unwrap().clone())
}

/// Reads a picture parameter set for a sequence, with the first slice that needs it.
fn picture(sequence: &Put, picture: &Put) -> Result<PictureSet, Error> {
    let mut sets = Sets::new();
    sets.add(&Unit::new(&sequence.unit())?)?;
    sets.add(&Unit::new(&picture.unit())?)?;
    sets.slice(&Unit::new(&idr_slice().unit())?)
        .map(|slice| slice.picture.as_ref().clone())
}

/// The header of an I slice, if the number of a frame has 4 bits. All that follows is 0, or a flag that is set.
fn idr_slice() -> Put {
    Put::new(0x65)
        .ue([0, 2, 0])
        .bits("0000")
        .bits(&"1".repeat(20))
}

/// The start of a set for the Main profile, up to `log2_max_frame_num_minus4`.
fn main() -> Put {
    Put::new(0x67).u(8, 77).u(8, 0x40).u(8, 41).ue([0, 0])
}

/// The rest from `pic_order_cnt_type` on: 4 by 3 macroblocks, whole frames, and nothing else.
fn rest(put: Put) -> Put {
    // The kind of order, 2 frames that others need, no gaps, the size, only frames, coarse, no cropping, no usability.
    put.ue([2, 2]).bits("0").ue([3, 2]).bits("1 1 0 0")
}

/// The start of one for the High 4:4:4 Predictive profile, up to `chroma_format_idc`.
fn high(format: u32) -> Put {
    Put::new(0x67).u(8, 244).u(8, 0).u(8, 41).ue([0, format])
}

#[test]
fn a_sequence_set_of_the_main_profile_has_4_2_0_with_8_bits() {
    let set = sequence(&rest(main())).unwrap();
    assert_eq!((set.id, set.profile), (0, 77));
    assert_eq!((set.constraints, set.level), (0x40, 41));
    assert_eq!(set.layout, Layout::Yuv420);
    assert_eq!((set.luma_bits, set.chroma_bits), (8, 8));
    assert!(!set.has_separate_planes && !set.has_lossless && !set.has_gaps);
    assert_eq!(set.scaling, None);
    assert_eq!((set.frame_num_bits, set.references), (4, 2));
    assert_eq!(set.order, Order::AsStored);
    assert_eq!((set.width, set.height), (4, 3));
    assert_eq!(set.interlacing, Interlacing::None);
    assert!(set.has_coarse_direct);
    assert_eq!(set.hidden, Edges::default());
    assert_eq!(set.usability, None);

    let format = set.format();
    assert_eq!((format.width, format.height), (64, 48));
    assert_eq!(format.siting, Siting::Left);
    assert_eq!(format.color.range, Range::Limited);
    assert_eq!(format.color.primaries, Color::UNSPECIFIED);
}

#[test]
fn only_the_high_profiles_say_how_samples_are_stored() {
    for profile in 0..=255 {
        let start = Put::new(0x67).u(8, profile).u(8, 0).u(8, 41).ue([0]);
        // Gray, 9 and 10 bits, and all else as usual.
        let more = start.clone().ue([0, 1, 2]).bits("0 0").ue([0]);
        // Section 7.3.2.1.1.
        let has_more = [44, 83, 86, 100, 110, 118, 122, 128, 134, 135, 138, 139, 244];
        let put = if has_more.contains(&profile) {
            more
        } else {
            start.ue([0])
        };
        let set = sequence(&rest(put)).unwrap();
        let expected = if has_more.contains(&profile) {
            (Layout::Gray, 9, 10)
        } else {
            (Layout::Yuv420, 8, 8)
        };
        let said = (set.layout, set.luma_bits, set.chroma_bits);
        assert_eq!((said, set.width), (expected, 4), "{profile}");
    }
}

#[test]
fn frames_can_be_expected_in_long_cycles() {
    let cycle: Vec<i32> = (0..255).map(|number| number * 3 - 300).collect();
    let put = main().ue([1]).bits("1").se([0, 0]).ue([255]);
    let put = put.se(cycle.iter().copied());
    let put = put.ue([2]).bits("0").ue([3, 2]).bits("1 1 0 0");
    let order = Order::Expected {
        is_exact: true,
        for_unneeded: 0,
        for_bottom: 0,
        cycle,
    };
    assert_eq!(sequence(&put).unwrap().order, order);
    let error = Err(Error::Value("num_ref_frames_in_pic_order_cnt_cycle"));
    let put = main().ue([1]).bits("1").se([0, 0]).ue([256]);
    assert_eq!(sequence(&put.bits(&"1".repeat(999))), error);
}

#[test]
fn an_interlaced_sequence_counts_rows_of_fields() {
    let put = Put::new(0x67).u(8, 66).u(8, 0xC0).u(8, 30);
    let put = put
        .ue([31, 12, 1])
        .bits("0")
        .se([-2, 3])
        .ue([3])
        .se([1, -7, i32::MAX])
        .ue([16])
        // Gaps, and 6 by 5 rows of a field, for macroblocks of both kinds.
        .bits("1")
        .ue([5, 4])
        .bits("0 1 1 1")
        .ue([1, 2, 3, 4])
        .bits("0");
    let set = sequence(&put).unwrap();
    assert_eq!((set.id, set.frame_num_bits, set.references), (31, 16, 16));
    let order = Order::Expected {
        is_exact: false,
        for_unneeded: -2,
        for_bottom: 3,
        cycle: vec![1, -7, i32::MAX],
    };
    assert_eq!(set.order, order);
    assert!(set.has_gaps);
    assert_eq!((set.width, set.height), (6, 10));
    assert_eq!(set.interlacing, Interlacing::Macroblocks);
    // Steps of 2 samples both ways in 4:2:0, and of twice as many rows as each field has.
    let hidden = Edges {
        left: 2,
        right: 4,
        top: 12,
        bottom: 16,
    };
    assert_eq!(set.hidden, hidden);
    let format = set.format();
    assert_eq!((format.width, format.height), (96 - 6, 160 - 28));

    let put = main().ue([0, 12, 2]).bits("0").ue([5, 4]);
    let set = sequence(&put.clone().bits("0 0 1 0 0")).unwrap();
    assert_eq!(set.interlacing, Interlacing::Pictures);
    assert_eq!(set.order, Order::Stored { bits: 16 });
    let error = Err(Error::Value("direct_8x8_inference_flag"));
    assert_eq!(sequence(&put.bits("0 0 0 0 0")), error);
}

#[test]
fn the_high_profiles_say_how_samples_are_stored() {
    // Two planes of color with 10 and 9 bits, lossless.
    let put = high(2).ue([2, 1]).bits("1 0").ue([0]);
    let set = sequence(&rest(put)).unwrap();
    assert_eq!(set.layout, Layout::Yuv422);
    assert_eq!((set.luma_bits, set.chroma_bits), (10, 9));
    assert!(set.has_lossless);
    let format = set.format();
    assert_eq!((format.luma_bits, format.chroma_bits), (10, 9));
    assert_eq!(format.siting, Siting::TopLeft);

    // Three planes one after the other all have the depth of the first.
    let put = high(3).bits("1").ue([6, 0]).bits("0 0").ue([0]);
    let set = sequence(&rest(put)).unwrap();
    assert!(set.has_separate_planes);
    let format = set.format();
    assert_eq!(format.layout, Layout::Yuv444);
    assert_eq!((format.luma_bits, format.chroma_bits), (14, 14));

    let put = high(0).ue([0, 0]).bits("0 0").ue([0]);
    let set = sequence(&rest(put)).unwrap();
    assert_eq!(set.layout, Layout::Gray);
    assert_eq!(set.format().siting, Siting::Unspecified);

    // Hiding one column and one row is possible where all planes have them.
    let put = high(3).bits("0").ue([0, 0]).bits("0 0").ue([0]);
    let put = put.ue([2, 2]).bits("0").ue([3, 2]).bits("1 1 1");
    let set = sequence(&put.ue([1, 0, 0, 1]).bits("0")).unwrap();
    assert_eq!((set.hidden.left, set.hidden.bottom), (1, 1));
}

/// Table 7-3, without references and with them.
const FOURS: [[u8; 16]; 2] = [
    [
        6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42,
    ],
    [
        10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34,
    ],
];

/// Table 7-4, without references and with them.
const EIGHTS: [[u8; 64]; 2] = [
    [
        6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, //
        23, 23, 23, 23, 23, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, //
        27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31, //
        31, 33, 33, 33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
    ],
    [
        9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, //
        21, 21, 21, 21, 21, 22, 22, 22, 22, 22, 22, 22, 24, 24, 24, 24, //
        24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27, //
        27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
    ],
];

/// Lists that are there, each with one number only, which is put down as how it differs from 8.
fn flat_lists(put: Put, numbers: impl IntoIterator<Item = i32>) -> Put {
    let list = |put: Put, number: i32| {
        put.bits("1")
            .se([number - 8])
            .se((number > 0).then_some(-number))
    };
    numbers.into_iter().fold(put, list)
}

#[test]
fn pictures_in_4_4_4_have_six_lists_of_each_size() {
    let start = high(3).bits("0").ue([0, 0]).bits("0");
    // All twelve are there.
    let all = flat_lists(start.clone().bits("1"), 21..33);
    let all = rest(all.ue([0]));
    let scaling = sequence(&all).unwrap().scaling.unwrap();
    assert_eq!(scaling.four, [21, 22, 23, 24, 25, 26].map(|by| [by; 16]));
    assert_eq!(scaling.eight, [27, 28, 29, 30, 31, 32].map(|by| [by; 64]));

    // Without the last four, they are like those of their kind before them.
    let some = flat_lists(start.clone().bits("1 000000"), [27, 28]);
    let some = rest(some.bits("0000").ue([0]));
    let scaling = sequence(&some).unwrap().scaling.unwrap();
    assert_eq!(scaling.eight, [27, 28, 27, 28, 27, 28].map(|by| [by; 64]));
    let some = flat_lists(start.clone().bits("1 000000 0"), [28]);
    let some = flat_lists(some.bits("0"), [30]).bits("00").ue([0]);
    let scaling = sequence(&rest(some)).unwrap().scaling.unwrap();
    let [intra, inter] = EIGHTS;
    let expected = [intra, [28; 64], intra, [30; 64], intra, [30; 64]];
    assert_eq!(scaling.eight, expected);

    // Those of the standard, asked for by name or by saying nothing.
    let none = rest(start.clone().bits("1 000000 000000").ue([0]));
    let named = flat_lists(start.bits("1"), [0; 12]);
    for put in [none, rest(named.ue([0]))] {
        let scaling = sequence(&put).unwrap().scaling.unwrap();
        let four = FOURS.map(|list| [list; 3]);
        assert_eq!(scaling.four, *four.as_flattened());
        assert_eq!(scaling.eight, [intra, inter, intra, inter, intra, inter]);
    }

    // The same for a picture parameter set, whose first ones of each kind are otherwise those of the sequence.
    let put = flat_lists(picture_start().bits("1 1"), 41..53).se([-5]);
    let scaling = picture(&all, &put).unwrap().scaling;
    assert_eq!(scaling.four[5], [46; 16]);
    assert_eq!(scaling.eight, [47, 48, 49, 50, 51, 52].map(|by| [by; 64]));
    let put = flat_lists(picture_start().bits("1 1 000000 0"), [48]);
    let scaling = picture(&all, &put.bits("0000").se([-5])).unwrap().scaling;
    assert_eq!(scaling.four[..4], [[21; 16], [21; 16], [21; 16], [24; 16]]);
    assert_eq!(scaling.eight, [27, 48, 27, 48, 27, 48].map(|by| [by; 64]));
    // Without blocks of 8x8, there are no lists for them.
    let set = picture(&all, &picture_with("0 1 000000")).unwrap();
    assert!(!set.has_eight);
    assert_eq!(set.chroma_offsets, [3, -5]);
}

#[test]
fn missing_scaling_lists_are_filled_in() {
    let start = high(1).ue([0, 0]).bits("0");
    // The first list is there with 9 and then 10s, the second repeats it, the third asks for that of the standard, and
    // the rest is missing. So are the ones of 8x8, but for the second: 200 four times and then 1s.
    let lists = start.clone().bits("1").bits("1").se([1, 1, -10]);
    let lists = lists.bits("0").bits("1").se([-8]).bits("0 0 0");
    let lists = lists.bits("0").bits("1").se([120, 72, 0, 0]);
    let put = rest(lists.se([57, -1]).ue([0]));
    let scaling = sequence(&put).unwrap().scaling.unwrap();
    let mut first = [10; 16];
    first[0] = 9;
    let [intra, inter] = FOURS;
    assert_eq!(scaling.four, [first, first, intra, inter, inter, inter]);
    let eight = scaling.eight[1];
    // 8 + 120 = 128, 200, 200, 200, and 200 + 57 = 1 modulo 256. The one after that is a 0, so that all others are 1.
    assert_eq!(eight[..6], [128, 200, 200, 200, 1, 1]);
    assert_eq!(eight[63], 1);
    // What was missing is that of the standard, table 7-4.
    assert_eq!(scaling.eight[0][..6], [6, 10, 10, 13, 11, 13]);
    assert_eq!(scaling.eight[0][60..], [38, 40, 40, 42][..]);

    // A picture parameter set takes the first of each kind from the sequence instead.
    let sets = picture_with("1 1 000000 00");
    let scaling = picture(&put, &sets).unwrap().scaling;
    assert_eq!(scaling.four, [first, first, first, inter, inter, inter]);
    assert_eq!(scaling.eight[1], eight);

    // Without any for the sequence, they are those of the standard.
    let plain = rest(start.bits("0").ue([0]));
    let sets = picture_with("1 1 000000 00");
    let scaling = picture(&plain, &sets).unwrap().scaling;
    assert_eq!(scaling.four, [intra, intra, intra, inter, inter, inter]);
    assert_eq!(scaling.eight[1][..6], [9, 13, 13, 15, 13, 15]);
    // Without a word about it in either, all frequencies are alike.
    let sets = picture_with("1 0");
    let scaling = picture(&plain, &sets).unwrap().scaling;
    assert_eq!(scaling, Scaling::FLAT);
    // And if only the sequence has some, those.
    let scaling = picture(&put, &sets).unwrap().scaling;
    assert_eq!(scaling.eight[1], eight);
}

/// A picture parameter set, with `more` after what all profiles have. `chroma_qp_index_offset` is 3 and the second one
/// is -5.
fn picture_with(more: &str) -> Put {
    picture_start().bits(more).se([-5])
}

/// What comes before that.
fn picture_start() -> Put {
    let put = Put::new(0x68).ue([0, 0]).bits("0 0").ue([0, 0, 0]);
    put.bits("0 00").se([0, 0, 3]).bits("0 0 0")
}

#[test]
fn a_picture_set_says_how_slices_are_stored() {
    let plain = rest(main());
    let put = Put::new(0x68).ue([0, 0]).bits("1 1").ue([0, 31, 1]);
    let put = put.bits("1 10").se([-26, 25, 12]).bits("1 1 1");
    let set = picture(&plain, &put).unwrap();
    assert_eq!((set.id, set.sequence), (0, 0));
    assert_eq!(set.entropy, Entropy::Cabac);
    assert!(set.has_bottom_order && set.is_weighted);
    assert_eq!(set.references, [32, 2]);
    assert_eq!(set.mix, Mix::ByDistance);
    assert_eq!((set.quantizer, set.chroma_offsets), (0, [12, 12]));
    assert!(set.has_deblocking && set.is_intra_constrained && set.has_redundant);
    assert!(!set.has_eight);
    assert_eq!(set.scaling, Scaling::FLAT);

    assert!(!set.has_extension);
    let set = picture(&plain, &picture_with("1 0")).unwrap();
    assert!(set.has_extension);
    assert_eq!((set.entropy, set.mix), (Entropy::Cavlc, Mix::Even));
    assert!(set.has_eight && !set.has_deblocking && !set.is_intra_constrained);
    assert_eq!(set.chroma_offsets, [3, -5]);
    let set = picture(&plain, &picture_with("0 0")).unwrap();
    assert!(!set.has_eight);

    // With 10 bits, the finest quantizer is -12.
    let deep = rest(high(1).ue([2, 2]).bits("0 0").ue([0]));
    let with = |quantizer| {
        let put = Put::new(0x68).ue([0, 0]).bits("0 0").ue([0, 0, 0]);
        put.bits("0 00").se([quantizer, 0, 0]).bits("0 0 0")
    };
    assert_eq!(picture(&deep, &with(-38)).unwrap().quantizer, -12);
    let error = Err(Error::Value("pic_init_qp_minus26"));
    assert_eq!(picture(&deep, &with(-39)), error);
    assert_eq!(picture(&plain, &with(-27)), error);
    assert_eq!(picture(&plain, &with(26)), error);
}

/// A sequence parameter set up to where the usability information starts: 4 by 3 macroblocks, and 2 frames that others
/// need.
fn usable() -> Put {
    main().ue([2, 2]).bits("0").ue([3, 2]).bits("1 1 0 1")
}

/// How fast the data comes, which nothing depends on (`hrd_parameters`).
fn rate(put: Put) -> Put {
    let put = put.ue([1]).u(8, 0x25).ue([9, 8]).bits("0");
    put.ue([7, 6]).bits("1").u(20, 5)
}

#[test]
fn usability_says_what_a_player_should_know() {
    let put = usable().bits("1").u(8, 255).u(16, 40).u(16, 33).bits("1 1");
    // PAL, full range, BT.709 and so on, and where the samples of color are in both fields.
    let put = put
        .bits("1 001 1 1")
        .u(8, 1)
        .u(8, 2)
        .u(8, 3)
        .bits("1")
        .ue([2, 5]);
    let put = put.bits("1").u(32, 1001).u(32, u32::MAX).bits("1");
    let put = rate(rate(put.bits("1")).bits("1")).bits("0 1");
    let whole = put.bits("1 1").ue([16, 0, 1, 2, 3, 4]);
    let set = sequence(&whole).unwrap();
    let usability = set.usability.clone().unwrap();
    assert_eq!(usability.aspect, Some((40, 33)));
    assert_eq!(usability.can_overscan, Some(true));
    let mut color = Color::UNKNOWN;
    (color.primaries, color.transfer, color.matrix) = (1, 2, 3);
    color.range = Range::Full;
    assert_eq!(usability.color, color);
    assert_eq!(usability.siting, Siting::TopLeft);
    let timing = usability.timing.unwrap();
    assert_eq!((timing.units, timing.scale), (1001, u32::MAX));
    assert!(timing.is_fixed);
    assert_eq!(usability.low_delay_hrd, Some(false));
    let buffering = usability.buffering.unwrap();
    assert_eq!((buffering.reordered, buffering.held), (3, 4));
    let format = set.format();
    assert_eq!((format.color, format.siting), (color, Siting::TopLeft));

    // Nothing but the start.
    let set = sequence(&usable().bits("0 0 0 0 0 0 0 0 0")).unwrap();
    let usability = set.usability.unwrap();
    assert_eq!((usability.aspect, usability.can_overscan), (None, None));
    assert_eq!(usability.color.range, Range::Limited);
    assert_eq!(usability.siting, Siting::Left);
    assert_eq!((usability.timing, usability.buffering), (None, None));
    assert_eq!(usability.low_delay_hrd, None);

    // One of the two rates is enough for the flag about delays.
    for (first, second) in [("1", "0"), ("0", "1")] {
        let mut put = usable().bits("0 0 0 0 0");
        for has_rate in [first, second] {
            put = put.bits(has_rate);
            if has_rate == "1" {
                put = rate(put);
            }
        }
        let put = put.bits("1 0 1 1").ue([0, 0, 0, 0, 1, 2]);
        let usability = sequence(&put).unwrap().usability.unwrap();
        assert_eq!(usability.low_delay_hrd, Some(true));
        let buffering = usability.buffering.unwrap();
        assert_eq!((buffering.reordered, buffering.held), (1, 2));
    }

    let more = usable().bits("0 0 0 0 0 0 0 0 1 1").ue([0, 0, 0, 0]);
    // It has 2 frames that others need, so that 1 would not be enough.
    let set = sequence(&more.clone().ue([1, 1])).unwrap();
    let buffering = set.usability.unwrap().buffering.unwrap();
    assert_eq!((buffering.reordered, buffering.held), (1, 2));
    let error = Err(Error::Value("max_num_reorder_frames"));
    assert_eq!(sequence(&more.clone().ue([5, 4])), error);
    let error = Err(Error::Value("max_dec_frame_buffering"));
    assert_eq!(sequence(&more.ue([5, 17])), error);
}

#[test]
fn a_player_knows_where_the_samples_of_color_are() {
    // Figure E-1.
    for (number, siting) in [
        Siting::Left,
        Siting::Center,
        Siting::TopLeft,
        Siting::Top,
        Siting::BottomLeft,
        Siting::Bottom,
    ]
    .into_iter()
    .enumerate()
    {
        let put = usable().bits("0 0 0 1").ue([number.try_into().unwrap(), 0]);
        let usability = sequence(&put.bits("0 0 0 0 0")).unwrap().usability;
        assert_eq!(usability.unwrap().siting, siting);
    }
    let put = usable().bits("0 0 0 1").ue([6, 0]).bits("0 0 0 0 0");
    let error = Err(Error::Value("chroma_sample_loc_type"));
    assert_eq!(sequence(&put), error);
}

#[test]
fn samples_have_the_shapes_of_table_e_1() {
    // 0 and what it does not have say nothing, nor do 0 units of time.
    let aspects = [
        (1, 1),
        (12, 11),
        (10, 11),
        (16, 11),
        (40, 33),
        (24, 11),
        (20, 11),
        (32, 11),
        (80, 33),
        (18, 11),
        (15, 11),
        (64, 33),
        (160, 99),
        (4, 3),
        (3, 2),
        (2, 1),
    ];
    let aspects = (1..).zip(aspects.map(Some));
    for (aspect, expected) in aspects.chain([(0, None), (17, None), (254, None)]) {
        let put = usable().bits("1").u(8, aspect).bits("0 0 0");
        let put = put.bits("1").u(32, 0).u(32, 50).bits("0 0 0 0 0");
        let usability = sequence(&put).unwrap().usability.unwrap();
        assert_eq!((usability.aspect, usability.timing), (expected, None));
    }
}

#[test]
fn a_sequence_set_with_forbidden_numbers_is_refused() {
    let first = || Put::new(0x67).u(8, 77).u(8, 0).u(8, 41);
    for (name, put) in [
        ("seq_parameter_set_id", first().ue([32, 0])),
        ("log2_max_frame_num_minus4", first().ue([0, 13])),
        ("pic_order_cnt_type", main().ue([3])),
        ("log2_max_pic_order_cnt_lsb_minus4", main().ue([0, 13])),
        ("max_num_ref_frames", main().ue([2, 17])),
        ("chroma_format_idc", high(4)),
        ("bit_depth_luma_minus8", high(1).ue([7])),
        ("bit_depth_chroma_minus8", high(1).ue([0, 7])),
        ("delta_scale", high(1).ue([0, 0]).bits("0 1 1").se([128])),
        ("delta_scale", high(1).ue([0, 0]).bits("0 1 1").se([-129])),
    ] {
        // Enough that nothing ends too early.
        let put = put.bits(&"1".repeat(99));
        assert_eq!(sequence(&put), Err(Error::Value(name)), "{name}");
    }

    // All 64 columns are hidden, or more than there are, or so many that they don't fit.
    let start = main().ue([2, 2]).bits("0").ue([3, 2]).bits("1 1 1");
    let error = Err(Error::Value("frame_crop_offsets"));
    for sides in [
        [16, 16, 0, 0],
        [33, 0, 0, 0],
        [0, 0, 24, 0],
        [0, 1 << 31, 0, 0],
    ] {
        let put = start.clone().ue(sides).bits("0");
        assert_eq!(sequence(&put), error, "{sides:?}");
    }
    assert!(sequence(&start.ue([16, 15, 0, 23]).bits("0")).is_ok());

    let sized = |width, height| {
        let put = main().ue([2, 2]).bits("0").ue([width - 1, height - 1]);
        sequence(&put.bits("1 1 0 0")).map(|set| (set.width, set.height))
    };
    // Level 6.2 has 139,264 macroblocks and rows of up to 1055.
    for size in [(512, 272), (1055, 132), (132, 1055)] {
        assert_eq!(sized(size.0, size.1), Ok(size));
    }
    for size in [(512, 273), (1056, 1), (1, 1056), (u32::MAX, u32::MAX)] {
        assert_eq!(sized(size.0, size.1), Err(Error::TooLarge(size.0, size.1)));
    }

    // As many frames as fit at that level, but never more than 16: 696,320 macroblocks are 5 of the largest ones, or 16
    // of 43,520.
    let held = |references: u32, (width, height): (u32, u32)| {
        let put = main().ue([2, references]).bits("0");
        sequence(&put.ue([width - 1, height - 1]).bits("1 1 0 0")).map(|set| set.references)
    };
    let error = Err(Error::Value("max_num_ref_frames"));
    for (size, most) in [
        ((512, 272), 5),
        ((256, 170), 16),
        ((256, 171), 15),
        ((1, 1), 16),
    ] {
        assert_eq!(held(most, size), Ok(most.to_le_bytes()[0]), "{size:?}");
        assert_eq!(held(most + 1, size), error, "{size:?}");
    }

    let whole = rest(main());
    assert_eq!(sequence(&whole.clone().bits("0")), Err(Error::Extra));
    let mut bytes = whole.unit();
    // The zeros after the end are no part of it.
    bytes.extend([0, 0]);
    let mut sets = Sets::new();
    assert_eq!(sets.add(&Unit::new(&bytes).unwrap()), Ok(()));
    for len in 1..bytes.len() - 2 {
        let error = sets.add(&Unit::new(&bytes[..len]).unwrap());
        assert_eq!(error, Err(Error::Short), "{len}");
    }
}

#[test]
fn a_picture_set_with_forbidden_numbers_is_refused() {
    let plain = rest(main());
    let start = || Put::new(0x68).ue([0, 0]).bits("0 0");
    let middle = || start().ue([0, 0, 0]);
    for (name, put) in [
        ("pic_parameter_set_id", Put::new(0x68).ue([256])),
        ("seq_parameter_set_id", Put::new(0x68).ue([0, 32])),
        ("num_slice_groups_minus1", start().ue([8])),
        ("num_ref_idx_l0_default_active_minus1", start().ue([0, 32])),
        (
            "num_ref_idx_l1_default_active_minus1",
            start().ue([0, 0, 32]),
        ),
        ("weighted_bipred_idc", middle().bits("0 11")),
        ("pic_init_qs_minus26", middle().bits("0 00").se([0, 26])),
        (
            "chroma_qp_index_offset",
            middle().bits("0 00").se([0, 0, 13]),
        ),
        (
            "second_chroma_qp_index_offset",
            middle()
                .bits("0 00")
                .se([0, 0, 0])
                .bits("000 0 0")
                .se([-13]),
        ),
    ] {
        let put = put.bits(&"1".repeat(99));
        assert_eq!(picture(&plain, &put), Err(Error::Value(name)), "{name}");
    }
    let groups = start().ue([1]).bits(&"1".repeat(99));
    let error = Error::Unsupported(Feature::SliceGroups);
    assert_eq!(picture(&plain, &groups), Err(error));
    let extra = picture_with("0 0").bits("1");
    assert_eq!(picture(&plain, &extra), Err(Error::Extra));
}

#[test]
fn checking_a_complete_configuration_includes_unused_picture_sets() {
    let mut sets = Sets::new();
    let add = |sets: &mut Sets, put: Put| sets.add(&Unit::new(&put.unit()).unwrap()).unwrap();
    assert_eq!(sets.check_pictures(), Ok(0));
    add(&mut sets, picture_start());
    assert_eq!(sets.check_pictures(), Err(Error::NoSequence(0)));
    add(&mut sets, rest(main()));
    assert_eq!(sets.check_pictures(), Ok(1));
    add(&mut sets, picture_start());
    assert_eq!(sets.check_pictures(), Ok(1));

    // PPS 1 has only its identifiers. Reading slice 0 never requests it.
    add(&mut sets, Put::new(0x68).ue([1, 0]));
    let slice = idr_slice().unit();
    let slice = Unit::new(&slice).unwrap();
    let first = sets.slice(&slice).unwrap();
    assert_eq!(sets.check_pictures(), Err(Error::Short));
    assert_eq!(sets.check_pictures(), Err(Error::Short));
    let second = sets.slice(&slice).unwrap();
    assert!(Arc::ptr_eq(&first.picture, &second.picture));

    let valid = Put::new(0x68).ue([1, 0]).bits("0 0").ue([0, 0, 0]);
    add(&mut sets, valid.bits("0 00").se([0, 0, 3]).bits("0 0 0"));
    assert_eq!(sets.check_pictures(), Ok(2));
}

#[test]
fn inspect_unselected_pictures_in_id_order_even_after_an_error() {
    let mut sets = Sets::new();
    let mut add = |p: Put| sets.add(&Unit::new(&p.unit()).unwrap()).unwrap();
    add(rest(main()));
    let last = Put::new(0x68).ue([2, 0]).bits("1 0").ue([0, 0, 0]);
    add(last.bits("0 00").se([0, 0, 3]).bits("0 0 1"));
    add(Put::new(0x68).ue([1, 0]));
    add(picture_start().bits("0 0").se([3]));

    let mut pictures = sets.pictures();
    assert_eq!(pictures.len(), 3);
    let first = pictures.next().unwrap().unwrap();
    assert_eq!(first.id, 0);
    assert!(first.has_extension && !first.has_eight);
    assert_eq!(first.chroma_offsets, [3, 3]);
    assert_eq!(pictures.next(), Some(Err(Error::Short)));
    let last = pictures.next().unwrap().unwrap();
    assert_eq!(last.id, 2);
    assert_eq!(last.entropy, Entropy::Cabac);
    assert!(last.has_redundant && !last.has_extension);
    assert_eq!(pictures.next(), None);
}

#[test]
fn a_picture_set_is_read_again_if_its_sequence_changes() {
    let mut sets = Sets::new();
    let add = |sets: &mut Sets, put: &Put| sets.add(&Unit::new(&put.unit()).unwrap());
    let slice = idr_slice().unit();
    let slice = Unit::new(&slice).unwrap();

    assert_eq!(sets.slice(&slice), Err(Error::NoPicture(0)));
    // The one for the picture may come first. It says that there are lists of 8x8, two for this one and six for 4:4:4.
    let short = picture_with("1 1 000000 00");
    add(&mut sets, &short).unwrap();
    assert_eq!(sets.slice(&slice), Err(Error::NoSequence(0)));
    let plain = rest(high(1).ue([0, 0]).bits("0 0").ue([0]));
    add(&mut sets, &plain).unwrap();
    assert_eq!(sets.check_pictures(), Ok(1));
    let first = sets.slice(&slice).unwrap();
    assert_eq!(first.picture.chroma_offsets, [3, -5]);

    // The same again changes nothing.
    add(&mut sets, &plain).unwrap();
    add(&mut sets, &short).unwrap();
    let second = sets.slice(&slice).unwrap();
    assert!(Arc::ptr_eq(&first.picture, &second.picture));
    assert!(Arc::ptr_eq(&first.sequence, &second.sequence));

    // One without a number doesn't either.
    let nameless = Put::new(0x67).u(24, 0).ue([32]);
    let error = Err(Error::Value("seq_parameter_set_id"));
    assert_eq!(add(&mut sets, &nameless), error);
    let nameless = Put::new(0x68).ue([256]);
    let error = Err(Error::Value("pic_parameter_set_id"));
    assert_eq!(add(&mut sets, &nameless), error);
    assert_eq!(sets.slice(&slice).unwrap(), first);

    // If another one that has it can't be read, nothing is known of the slices that follow.
    let broken = main().ue([3]).bits(&"1".repeat(99));
    let error = Err(Error::Value("pic_order_cnt_type"));
    assert_eq!(add(&mut sets, &broken), error);
    assert_eq!(sets.slice(&slice), Err(Error::NoSequence(0)));
    let other = Put::new(0x67).u(8, 77).u(8, 0).u(8, 41).ue([1, 13]);
    add(&mut sets, &plain).unwrap();
    assert!(add(&mut sets, &other.bits("1111")).is_err());
    assert_eq!(sets.slice(&slice).unwrap(), first);

    let full = rest(high(3).bits("0").ue([0, 0]).bits("0 0").ue([0]));
    add(&mut sets, &full).unwrap();
    // Now four more flags are read, from what was the second offset. It stays wrong.
    let error = sets.slice(&slice);
    assert!(error.is_err());
    assert_eq!(sets.slice(&slice), error);
    add(&mut sets, &picture_with("1 1 000000 000000")).unwrap();
    let third = sets.slice(&slice).unwrap();
    assert_eq!(third.sequence.layout, Layout::Yuv444);
    assert_eq!(third.picture.chroma_offsets, [3, -5]);

    // No set needs that many bytes, unless it has slice groups. The earlier one is gone either way.
    let rest = "1".repeat(4096 * 8);
    let long = Put::new(0x68).ue([0, 0]).bits("0 0").ue([0]).bits(&rest);
    let size = long.unit().len() - 1;
    assert_eq!(add(&mut sets, &long), Err(Error::Long(size)));
    assert_eq!(sets.slice(&slice), Err(Error::NoPicture(0)));
    let long = Put::new(0x68).ue([0, 0]).bits("0 0").ue([1]).bits(&rest);
    let error = Error::Unsupported(Feature::SliceGroups);
    assert_eq!(add(&mut sets, &long), Err(error));
    // Other units have nothing to keep.
    assert_eq!(add(&mut sets, &Put::new(0x09).bits("111")), Ok(()));
}
