//! Standalone picture syntax and checks that depend on the active sequence.

use media_h265::{Error, PictureSet, SequenceSet, Tiles, Unit};
use media_picture::Layout;
use proptest::prelude::*;

use crate::put::Put;

fn read(data: &Put) -> Result<PictureSet, Error> {
    let bytes = data.clone().finish(34);
    PictureSet::new(&Unit::new(&bytes)?)
}

fn sequence(width: u32, height: u32, depth: u32) -> SequenceSet {
    let bytes = Put::sequence(5, width, height, depth).finish(33);
    SequenceSet::new(&Unit::new(&bytes).unwrap()).unwrap()
}

fn header() -> Put {
    Put::default().ue(63).ue(5).bits("1 1 111 1 1").ue(14).ue(1)
}

fn tools() -> Put {
    header()
        .se(-38)
        .bits("1 1 1")
        .ue(1)
        .se(-12)
        .se(12)
        .bits("1 1 0 1")
}

fn tiles() -> Put {
    tools().bits("1 0")
}

fn finish(data: Put) -> Put {
    data.bits("0 1").ue(2).bits("1 0")
}

fn uniform(columns: u32, rows: u32) -> Put {
    finish(tiles().ue(columns - 1).ue(rows - 1).bits("1 0 1 0"))
}

#[test]
fn controls_and_inferred_defaults_are_distinct() {
    let plain = read(&Put::picture(0, 5)).unwrap();
    assert_eq!(plain.id, 0);
    assert_eq!(plain.active, [1, 1]);
    assert_eq!(plain.initial_qp, 26);
    assert_eq!(plain.qp_delta_depth, None);
    assert!(plain.tiles.is_none() && plain.filter_across_tiles && plain.deblocking.is_none());
    let grid = plain.grid(&sequence(72, 40, 8)).unwrap();
    assert_eq!(grid.columns(), [0, 5]);
    assert_eq!(grid.rows(), [0, 3]);
    assert_eq!(grid.ctbs(), 15);
    assert_eq!(grid.tile_scan(12), Some(12));

    let control = tools().bits("0 1 0 1");
    let p = read(&finish(control.clone().bits("1 1"))).unwrap();
    assert_eq!((p.id, p.sequence_id, p.extra_header_bits), (63, 5, 7));
    assert!(p.dependent_segments && p.output_flag_present && p.sign_hiding && p.cabac_init_present);
    assert_eq!(
        (p.active, p.initial_qp, p.qp_delta_depth),
        ([15, 2], -12, Some(1))
    );
    assert_eq!(p.chroma_qp, [-12, 12]);
    assert!(p.constrained_intra && p.transform_skip && p.slice_chroma_qp);
    assert!(p.weighted_pred && !p.weighted_bipred && p.transquant_bypass);
    assert!(p.lists_modification && p.header_extension && p.entropy_sync);
    assert!(p.deblocking.unwrap().can_override);
    assert!(p.deblocking.unwrap().offsets_div2.is_none());
    assert!(p.grid(&sequence(72, 40, 10)).is_ok());
    assert_eq!(
        p.grid(&sequence(72, 40, 8)),
        Err(Error::Value("init_qp_minus26"))
    );

    let p = read(&finish(control.bits("0 0").se(-6).se(6))).unwrap();
    let filter = p.deblocking.unwrap();
    assert!(!filter.can_override);
    assert_eq!(filter.offsets_div2, Some([-6, 6]));
}

#[test]
fn uniform_tiles_use_coded_dimensions_and_round_down_boundaries() {
    let mut s = sequence(72, 40, 10);
    s.hidden.right = 16;
    let p = read(&uniform(2, 2)).unwrap();
    assert_eq!(
        p.tiles,
        Some(Tiles::Uniform {
            columns: 2,
            rows: 2
        })
    );
    assert!(!p.filter_across_tiles && p.filter_across_slices);
    let grid = p.grid(&s).unwrap();
    assert_eq!(grid.columns(), [0, 2, 5]);
    assert_eq!(grid.rows(), [0, 1, 3]);
    assert_eq!((grid.width(), grid.height(), grid.ctbs()), (5, 3, 15));
    let expected = [0, 1, 2, 3, 4, 5, 6, 10, 11, 7, 8, 9, 12, 13, 14];
    for (index, raster) in (0..).zip(expected) {
        assert_eq!(grid.raster(index), Some(raster));
        assert_eq!(grid.tile_scan(raster), Some(index));
    }
    assert!(grid.raster(15).is_none() && grid.tile_scan(u32::MAX).is_none());
    assert!(p.grid(&sequence(16, 40, 10)).is_err());
}

#[test]
fn explicit_sizes_leave_a_nonempty_final_tile() {
    let data = tiles()
        .ue(2)
        .ue(1)
        .bits("0")
        .ue(0)
        .ue(1)
        .ue(1)
        .bits("1 0 0");
    let p = read(&finish(data)).unwrap();
    assert_eq!(
        p.tiles,
        Some(Tiles::Explicit {
            widths: vec![1, 2],
            heights: vec![2]
        })
    );
    let grid = p.grid(&sequence(72, 40, 10)).unwrap();
    assert_eq!(grid.columns(), [0, 1, 3, 5]);
    assert_eq!(grid.rows(), [0, 2, 3]);
    for (index, raster) in (0..).zip([0, 5, 1, 2, 6, 7, 3, 4, 8, 9, 10, 11, 12, 13, 14]) {
        assert_eq!(grid.raster(index), Some(raster));
        assert_eq!(grid.tile_scan(raster), Some(index));
    }
    assert_eq!(
        p.grid(&sequence(48, 40, 10)),
        Err(Error::Value("tile size"))
    );
    assert_eq!(
        p.grid(&sequence(72, 32, 10)),
        Err(Error::Value("tile size"))
    );
    let data = tiles().ue(1).ue(0).bits("0").ue(u32::MAX - 1).bits("1 0 0");
    assert!(
        read(&finish(data))
            .unwrap()
            .grid(&sequence(72, 32, 10))
            .is_err()
    );
}

