//! Sequence sets made from individual fields in section 7.3.2.2.

use media_h265::{Error, ScalingLists, SequenceSet, Unit};
use media_picture::{Edges, Layout, Range, Siting};
use proptest::prelude::*;

use crate::put::Put;

fn read(data: &Put) -> Result<SequenceSet, Error> {
    let bytes = data.clone().finish(33);
    SequenceSet::new(&Unit::new(&bytes)?)
}

fn header() -> Put {
    Put::default().bits("0101 000 1").profile().ue(13)
}

fn picture() -> Put {
    header()
        .ue(1)
        .ue(1920)
        .ue(1088)
        .bits("1")
        .ue(0)
        .ue(0)
        .ue(0)
        .ue(4)
}

fn depths(data: Put) -> Put {
    data.ue(2).ue(1).ue(4).bits("0").ue(4).ue(3).ue(0)
}

fn blocks(data: Put) -> Put {
    data.ue(0).ue(3).ue(0).ue(3).ue(1).ue(2)
}

fn tools() -> Put {
    blocks(depths(picture()))
}

fn references() -> Put {
    tools().bits("0 1 1 0")
}

fn tail(data: Put) -> Put {
    data.ue(0).bits("0 1 0 0 0")
}

fn usability() -> Put {
    references().ue(0).bits("0 1 0 1")
}

#[test]
fn coded_visible_and_default_display_sizes_are_distinct() {
    let data = usability()
        .bits("1")
        .u(8, 255)
        .u(16, 40)
        .u(16, 33)
        .bits("1 0 1 101 1 1")
        .u(8, 9)
        .u(8, 16)
        .u(8, 9)
        .bits("1")
        .ue(2)
        .ue(4)
        .bits("0 0 1 1")
        .ue(1)
        .ue(2)
        .ue(3)
        .ue(4)
        .bits("1")
        .u(32, 1001)
        .u(32, 60000)
        .bits("1")
        .ue(1)
        .bits("1 00 1")
        .ue(0)
        .ue(0)
        .bits("1 1 0 1")
        .ue(4095)
        .ue(0)
        .ue(16)
        .ue(15)
        .ue(7)
        .bits("0");
    let mut sequence = read(&data).unwrap();
    assert_eq!(
        (
            sequence.video_id,
            sequence.id,
            sequence.width,
            sequence.height
        ),
        (5, 13, 1920, 1088)
    );
    assert_eq!(sequence.hidden.bottom, 8);
    assert_eq!(sequence.blocks.ctb, 6);
    assert_eq!(
        (sequence.blocks.inter_depth, sequence.blocks.intra_depth),
        (1, 2)
    );
    assert_eq!(sequence.ordering[0].buffering, 5);
    assert!(sequence.amp_enabled && sequence.sao_enabled && sequence.temporal_mvp);
    assert!(!sequence.strong_intra_smoothing);
    let format = sequence.format().unwrap();
    assert_eq!(
        (format.width, format.height, format.layout),
        (1920, 1080, Layout::Yuv420)
    );
    assert_eq!(
        (format.luma_bits, format.chroma_bits, format.siting),
        (10, 9, Siting::TopLeft)
    );
    assert_eq!(
        (
            format.color.primaries,
            format.color.transfer,
            format.color.matrix,
            format.color.range
        ),
        (9, 16, 9, Range::Full)
    );
    let vui = sequence.usability.unwrap();
    assert_eq!(vui.aspect_ratio, Some((40, 33)));
    assert_eq!(vui.overscan, Some(false));
    assert_eq!(vui.video_format, Some(5));
    assert_eq!(vui.locations, Some([Siting::TopLeft, Siting::BottomLeft]));
    assert_eq!(
        vui.display,
        Some(Edges {
            left: 2,
            right: 4,
            top: 6,
            bottom: 8
        })
    );
    let timing = vui.timing.unwrap();
    assert_eq!(
        (
            timing.units_in_tick,
            timing.time_scale,
            timing.ticks_per_poc
        ),
        (1001, 60000, Some(2))
    );
    let limits = vui.restrictions.unwrap();
    assert_eq!(
        (limits.min_spatial_segmentation, limits.log2_max_mv_length),
        (4095, [15, 7])
    );
    sequence.hidden.right = u32::MAX;
    assert!(sequence.format().is_none());
}

#[test]
fn crop_units_and_default_siting_follow_the_chroma_layout() {
    for (id, layout, size, siting) in [
        (0, Layout::Gray, (29, 25), Siting::Unspecified),
        (1, Layout::Yuv420, (26, 18), Siting::Left),
        (2, Layout::Yuv422, (26, 25), Siting::TopLeft),
        (3, Layout::Yuv444, (29, 25), Siting::Unspecified),
    ] {
        let mut data = header().ue(id);
        if id == 3 {
            data = data.bits("1");
        }
        data = data.ue(32).ue(32).bits("1").ue(1).ue(2).ue(3).ue(4);
        let s = read(&tail(blocks(depths(data)).bits("0 0 0 0"))).unwrap();
        assert_eq!(s.has_separate_planes, id == 3);
        let f = s.format().unwrap();
        assert_eq!((f.width, f.height), size);
        assert_eq!(
            (f.layout, f.siting, f.color.range),
            (layout, siting, Range::Limited)
        );
        assert_eq!(f.chroma_bits, if id == 3 { 10 } else { 9 });
    }
}

