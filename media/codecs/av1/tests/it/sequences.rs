//! What sequence headers say.

use media_av1::{Error, Headers, Point, Sequence, Units};
use media_picture::{Color, Layout, Range, Siting};

use crate::put::{Put, SEQUENCE};

fn read(unit: &[u8]) -> Result<Sequence, Error> {
    let mut headers = Headers::new();
    for unit in Units::new(unit) {
        headers.read(&unit?)?;
    }
    Ok(headers.sequence().unwrap().as_ref().clone())
}

/// One for 16x16 samples up to its colors, for a still image with short headers.
fn still(profile: u32) -> Put {
    let start = Put::new().u(3, profile).bits("1 1").u(5, 8);
    let size = start.u(4, 3).u(4, 3).u(4, 15).u(4, 15);
    size.bits("0 0 0  0 0 0")
}

/// The start of one for 16x16 samples that is not for a still image, up to the sets of layers.
fn moving(points: &Put) -> Put {
    let start = Put::new().bits("000 0 0").then(points);
    let size = start.u(4, 3).u(4, 3).u(4, 15).u(4, 15);
    size.bits("0  0 0 0  0 0 0 0  0  0 0  0 0 0  0 0 0 0 00 0 0")
}

/// How ffmpeg's `libaom-av1` starts a video of 320 by 180 samples.
#[test]
fn the_header_of_an_encoder_is_read() {
    let sequence = read(&[
        0x0A, 0x0B, 0x00, 0x00, 0x00, 0x04, 0x3C, 0xFE, 0xCC, 0xDA, 0xF9, 0x00, 0x40,
    ]);
    let sequence = sequence.unwrap();
    assert_eq!((sequence.width, sequence.height), (320, 180));
    assert_eq!((sequence.profile, sequence.bits), (0, 8));
    assert_eq!(sequence.layout, Layout::Yuv420);
    assert_eq!(sequence.order_hint_bits, 7);
    assert!(sequence.has_cdef && !sequence.has_restoration && !sequence.has_superres);
    assert!(sequence.has_projected_motion && !sequence.has_distance_weights);
    assert_eq!(sequence.color.range, Range::Limited);
    let [point] = &sequence.points[..] else {
        panic!("{:?}", sequence.points);
    };
    assert_eq!((point.layers, point.level, point.delay), (0, 0, None));
    let format = sequence.format();
    assert_eq!((format.width, format.height), (320, 180));
    assert_eq!((format.layout, format.luma_bits), (Layout::Yuv420, 8));
}

#[test]
fn colors_depend_on_the_profile() {
    // The profile, the bits of `color_config`, and the layout, bits and colors that they stand for.
    let unknown = (2, 2, 2);
    let cases = [
        (0, "0 0 0 0 00 0", Layout::Yuv420, 8, unknown),
        (0, "1 0 0 0 00 0", Layout::Yuv420, 10, unknown),
        (0, "0 1 0 0", Layout::Gray, 8, unknown),
        (1, "0 0 0 0", Layout::Yuv444, 8, unknown),
        (1, "1 0 0 0", Layout::Yuv444, 10, unknown),
        (2, "0 0 0 0 0", Layout::Yuv422, 8, unknown),
        (2, "1 0 0 0 0 0", Layout::Yuv422, 10, unknown),
        (2, "1 1 0 0 0 0 0", Layout::Yuv444, 12, unknown),
        (2, "1 1 0 0 0 1 0 0", Layout::Yuv422, 12, unknown),
        (2, "1 1 0 0 0 1 1 00 0", Layout::Yuv420, 12, unknown),
        (2, "1 1 1 0 0", Layout::Gray, 12, unknown),
        // Colors that it names, and sRGB, which always has the full range.
        (
            0,
            "0 0 1 00000001 00001101 00000110 0 00 0",
            Layout::Yuv420,
            8,
            (1, 13, 6),
        ),
        (
            1,
            "0 1 00000001 00001101 00000000 0",
            Layout::Yuv444,
            8,
            (1, 13, 0),
        ),
        (
            2,
            "1 1 0 1 00000001 00001101 00000000 0",
            Layout::Yuv444,
            12,
            (1, 13, 0),
        ),
        (
            1,
            "0 1 00001001 00010000 00000000 0 0",
            Layout::Yuv444,
            8,
            (9, 16, 0),
        ),
    ];
    for (profile, bits, layout, depth, colors) in cases {
        let sequence = read(&still(profile).bits(bits).bits("0").unit(SEQUENCE)).unwrap();
        assert_eq!((sequence.layout, sequence.bits), (layout, depth), "{bits}");
        let Color {
            primaries,
            transfer,
            matrix,
            range,
            ..
        } = sequence.color;
        assert_eq!((primaries, transfer, matrix), colors, "{bits}");
        let is_full = colors == (1, 13, 0);
        assert_eq!(range == Range::Full, is_full, "{bits}");
    }
}

#[test]
fn the_range_and_the_place_of_colors_are_read() {
    let read = |bits: &str| read(&still(0).bits(bits).unit(SEQUENCE)).unwrap();
    let sitings = [
        ("00", Siting::Unspecified),
        ("01", Siting::Left),
        ("10", Siting::TopLeft),
        ("11", Siting::Unspecified),
    ];
    for (number, siting) in sitings {
        let sequence = read(&format!("0 0 0 1 {number} 1 1"));
        assert_eq!(sequence.siting, siting);
        assert_eq!(sequence.format().siting, siting);
        assert_eq!(sequence.format().color.range, Range::Full);
        assert!(sequence.has_separate_chroma && sequence.has_grain);
    }
}