#[test]
fn the_range_extension_is_checked_when_the_sequence_becomes_known() {
    let mut data = tools().bits("0 0 0 0 1");
    for _ in 0..20 {
        data = data.bits("0").ue(0);
    }
    data = data
        .bits("0")
        .ue(0)
        .bits("0 1")
        .u(8, 0x81)
        .ue(2)
        .bits("1 1")
        .ue(1)
        .ue(1)
        .se(-1)
        .se(12)
        .se(-12)
        .se(2)
        .ue(2)
        .ue(1)
        .bits("101");
    let p = read(&data).unwrap();
    let range = p.range.as_ref().unwrap();
    assert_eq!(p.other_extensions, 1);
    assert_eq!(p.scaling.as_ref().unwrap().factor(3, 3, 7, 7), Some(91));
    assert_eq!(range.log2_max_transform_skip, 4);
    assert!(range.cross_component_prediction);
    assert_eq!(range.chroma_qp_depth, Some(1));
    assert_eq!(range.chroma_qp_list, [[-1, 12], [-12, 2]]);
    assert_eq!(range.sao_shift, [2, 1]);

    let mut s = sequence(64, 64, 12);
    assert_eq!(
        p.grid(&s),
        Err(Error::Value("pps_scaling_list_data_present_flag"))
    );
    s.scaling_enabled = true;
    assert_eq!(
        p.grid(&s),
        Err(Error::Value("cross_component_prediction_enabled_flag"))
    );
    s.layout = Layout::Yuv444;
    assert!(p.grid(&s).is_ok());
    s.chroma_bits = 10;
    assert_eq!(p.grid(&s), Err(Error::Value("log2_sao_offset_scale")));
    s.id = 6;
    assert_eq!(p.grid(&s), Err(Error::Value("pps_seq_parameter_set_id")));
}

#[test]
fn counts_and_signed_fields_are_bounded_before_use() {
    for data in [
        Put::default().ue(64),
        Put::default().ue(0).ue(16),
        Put::default().ue(0).ue(0).u(7, 0).ue(15),
        header().se(-75),
        header().se(26),
        header().se(0).bits("001").ue(4),
        header().se(0).bits("000").se(13),
        tiles().ue(0).ue(0),
        tools().bits("0 0 0 1 0 0").se(-7),
        tools().bits("0 0 0 0 0 0").ue(5),
        tools()
            .bits("0 0 0 0 0 0")
            .ue(0)
            .bits("0 1")
            .u(8, 128)
            .ue(4),
    ] {
        assert!(matches!(read(&data), Err(Error::Value(_))));
    }
    for (columns, rows) in [(41, 1), (1, 45), (u32::MAX, 1)] {
        assert_eq!(
            read(&uniform(columns, rows)),
            Err(Error::Limit("tile dimensions"))
        );
    }
    assert_eq!(read(&Put::picture(0, 5).bits("1")), Err(Error::Extra));
    let p = read(&uniform(40, 44)).unwrap();
    assert!(p.grid(&sequence(640, 704, 10)).is_ok());
    assert_eq!(
        p.grid(&sequence(1 << 24, 1 << 24, 10)),
        Err(Error::Limit("coding tree blocks"))
    );
}

#[test]
fn edits_report_the_same_tile_limit_as_the_bitstream() {
    let mut picture = read(&uniform(2, 2)).unwrap();
    let s = sequence(1024, 1024, 10);
    for tiles in [
        Tiles::Uniform {
            columns: 41,
            rows: 1,
        },
        Tiles::Explicit {
            widths: vec![],
            heights: vec![1; 44],
        },
    ] {
        picture.tiles = Some(tiles);
        assert_eq!(picture.grid(&s), Err(Error::Limit("tile dimensions")));
    }
}

#[test]
fn very_wide_pictures_do_not_need_a_per_block_map() {
    let p = read(&uniform(40, 1)).unwrap();
    let grid = p.grid(&sequence(u32::MAX - 7, 16, 10)).unwrap();
    assert_eq!(grid.width(), 1 << 28);
    assert_eq!(grid.columns()[39], 261_724_569);
    assert_eq!(grid.tile_scan((1 << 28) - 1), Some((1 << 28) - 1));
}

proptest! {
    #[test]
    fn tile_order_matches_visiting_each_rectangle_in_turn(
        width in 2_u32..25,height in 2_u32..25, a in any::<u32>(), b in any::<u32>()
    ) {
        let columns=2+a%(width-1);
        let rows=1+b%height;
        let p=read(&uniform(columns,rows)).unwrap();
        let grid=p.grid(&sequence(width*16,height*16,10)).unwrap();
        let mut index=0;
        for row in grid.rows().windows(2) {
            for col in grid.columns().windows(2) {
                for y in row[0]..row[1] {
                    for x in col[0]..col[1] {
                        let raster=y*width+x;
                        prop_assert_eq!(grid.raster(index),Some(raster));
                        prop_assert_eq!(grid.tile_scan(raster),Some(index));
                        index+=1;
                    }
                }
            }
        }
        prop_assert_eq!(index,grid.ctbs());
    }
}
