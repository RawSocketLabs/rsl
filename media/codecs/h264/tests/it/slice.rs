//! Headers of slices.

use media_h264::{
    Error, Feature, Mark, Marking, Move, Place, Sets, Slice, SliceKind, Smoothed, Structure, Unit,
};

use crate::put::Put;

/// The parameter sets of a stream with 11 by 18 macroblocks, 4 bits for each number of a frame, and 4 frames that
/// others can need.
struct Stream {
    /// From `pic_order_cnt_type` to its last number.
    order: Put,

    /// `max_num_ref_frames`
    references: u32,

    /// `frame_mbs_only_flag` and, if that is 0, `mb_adaptive_frame_field_flag`.
    interlacing: &'static str,

    /// `entropy_coding_mode_flag` and `bottom_field_pic_order_in_frame_present_flag`.
    entropy: &'static str,

    /// How many pictures each list has.
    lists: [u32; 2],

    /// `weighted_pred_flag` and `weighted_bipred_idc`
    weights: &'static str,

    /// Whether slices say how edges are smoothed, a flag that no slice depends on, and whether they are redundant.
    more: &'static str,
}

impl Stream {
    /// One in which slices say as little as they can.
    fn new() -> Self {
        Self {
            order: Put::new(0).ue([2]),
            references: 4,
            interlacing: "1",
            entropy: "0 0",
            lists: [1, 1],
            weights: "0 00",
            more: "0 0 0",
        }
    }

    fn sets(&self) -> Sets {
        let fields = !self.interlacing.starts_with('1');
        let rows = if fields { 9 } else { 18 };
        let sequence = Put::new(0x67).u(8, 77).u(8, 0).u(8, 41).ue([0, 0]);
        let sequence = sequence.then(&self.order).ue([self.references]).bits("0");
        let sequence = sequence.ue([10, rows - 1]).bits(self.interlacing);
        let sequence = sequence.bits("1 0 0");
        let picture = Put::new(0x68).ue([0, 0]).bits(self.entropy).ue([0]);
        let picture = picture.ue(self.lists.map(|len| len - 1)).bits(self.weights);
        let picture = picture.se([2, 0, 0]).bits(self.more);
        let mut sets = Sets::new();
        for put in [sequence, picture] {
            sets.add(&Unit::new(&put.unit()).unwrap()).unwrap();
        }
        sets
    }

    fn read(&self, slice: &Put) -> Result<Slice, Error> {
        self.sets().slice(&Unit::new(&slice.unit()).unwrap())
    }
}

/// The first number of a slice that is there in each: where it is, its kind, that of its parameter set, and that of its
/// frame.
fn start(first_byte: u8, kind: u32, frame_num: u32) -> Put {
    Put::new(first_byte).ue([0, kind, 0]).u(4, frame_num)
}

/// Numbers of `slice_type`.
const P: u32 = 0;
const B: u32 = 1;
const I: u32 = 2;

#[test]
fn an_idr_slice_says_little() {
    let put = start(0x65, 7, 0).ue([65_535]).bits("0 1").se([-3]);
    // What comes after the header is not looked at.
    let slice = Stream::new().read(&put.bits("1011")).unwrap();
    assert_eq!((slice.kind, slice.importance), (SliceKind::I, 3));
    assert_eq!((slice.first, slice.plane, slice.frame_num), (0, 0, 0));
    assert_eq!(slice.structure, Structure::Frame);
    assert_eq!((slice.idr, slice.place), (Some(65_535), Place::AsStored));
    assert_eq!((slice.redundant, slice.is_direct_spatial), (0, false));
    assert_eq!(slice.lists, []);
    let marking = Marking::Idr {
        hides_earlier: false,
        is_long_term: true,
    };
    assert_eq!(slice.marking, marking);
    assert_eq!((slice.cabac_table, slice.quantizer), (None, 25));
    assert_eq!(slice.deblocking.edges, Smoothed::All);
    assert_eq!((slice.deblocking.alpha, slice.deblocking.beta), (0, 0));

    let put = start(0x01, I, 9).se([-28]);
    let slice = Stream::new().read(&put).unwrap();
    assert_eq!((slice.idr, slice.frame_num), (None, 9));
    assert_eq!((slice.marking, slice.quantizer), (Marking::None, 0));
}