/// Without a matrix, the planes are red, green and blue, so all have to be of the same size.
#[test]
fn planes_without_a_matrix_have_one_size() {
    let colors = "00000001 00001101 00000000";
    let bits = format!("0 0 1 {colors} 00 0 0");
    let error = Error::Value("matrix_coefficients");
    assert_eq!(read(&still(0).bits(&bits).unit(SEQUENCE)), Err(error));
}

#[test]
fn sets_of_layers_are_read() {
    // No timing, no delays, and two sets: all, at level 5.1 in the high tier, and the lowest layer at level 2.0.
    let first = Put::new()
        .bits("0 0")
        .u(5, 1)
        .bits("0001 00000011")
        .u(5, 13)
        .bits("1");
    let sequence = read(&moving(&first.clone().bits("0001 00000001 00000")).unit(SEQUENCE));
    let points = sequence.unwrap().points;
    let said: Vec<_> = points
        .iter()
        .map(|point| (point.layers, point.level, point.is_high_tier))
        .collect();
    assert_eq!(said, [(0x103, 13, true), (0x101, 0, false)]);

    // The same set twice.
    let sequence = read(&moving(&first.bits("0001 00000011 00000")).unit(SEQUENCE));
    assert_eq!(sequence, Err(Error::Value("operating_point_idc")));

    // Level 3.3 is the last one without tiers. The delay is 1 more than its number.
    let points = Put::new()
        .bits("0 1")
        .u(5, 0)
        .u(12, 0)
        .u(5, 7)
        .bits("1 1001");
    let sequence = read(&moving(&points).unit(SEQUENCE)).unwrap();
    let Point { level, delay, .. } = sequence.points[0];
    assert_eq!((level, delay), (7, Some(10)));
}

/// Timing of 1001 units per tick and 30000 per second, with frames that say when they are shown, and one set of layers
/// for which the buffer is filled by so much.
fn timed(tick: u32, scale: u32, fill: u32) -> Put {
    let timing = Put::new().bits("1").u(32, tick).u(32, scale).bits("1 010");
    let model = timing.bits("1").u(5, 7).u(32, 1).u(5, 9).u(5, 9);
    let point = model.bits("0").u(5, 0).u(12, 0).u(5, 0);
    moving(&point.bits("1").u(8, fill).u(8, 0).bits("0"))
}

#[test]
fn timing_is_read() {
    let sequence = read(&timed(1001, 30000, 5).unit(SEQUENCE)).unwrap();
    let timing = sequence.timing.unwrap();
    assert_eq!((timing.tick, timing.scale), (1001, 30000));
    assert_eq!(timing.frame, Some(2));

    let error = |tick, scale| read(&timed(tick, scale, 0).unit(SEQUENCE)).unwrap_err();
    assert_eq!(error(0, 1), Error::Value("num_units_in_display_tick"));
    assert_eq!(error(1, 0), Error::Value("time_scale"));
}

/// Encoders may say how full the buffer is each time anew. It is the same sequence all the same, so that frames can depend
/// on those before (section 7.5).
#[test]
fn how_full_the_buffer_is_makes_no_other_sequence() {
    let read = |fill| read(&timed(1001, 30000, fill).unit(SEQUENCE)).unwrap();
    assert_eq!(read(5), read(6));
}

#[test]
fn headers_that_break_a_rule_are_refused() {
    let error = |put: Put| read(&put.unit(SEQUENCE)).unwrap_err();
    assert_eq!(error(Put::new().bits("011 0")), Error::Value("seq_profile"));
    let reduced = Error::Value("reduced_still_picture_header");
    assert_eq!(error(Put::new().bits("000 0 1")), reduced);

    let whole = still(0).bits("0 0 0 0 00 0 0");
    assert_eq!(read(&whole.unit(SEQUENCE)).map(|_| ()), Ok(()));
    assert_eq!(error(whole.clone().bits("0 1")), Error::Extra);

    // The end is not a 1 but another byte.
    assert_eq!(
        read(&whole.clone().cut(32).unit_with(SEQUENCE, &[])),
        Err(Error::Short)
    );
}

/// Numbers of frames may have up to 16 bits.
#[test]
fn numbers_of_frames_have_a_limit() {
    let points = "0 0 00000 000000000000 00000";
    let start = Put::new().bits("000 0 0").bits(points);
    let size = start.u(4, 3).u(4, 3).u(4, 15).u(4, 15);
    let read = |difference, more| {
        let ids = size.clone().bits("1").u(4, difference).u(3, more);
        let tools = ids.bits("0 0 0  0 0 0 0  0  0 0  0 0 0  0 0 0 0 00 0 0");
        read(&tools.unit(SEQUENCE)).map(|_| ())
    };
    assert_eq!(read(13, 0), Ok(()));
    let error = Error::Value("additional_frame_id_length_minus_1");
    assert_eq!(read(13, 1), Err(error));
    assert_eq!(read(14, 0), Err(error));
}