fn source(flags: u8) -> Put {
    let picture = Put::default()
        .bits("0101 000 1")
        .profile_with_sources(flags)
        .ue(13)
        .ue(1)
        .ue(32)
        .ue(32)
        .bits("0");
    blocks(depths(picture))
        .bits("0 0 0 0")
        .ue(0)
        .bits("0 1 0 1")
}

#[test]
fn contradictory_field_indications_are_rejected() {
    assert_eq!(
        read(&source(0xb0).bits("0000 011 000")),
        Err(Error::Value("field_seq_flag"))
    );
    for (flags, tail) in [(0x40, "0000 010 000"), (0xc0, "0000 000 000")] {
        assert_eq!(
            read(&source(flags).bits(tail)),
            Err(Error::Value("frame_field_info_present_flag"))
        );
    }
}

#[test]
fn fields_and_standard_aspect_ratios() {
    for (id, expected) in [
        (0, None),
        (1, Some((1, 1))),
        (12, Some((64, 33))),
        (16, Some((2, 1))),
        (17, None),
    ] {
        let v = read(&source(0x40).bits("1").u(8, id).bits("0 0 0 1 1 1 0 0 0 0"))
            .unwrap()
            .usability
            .unwrap();
        assert_eq!(v.aspect_ratio, expected);
        assert!(v.field_sequence && v.frame_field_info && v.neutral_chroma);
        assert_eq!(v.color.range, Range::Limited);
    }
}

#[test]
fn an_intermediate_candidate_can_exceed_the_storage_available_to_a_slice() {
    let limits = picture().ue(0).ue(0).ue(4).bits("0").ue(1).ue(0).ue(0);
    let data = blocks(limits)
        .bits("0 0 0 0")
        .ue(3)
        .ue(1)
        .ue(0)
        .ue(0)
        .bits("1")
        .bits("1 1")
        .ue(0)
        .bits("1 1")
        .bits("1 1")
        .ue(0)
        .bits("00 00 1")
        .bits("0 0 0 0 0");
    let s = read(&data).unwrap();
    assert_eq!(s.ordering[0].buffering, 2);
    assert_eq!(
        s.short_term.iter().map(Vec::len).collect::<Vec<_>>(),
        [1, 2, 1]
    );
    assert_eq!(s.short_term[2][0].delta, -1);
}

#[test]
fn predicted_sets_cross_zero_and_preserve_use_flags_in_the_new_order() {
    let data = references()
        .ue(3)
        .ue(2)
        .ue(1)
        .ue(0)
        .bits("1")
        .ue(2)
        .bits("0")
        .ue(0)
        .bits("1")
        .bits("1 0")
        .ue(0)
        .bits("1 01 1 1")
        .bits("1 1")
        .ue(1)
        .bits("1 01 1 00")
        .bits("1")
        .ue(2)
        .u(8, 254)
        .bits("0")
        .u(8, 0)
        .bits("1")
        .bits("0 1 0 0");
    let s = read(&data).unwrap();
    let deltas = |i: usize| {
        s.short_term[i]
            .iter()
            .map(|r| (r.delta, r.used))
            .collect::<Vec<_>>()
    };
    assert_eq!(deltas(0), [(-1, true), (-4, false), (1, true)]);
    assert_eq!(deltas(1), [(-3, false), (1, true), (2, true)]);
    assert_eq!(deltas(2), [(-1, false), (-5, true)]);
    let lt = s.long_term.unwrap();
    assert_eq!((lt[0].poc_lsb, lt[0].used), (254, false));
    assert_eq!((lt[1].poc_lsb, lt[1].used), (0, true));

    let s = read(&references().ue(0).bits("1").ue(0).bits("0 0 0 0")).unwrap();
    assert_eq!(s.long_term, Some(Vec::new()));
}

#[test]
fn pcm_and_range_tools_precede_other_extensions() {
    let data = tools()
        .bits("1 0 0 1 1")
        .u(4, 9)
        .u(4, 8)
        .ue(1)
        .ue(1)
        .bits("1")
        .ue(0)
        .bits("0 1 0 0 1")
        .u(8, 0x91)
        .bits("101010101 001011");
    let s = read(&data).unwrap();
    assert!(s.scaling_enabled && s.scaling.is_none());
    let pcm = s.pcm.unwrap();
    assert_eq!(
        (pcm.luma_bits, pcm.chroma_bits, pcm.min_cb, pcm.max_cb),
        (10, 9, 4, 5)
    );
    assert!(pcm.loop_filter_disabled);
    let range = s.range.unwrap();
    assert!(range.transform_skip_rotation && range.implicit_rdpcm && range.extended_precision);
    assert!(range.high_precision_offsets && range.cabac_bypass_alignment);
    assert!(!range.transform_skip_context && !range.explicit_rdpcm);
    assert!(!range.intra_smoothing_disabled && !range.persistent_rice_adaptation);
    assert_eq!(s.other_extensions, 0x11);
}