#[test]
fn slices_say_when_they_are_shown() {
    let stored = Put::new(0).ue([0, 4]);
    let mut stream = Stream {
        order: stored,
        ..Stream::new()
    };
    let end = |put: Put| put.se([0]);
    let slice = stream.read(&end(start(0x01, I, 1).u(8, 200))).unwrap();
    let place = Place::Stored {
        low: 200,
        bottom: 0,
    };
    assert_eq!(slice.place, place);
    stream.entropy = "0 1";
    let slice = stream
        .read(&end(start(0x01, I, 1).u(8, 200).se([-1])))
        .unwrap();
    let place = Place::Stored {
        low: 200,
        bottom: -1,
    };
    assert_eq!(slice.place, place);
    // A field has no other one.
    stream.interlacing = "0 0";
    let put = start(0x01, I, 1).bits("1 0").u(8, 200);
    let slice = stream.read(&end(put)).unwrap();
    assert_eq!(slice.structure, Structure::TopField);
    let place = Place::Stored {
        low: 200,
        bottom: 0,
    };
    assert_eq!(slice.place, place);

    let expected = |flag| Put::new(0).ue([1]).bits(flag).se([0, 0]).ue([0]);
    stream.order = expected("0");
    let put = start(0x01, I, 1).bits("0").se([5, -6]);
    let slice = stream.read(&end(put)).unwrap();
    assert_eq!(slice.place, Place::Expected { changes: [5, -6] });
    let put = start(0x01, I, 1).bits("1 1").se([5]);
    let slice = stream.read(&end(put)).unwrap();
    assert_eq!(slice.structure, Structure::BottomField);
    assert_eq!(slice.place, Place::Expected { changes: [5, 0] });
    stream.order = expected("1");
    let slice = stream.read(&end(start(0x01, I, 1).bits("0"))).unwrap();
    assert_eq!(slice.place, Place::Expected { changes: [0, 0] });
}

#[test]
fn a_slice_starts_at_a_macroblock_of_its_picture() {
    let at = |interlacing: &'static str, first: u32, field: &str| {
        let stream = Stream {
            interlacing,
            ..Stream::new()
        };
        let put = Put::new(0x01).ue([first, I, 0]).u(4, 0).bits(field).se([0]);
        stream.read(&put).map(|slice| slice.first)
    };
    let error = Err(Error::Value("first_mb_in_slice"));
    // 11 by 18 are 198.
    assert_eq!(at("1", 197, ""), Ok(197));
    assert_eq!(at("1", 198, ""), error);
    assert_eq!(at("0 0", 197, "0"), Ok(197));
    assert_eq!(at("0 0", 98, "1 0"), Ok(98));
    assert_eq!(at("0 0", 99, "1 0"), error);
    // It counts pairs, but not in fields.
    assert_eq!(at("0 1", 98, "0"), Ok(196));
    assert_eq!(at("0 1", 99, "0"), error);
    assert_eq!(at("0 1", 98, "1 1"), Ok(98));
    assert_eq!(at("0 1", u32::MAX - 1, "0"), error);
}

#[test]
fn a_p_slice_has_a_list_with_weights() {
    let mut stream = Stream {
        lists: [2, 1],
        weights: "1 01",
        ..Stream::new()
    };
    // The length of the parameter set, and nothing moved.
    let plain = start(0x41, P, 3).bits("0 0");
    // Shifted by 5 and 7. The first has both weights, and the second only that of color.
    let put = plain.clone().ue([5, 7]).bits("1").se([-128, 127]);
    let put = put
        .bits("1")
        .se([1, 2, 3, 4])
        .bits("0 1")
        .se([-5, -6, -7, -8]);
    let slice = stream.read(&put.bits("0").se([0])).unwrap();
    assert_eq!((slice.kind, slice.weight_shifts), (SliceKind::P, [5, 7]));
    let [list] = &slice.lists[..] else {
        panic!("{:?}", slice.lists)
    };
    assert_eq!((list.len, &list.moves[..]), (2, &[][..]));
    let weights: Vec<_> = list
        .weights
        .iter()
        .map(|w| (w.factors, w.offsets))
        .collect();
    let expected = [([-128, 1, 3], [127, 2, 4]), ([32, -5, -7], [0, -6, -8])];
    assert_eq!(weights, expected);
    assert_eq!(slice.marking, Marking::Oldest);

    // Another length, and none of them has a weight of its own: it is 1, shifted.
    let put = start(0x41, P, 3).bits("1").ue([0]).bits("0").ue([0, 7]);
    let slice = stream.read(&put.bits("0 0 0").se([0])).unwrap();
    assert_eq!(slice.lists[0].len, 1);
    assert_eq!(slice.lists[0].weights[0].factors, [1, 128, 128]);

    stream.weights = "0 01";
    let slice = stream.read(&plain.bits("0").se([0])).unwrap();
    assert_eq!(
        (slice.lists[0].weights.len(), slice.weight_shifts),
        (0, [0, 0])
    );
}

#[test]
fn a_gray_picture_has_no_weights_for_color() {
    let sequence = Put::new(0x67).u(8, 100).u(8, 0).u(8, 41);
    let sequence = sequence.ue([0, 0, 0, 0]).bits("0 0").ue([0, 2, 4]);
    let sequence = sequence.bits("0").ue([3, 3]).bits("1 1 0 0");
    let picture = Put::new(0x68).ue([0, 0]).bits("0 0").ue([0, 0, 0]);
    let picture = picture.bits("1 00").se([0, 0, 0]).bits("0 0 0");
    let slice = start(0x01, P, 5).bits("0 0").ue([3]).bits("1");
    let slice = slice.se([4, 5]).se([-2]);
    let mut sets = Sets::new();
    for put in [sequence, picture] {
        sets.add(&Unit::new(&put.unit()).unwrap()).unwrap();
    }
    let slice = sets.slice(&Unit::new(&slice.unit()).unwrap()).unwrap();
    let weight = &slice.lists[0].weights[0];
    assert_eq!((weight.factors, weight.offsets), ([4, 1, 1], [5, 0, 0]));
    assert_eq!((slice.weight_shifts, slice.quantizer), ([3, 0], 24));
}

#[test]
fn a_b_slice_has_two_lists() {
    let mut stream = Stream {
        lists: [2, 1],
        weights: "0 01",
        entropy: "1 0",
        more: "1 0 1",
        ..Stream::new()
    };
    // Redundant, spatial, lists of 3 and 2.
    let put = start(0x01, B, 15).ue([127]).bits("1 1").ue([2, 1]);
    // Three moves in the first list, and one in the second.
    let put = put.bits("1").ue([0, 15, 1, 0, 2, 3, 3]);
    let put = put.bits("1").ue([2, 0, 3]);
    // Of all weights, only those of the last picture are there.
    let put = put.ue([1, 2]).bits("0 0 0 0 0 0  0 0");
    let put = put.bits("1").se([9, 8]).bits("1").se([7, 6, 5, 4]);
    let put = put.ue([2]).se([-1]).ue([2]).se([-6, 6]);
    let slice = stream.read(&put).unwrap();
    assert_eq!((slice.kind, slice.redundant), (SliceKind::B, 127));
    assert!(slice.is_direct_spatial);
    let [first, second] = &slice.lists[..] else {
        panic!("{:?}", slice.lists)
    };
    assert_eq!((first.len, second.len), (3, 2));
    let moves = [Move::Lower(16), Move::Higher(1), Move::LongTerm(3)];
    assert_eq!(first.moves, moves);
    assert_eq!(second.moves, [Move::LongTerm(0)]);
    assert_eq!((first.weights.len(), second.weights.len()), (3, 2));
    assert_eq!(second.weights[1].factors, [9, 7, 5]);
    assert_eq!(second.weights[1].offsets, [8, 6, 4]);
    assert_eq!((slice.cabac_table, slice.quantizer), (Some(2), 27));
    assert_eq!(slice.deblocking.edges, Smoothed::Inside);
    assert_eq!((slice.deblocking.alpha, slice.deblocking.beta), (-12, 12));

    // Mixed evenly or by distance, slices have no weights. Neither are there offsets if nothing is smoothed.
    for weights in ["1 00", "1 10"] {
        stream.weights = weights;
        let put = start(0x01, B, 15)
            .ue([0])
            .bits("0 0 0 0")
            .ue([1])
            .se([0])
            .ue([1]);
        let slice = stream.read(&put).unwrap();
        assert!(slice.lists.iter().all(|list| list.weights.is_empty()));
        assert!(!slice.is_direct_spatial);
        assert_eq!(slice.cabac_table, Some(1));
        assert_eq!(slice.deblocking.edges, Smoothed::None);
    }
}