#[test]
fn diagonal_scaling_lists_can_wrap_copy_and_supply_larger_chroma_transforms() {
    let mut data = tools().bits("1 1 1").se(-9).se(4).se(1);
    for _ in 3..16 {
        data = data.se(0);
    }
    data = data.bits("0").ue(1);
    for _ in 2..13 {
        data = data.bits("0").ue(0);
    }

    // 16×16 intra Cb has a separate DC coefficient. Its next matrix
    // copies it. 32×32 chroma inherits both coefficients and DC.
    data = data.bits("1").se(11).se(1);
    for _ in 1..64 {
        data = data.se(0);
    }
    data = data.bits("0").ue(1);
    for _ in 15..19 {
        data = data.bits("0").ue(0);
    }
    data = data.bits("0").ue(1);
    let s = read(&tail(data.bits("0 0 0"))).unwrap();
    let lists = s.scaling.unwrap();
    for id in 0..=1 {
        assert_eq!(lists.factor(2, id, 0, 0), Some(255));
        assert_eq!(lists.factor(2, id, 0, 1), Some(3));
        assert_eq!(lists.factor(2, id, 1, 0), Some(4));
    }
    for size in [4, 5] {
        for id in [1, 2] {
            assert_eq!(lists.factor(size, id, 0, 0), Some(19));
            assert_eq!(lists.factor(size, id, 0, 1), Some(20));
            assert_eq!(lists.factor(size, id, 15, 15), Some(20));
        }
    }
    assert_eq!(lists.factor(5, 3, 31, 31), Some(115));
    let defaults = ScalingLists::default();
    assert_eq!(defaults.factor(5, 3, 31, 31), Some(91));
    assert_eq!(defaults.factor(3, 0, 7, 7), Some(115));
    assert_eq!(defaults.factor(2, 5, 3, 3), Some(16));
    for (size, id, x, y) in [
        (0, 0, 0, 0),
        (255, 0, 0, 0),
        (2, 6, 0, 0),
        (5, 0, 32, 0),
        (3, 1, 0, 8),
    ] {
        assert_eq!(lists.factor(size, id, x, y), None);
    }
}

#[test]
fn limits_are_checked_before_use() {
    let grid = depths(picture());
    let window = header().ue(1).ue(8).ue(8).bits("1");
    let scaling = tools().bits("1 1");
    for invalid in [
        header().ue(4),
        window.clone().ue(4).ue(0).ue(0).ue(0),
        window.ue(u32::MAX - 1),
        picture().ue(9),
        picture().ue(0).ue(0).ue(13),
        blocks(depths(header().ue(1).ue(31).ue(32).bits("0"))),
        grid.clone().ue(0).ue(0),
        grid.clone().ue(3).ue(1),
        grid.clone().ue(0).ue(3).ue(1),
        grid.ue(0).ue(3).ue(0).ue(4),
        tools().bits("0 0 0 1").u(4, 10).u(4, 8),
        tools().bits("0 0 0 1").u(4, 9).u(4, 9),
        scaling.clone().bits("0").ue(1),
        scaling.clone().bits("1").se(-8),
        scaling.bits("1").se(128),
        references().ue(65),
        references().ue(1).ue(4).ue(1),
        references().ue(1).ue(1).ue(0).ue(32768),
        references().ue(0).bits("1").ue(33),
        usability().bits("0 0 0 1").ue(6),
        usability()
            .bits("0 0 0 0 0 0 0 1")
            .ue(0)
            .ue(0)
            .ue(0)
            .ue(540),
    ] {
        assert!(matches!(read(&invalid), Err(Error::Value(_))));
    }
}

#[test]
fn stop_and_extension_boundaries_are_checked() {
    let data = tail(references());
    assert_eq!(read(&data.clone().bits("0")), Err(Error::Extra));
    assert_eq!(
        read(&references().ue(0).bits("0 0 0 0 1 10000000 00000000")),
        Err(Error::Short)
    );
    let mut bytes = data.finish(33);
    for end in 2..bytes.len() {
        let unit = Unit::new(&bytes[..end]).unwrap();
        assert!(SequenceSet::new(&unit).is_err(), "{end}");
    }
    bytes[1] = 9;
    assert_eq!(
        SequenceSet::new(&Unit::new(&bytes).unwrap()),
        Err(Error::Layer(1))
    );
}

proptest! {
    #[test]
    fn arbitrary_tool_and_reference_flags_cannot_overrun_the_buffer(
        extra in prop::collection::vec(any::<u8>(),0..256)
    ) {
        let mut data=tools();
        for byte in extra { data=data.u(8,u32::from(byte)); }
        if let Ok(s)=read(&data) {
            prop_assert!(s.format().is_some());
            prop_assert!(s.short_term.len()<=64);
            for (index, set) in s.short_term.iter().enumerate() {
                prop_assert!(set.len()<=4+index);
                for r in set { prop_assert_ne!(r.delta,0); }
            }
        }
    }
}