#[test]
fn a_slice_says_which_pictures_to_forget() {
    let steps = |numbers: &[u32]| {
        let put = start(0x41, I, 1).bits("1").ue(numbers.iter().copied());
        let slice = Stream::new().read(&put.ue([0]).se([0]));
        slice.map(|slice| slice.marking)
    };
    let marks = vec![
        Mark::Forget(1),
        Mark::ForgetLongTerm(3),
        Mark::MakeLongTerm { lower: 2, index: 2 },
        Mark::LimitLongTerm(0),
        Mark::KeepLongTerm(3),
    ];
    let numbers = [1, 0, 2, 3, 3, 1, 2, 4, 0, 6, 3];
    assert_eq!(steps(&numbers), Ok(Marking::Steps(marks)));
    let marks = vec![
        Mark::LimitLongTerm(1),
        Mark::ForgetAll,
        Mark::KeepLongTerm(0),
    ];
    assert_eq!(steps(&[4, 1, 5, 6, 0]), Ok(Marking::Steps(marks)));
    // Some come only once, and to forget all is not mixed with forgetting some, nor does it come after keeping this one.
    let error = Err(Error::Value("memory_management_control_operation"));
    for wrong in [
        &[4, 1, 4, 1][..],
        &[5, 5],
        &[6, 0, 6, 0],
        &[1, 0, 5],
        &[2, 0, 5],
        &[3, 0, 0, 5],
        &[5, 1, 0],
        &[5, 2, 0],
        &[5, 3, 0, 0],
        &[6, 0, 5],
    ] {
        assert_eq!(steps(wrong), error, "{wrong:?}");
    }

    // Fields have twice as many numbers.
    let stream = Stream {
        interlacing: "0 0",
        ..Stream::new()
    };
    let put = start(0x41, I, 1).bits("1 0 1").ue([1, 31, 2, 7, 0]);
    let slice = stream.read(&put.se([0])).unwrap();
    let marks = vec![Mark::Forget(32), Mark::ForgetLongTerm(7)];
    assert_eq!(slice.marking, Marking::Steps(marks));

    // There is no end to them, but also no use.
    let many = |count| {
        let mut put = start(0x41, I, 1).bits("1");
        for _ in 0..count {
            put = put.ue([1, 0]);
        }
        Stream::new().read(&put.ue([0]).se([0]))
    };
    assert!(many(67).is_ok());
    let error = Err(Error::Value("memory_management_control_operation"));
    assert_eq!(many(68), error);
}

/// Asserts that a slice is refused for the part that `put` ends with.
fn refuse(name: &'static str, stream: &Stream, put: &Put) {
    // Enough that nothing ends too early.
    let whole = put.clone().bits(&"1".repeat(99));
    let read = stream.read(&whole);
    assert_eq!(read, Err(Error::Value(name)), "{name} {}", put.shown());
}

/// One whose slices have all that they can but weights in B slices.
fn full() -> Stream {
    Stream {
        entropy: "1 0",
        weights: "1 00",
        more: "1 0 1",
        ..Stream::new()
    }
}

/// One whose pictures can be fields.
fn fields() -> Stream {
    Stream {
        interlacing: "0 0",
        ..Stream::new()
    }
}

#[test]
fn a_slice_with_forbidden_numbers_is_refused() {
    let one = Stream::new();
    let kind = "slice_type";
    refuse(kind, &one, &Put::new(0x41).ue([0, 10, 0]));
    refuse(kind, &one, &start(0x65, P, 0));
    let alone = Stream {
        references: 0,
        ..Stream::new()
    };
    refuse(kind, &alone, &start(0x41, P, 1));
    refuse("nal_ref_idc of an IDR picture", &one, &start(0x05, I, 0));
    refuse(
        "pic_parameter_set_id",
        &one,
        &Put::new(0x41).ue([0, I, 256]),
    );
    refuse("frame_num", &one, &start(0x65, I, 1));
    refuse("idr_pic_id", &one, &start(0x65, I, 0).ue([65_536]));

    let p = start(0x41, P, 1)
        .ue([0])
        .bits("0 0")
        .ue([0, 0])
        .bits("0 0 0");
    refuse("cabac_init_idc", &full(), &p.ue([3]));
    // It starts from 28.
    let quantizer = |change| start(0x41, I, 1).bits("0").se([change]);
    for change in [24, -29, i32::MAX, -i32::MAX] {
        refuse("slice_qp_delta", &one, &quantizer(change));
    }
    refuse("redundant_pic_cnt", &full(), &start(0x41, I, 1).ue([128]));
    let smoothed = || start(0x41, I, 1).ue([0]).bits("0").se([0]);
    let edges = "disable_deblocking_filter_idc";
    refuse(edges, &full(), &smoothed().ue([3]));
    let alpha = "slice_alpha_c0_offset_div2";
    refuse(alpha, &full(), &smoothed().ue([0]).se([7]));
    let beta = "slice_beta_offset_div2";
    refuse(beta, &full(), &smoothed().ue([0]).se([0, -7]));

    for kind in [3, 4, 8, 9] {
        let error = Err(Error::Unsupported(Feature::Switching));
        assert_eq!(one.read(&start(0x41, kind, 1).bits("1111")), error);
    }
    let error = Err(Error::Unsupported(Feature::Partitions));
    assert_eq!(one.read(&start(0x42, I, 1).bits("1111")), error);
    let error = Err(Error::Value("nal_unit_type of a slice"));
    assert_eq!(one.read(&start(0x67, I, 1).bits("1111")), error);
    let other = Put::new(0x41).ue([0, I, 1]).bits("1111");
    assert_eq!(one.read(&other), Err(Error::NoPicture(1)));
}

#[test]
fn lists_with_forbidden_numbers_are_refused() {
    let one = Stream::new();
    let frame = || start(0x41, P, 1);
    let field = || start(0x41, P, 1).bits("1 0");
    let len = "num_ref_idx_active_minus1";
    refuse(len, &one, &frame().bits("1").ue([16]));
    refuse(len, &fields(), &field().bits("1").ue([32]));
    // The parameter set may have more than a frame can, if the slice says something else.
    let long = Stream {
        lists: [17, 1],
        ..Stream::new()
    };
    refuse(len, &long, &frame().bits("0"));
    let put = frame().bits("1").ue([15]).bits("0 0").se([0]);
    assert!(long.read(&put).is_ok());

    let moves = "modification_of_pic_nums_idc";
    refuse(moves, &one, &frame().bits("0 1").ue([3]));
    refuse(moves, &one, &frame().bits("0 1").ue([4]));
    // One for each picture of the list, which has 1 here and 3 there.
    refuse(moves, &one, &frame().bits("0 1").ue([0, 0, 0, 0]));
    let three = || frame().bits("1").ue([2]).bits("1").ue([0, 0, 0, 0, 0, 0]);
    assert!(one.read(&three().ue([3]).bits("0").se([0])).is_ok());
    refuse(moves, &one, &three().ue([0, 0]));
    let apart = "abs_diff_pic_num_minus1";
    refuse(apart, &one, &frame().bits("0 1").ue([0, 16]));
    refuse(apart, &fields(), &field().bits("0 1").ue([0, 32]));
    let long_term = "long_term_pic_num";
    refuse(long_term, &one, &frame().bits("0 1").ue([2, 4]));
    refuse(long_term, &fields(), &field().bits("0 1").ue([2, 8]));

    let weights = || start(0x41, P, 1).ue([0]).bits("0 0");
    refuse("luma_log2_weight_denom", &full(), &weights().ue([8]));
    refuse("chroma_log2_weight_denom", &full(), &weights().ue([0, 8]));
    let weights = || weights().ue([0, 0]).bits("1");
    refuse("weight", &full(), &weights().se([128]));
    refuse("offset", &full(), &weights().se([0, -129]));

    let marks = || start(0x41, I, 1).bits("1");
    refuse(
        "memory_management_control_operation",
        &one,
        &marks().ue([7]),
    );
    let apart = "difference_of_pic_nums_minus1";
    refuse(apart, &one, &marks().ue([1, 16]));
    refuse(apart, &one, &marks().ue([3, 16]));
    refuse(long_term, &one, &marks().ue([2, 4]));
    let index = "long_term_frame_idx";
    refuse(index, &one, &marks().ue([3, 0, 4]));
    refuse(index, &one, &marks().ue([6, 4]));
    refuse("max_long_term_frame_idx_plus1", &one, &marks().ue([4, 5]));

    // Without room for others, there is none for long-term ones.
    let alone = Stream {
        references: 0,
        ..Stream::new()
    };
    refuse(long_term, &alone, &marks().ue([2, 0]));
    refuse(index, &alone, &marks().ue([3, 0, 0]));
    refuse(index, &alone, &marks().ue([6, 0]));
    assert!(alone.read(&marks().ue([4, 0, 0]).se([0])).is_ok());
    let idr = |flags| start(0x65, I, 0).ue([0]).bits(flags);
    refuse("long_term_reference_flag", &alone, &idr("0 1"));
    assert!(alone.read(&idr("0 0").se([0])).is_ok());
}

#[test]
fn planes_can_have_slices_of_their_own() {
    let sequence = Put::new(0x67)
        .u(8, 244)
        .u(8, 0)
        .u(8, 41)
        .ue([0, 3])
        .bits("1");
    let sequence = sequence.ue([0, 0]).bits("0 0").ue([0, 2, 4]).bits("0");
    let sequence = sequence.ue([3, 3]).bits("1 1 0 0");
    let picture = Put::new(0x68).ue([0, 0]).bits("0 0").ue([0, 0, 0]);
    let picture = picture.bits("1 00").se([0, 0, 0]).bits("0 0 0");
    let mut sets = Sets::new();
    for put in [sequence, picture] {
        sets.add(&Unit::new(&put.unit()).unwrap()).unwrap();
    }
    let mut read = |plane| {
        // Each plane is like a gray picture, so that there is no weight for color.
        let put = Put::new(0x01).ue([0, P, 0]).u(2, plane).u(4, 5);
        let put = put.bits("0 0").ue([3]).bits("1").se([4, 5]).se([-2]);
        sets.slice(&Unit::new(&put.unit()).unwrap())
    };
    for plane in 0..3 {
        let slice = read(plane).unwrap();
        assert_eq!((u32::from(slice.plane), slice.frame_num), (plane, 5));
        assert_eq!(slice.weight_shifts, [3, 0]);
        assert_eq!(slice.lists[0].weights[0].factors, [4, 1, 1]);
        assert_eq!(slice.quantizer, 24);
    }
    assert_eq!(read(3), Err(Error::Value("colour_plane_id")));
}

#[test]
fn a_new_picture_starts_where_section_7_4_1_2_4_says() {
    let stream = Stream {
        order: Put::new(0).ue([0, 0]),
        interlacing: "0 0",
        entropy: "0 1",
        ..Stream::new()
    };
    let mut sets = stream.sets();
    // Another one that says the same.
    let picture = Put::new(0x68).ue([1, 0]).bits("0 1").ue([0, 0, 0]);
    let picture = picture.bits("0 00").se([2, 0, 0]).bits("0 0 0");
    sets.add(&Unit::new(&picture.unit()).unwrap()).unwrap();
    let mut read = |put: Put| sets.slice(&Unit::new(&put.unit()).unwrap()).unwrap();

    // Whole frames: the first byte, where it starts, the parameter set, the numbers of the frame and of its places.
    let mut frame = |byte, first, set, frame_num, low, bottom| {
        let put = Put::new(byte).ue([first, I, set]).u(4, frame_num).bits("0");
        let put = put.u(4, low).se([bottom]);
        read(if byte >= 0x20 { put.bits("0") } else { put }.se([0]))
    };
    let one = frame(0x41, 0, 0, 3, 6, 1);
    assert!(!frame(0x41, 50, 0, 3, 6, 1).starts_picture(&one));
    assert!(!frame(0x61, 50, 0, 3, 6, 1).starts_picture(&one));
    for (name, other) in [
        ("nal_ref_idc", frame(0x01, 50, 0, 3, 6, 1)),
        ("pic_parameter_set_id", frame(0x41, 50, 1, 3, 6, 1)),
        ("frame_num", frame(0x41, 50, 0, 4, 6, 1)),
        ("pic_order_cnt_lsb", frame(0x41, 50, 0, 3, 7, 1)),
        ("delta_pic_order_cnt_bottom", frame(0x41, 50, 0, 3, 6, 2)),
    ] {
        assert!(other.starts_picture(&one), "{name}");
        assert!(one.starts_picture(&other), "{name}");
    }
    let mut field = |bits| read(start(0x41, I, 3).bits(bits).u(4, 6).bits("0").se([0]));
    let (top, bottom) = (field("1 0"), field("1 1"));
    assert!(top.starts_picture(&one) && bottom.starts_picture(&top));
    assert!(!field("1 0").starts_picture(&top));
    let mut idr = |number| {
        let put = start(0x65, I, 0).bits("0").ue([number]).u(4, 6).se([1]);
        read(put.bits("0 0").se([0]))
    };
    let first = idr(0);
    assert!(!idr(0).starts_picture(&first));
    assert!(idr(1).starts_picture(&first));
    // The same but for being no IDR picture.
    let put = start(0x41, I, 0).bits("0").u(4, 6).se([1]);
    assert!(read(put.bits("0").se([0])).starts_picture(&first));
}
