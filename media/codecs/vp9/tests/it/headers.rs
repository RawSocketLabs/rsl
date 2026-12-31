//! Frames put together field by field, including the state passed from one to the next.

use media_picture::{Layout, Range, Siting};
use media_vp9::{ColorConfig, Error, Frame, FrameKind, Header, Headers, Image};

use crate::put::Put;

fn frame<'a>(headers: &mut Headers, data: &'a [u8]) -> Frame<'a> {
    let Header::New(frame) = headers.read(data).unwrap() else {
        panic!("expected a new frame");
    };
    frame
}

fn key(width: u32, height: u32) -> Put {
    Put::key(0, "010 0").size(width, height).bits("0")
}

/// Profile zero, shown or hidden, with three references to the same slot.
fn inter(shown: bool, slot: u32, refreshes: u32) -> Put {
    let mut bits = Put::profile(0).bits("0 1");
    bits = if shown {
        bits.bits("1 0")
    } else {
        bits.bits("0 0 0")
    };
    bits = bits.bits("00").u(8, refreshes);
    for _ in 0..3 {
        bits = bits.u(3, slot).bits("0");
    }
    bits
}

#[test]
fn profiles_control_depth_subsampling_and_the_extra_reserved_bit() {
    for (profile, colors, space, depth, layout, range) in [
        (0, "010 0", 2, 8, Layout::Yuv420, Range::Limited),
        (1, "001 1 01 0", 1, 8, Layout::Yuv440, Range::Full),
        (1, "010 0 00 0", 2, 8, Layout::Yuv444, Range::Limited),
        (1, "111 0", 7, 8, Layout::Yuv444, Range::Full),
        (2, "1 101 0", 5, 12, Layout::Yuv420, Range::Limited),
        (3, "0 001 0 10 0", 1, 10, Layout::Yuv422, Range::Limited),
        (3, "1 111 0", 7, 12, Layout::Yuv444, Range::Full),
    ] {
        let data = Put::key(profile, colors)
            .size(73, 41)
            .bits("1")
            .size(65_536, 1)
            .finish("0");
        let mut headers = Headers::new();
        let first = frame(&mut headers, &data);
        let image = first.image;
        let prefix = &data[..Image::KEYFRAME_PREFIX];
        assert_eq!(Image::keyframe(prefix), Ok(Some(image)));
        assert_eq!(Image::keyframe(&data), Ok(Some(image)));
        let end = if profile == 3 && space != 7 { 6 } else { 5 };
        let config = ColorConfig::keyframe(&data[..end]).unwrap().unwrap();
        assert_eq!(config.profile, image.profile);
        assert_eq!(config.color_space, space);
        assert_eq!(image.color_space, space);
        assert_eq!(
            (config.depth, config.layout, config.range),
            (depth, layout, range)
        );
        assert_eq!(ColorConfig::keyframe(&data), Ok(Some(config)));
        for short in 0..end {
            assert_eq!(ColorConfig::keyframe(&data[..short]), Err(Error::Short));
        }
        assert_eq!(u32::from(image.profile), profile);
        assert_eq!((image.render_width, image.render_height), (65_536, 1));
        let f = image.format;
        assert_eq!(
            (f.width, f.height, f.luma_bits, f.layout, f.color.range),
            (73, 41, depth, layout, range)
        );
        if layout == Layout::Yuv444 {
            assert_eq!(f.color.matrix, u8::from(space != 7));
        }
        if matches!(layout, Layout::Yuv420 | Layout::Yuv422) {
            assert_eq!(f.siting, Siting::TopLeft);
        }
        assert_eq!(first.kind, FrameKind::Key);
        assert_eq!(first.context(), 0);
        assert!(first.quantizer.is_lossless());
        for slot in 0..8 {
            assert_eq!(headers.slot(slot), Some(image));
        }
        let again = Put::profile(profile).bits("1 111").bytes(&[0, 0]);
        let next = headers.read(&again).unwrap();
        assert!(matches!(next, Header::Again { slot: 7, .. }));
        assert_eq!(next.image(), &image);
    }
}

#[test]
fn a_keyframe_prefix_needs_no_tile_or_references() {
    let mut data = key(1920, 1080).bytes(&[]);
    assert!(data.len() < Image::KEYFRAME_PREFIX);
    let image = Image::keyframe(&data).unwrap().unwrap();
    assert_eq!((image.format.width, image.format.height), (1920, 1080));
    for end in 0..data.len() {
        assert_eq!(Image::keyframe(&data[..end]), Err(Error::Short));
    }
    // A hidden keyframe, then a bad sync code.
    data[0] &= !2;
    assert_eq!(Image::keyframe(&data), Ok(Some(image)));
    data[2] ^= 1;
    assert_eq!(Image::keyframe(&data), Err(Error::Value("frame sync code")));

    for first in [0x88, 0x86, 0x84] {
        assert_eq!(Image::keyframe(&[first]), Ok(None));
        assert_eq!(ColorConfig::keyframe(&[first]), Ok(None));
    }
    assert_eq!(Image::keyframe(&[0xb8]), Err(Error::Value("reserved_zero")));
    assert_eq!(Image::keyframe(&[0]), Err(Error::Value("frame_marker")));
}

#[test]
fn invalid_colors_and_nonzero_padding_are_refused() {
    for (profile, colors) in [
        (0, "111"),
        (1, "010 0 11 0"),
        (3, "1 111 1"),
        (3, "0 001 0 10 1"),
        (2, "0 111"),
    ] {
        let bytes = Put::key(profile, colors).size(8, 8).bits("0").finish("0");
        assert!(matches!(Headers::new().read(&bytes), Err(Error::Value(_))));
        assert!(matches!(Image::keyframe(&bytes), Err(Error::Value(_))));
        assert!(matches!(
            ColorConfig::keyframe(&bytes),
            Err(Error::Value(_))
        ));
    }
    let mut headers = Headers::new();
    assert_eq!(headers.read(&[0xb8]), Err(Error::Value("reserved_zero")));
    assert_eq!(headers.read(&[0x88]), Err(Error::NoReference));
    assert_eq!(headers.read(&[0x88, 1]), Err(Error::Value("padding_bit")));
    assert_eq!(headers.read(&[0xb4, 1]), Err(Error::Value("trailing bits")));
    let mut data = key(1, 1).finish("0");
    *data.last_mut().unwrap() = 0xc7;
    assert_eq!(headers.read(&data), Err(Error::Value("superframe marker")));
}

#[test]
fn a_redisplay_does_not_become_the_previous_coded_frame() {
    let mut headers = Headers::new();
    let bytes = key(64, 64).finish("0");
    let first = frame(&mut headers, &bytes);
    let hidden = inter(false, 0, 2)
        .bits("000")
        .size(127, 95)
        .bits("0 1 1")
        .finish("0");
    let predicted = inter(true, 1, 1).bits("1 0 1 1").finish("0");

    // A failed read cannot replace even the slots whose refresh bits were present.
    for end in 0..hidden.len() {
        assert!(headers.read(&hidden[..end]).is_err());
        assert_eq!(headers.slot(1), Some(first.image));
    }
    let changed = frame(&mut headers, &hidden);
    assert!(!changed.is_shown);
    assert_eq!(changed.image.format.width, 127);
    assert_eq!(headers.read(&[0x88]).unwrap().image(), &first.image);
    let shown = frame(&mut headers, &predicted);
    assert_eq!(shown.image, changed.image);
    assert!(!shown.uses_previous_motion);
    assert_eq!(headers.read(&[0x8f]).unwrap().image(), &first.image);
    let next = frame(&mut headers, &predicted);
    assert!(next.uses_previous_motion);
}

#[test]
fn error_resilience_clears_mixed_sign_biases_after_reading_them() {
    let mut headers = Headers::new();
    frame(&mut headers, &key(32, 32).finish("0"));
    for resilient in [true, false] {
        let start = if resilient { "0 1 1 1" } else { "0 1 1 0 00" };
        let bits = Put::profile(0)
            .bits(start)
            .u(8, 1)
            .bits("0000 0010 0101 1 0 0 1");
        let bytes = if resilient {
            bits.bits("11  000000 000 0  00000000 000  0 0")
                .u(16, 1)
                .bytes(&[0, 0])
        } else {
            bits.finish("0")
        };
        let read = frame(&mut headers, &bytes);
        let FrameKind::Inter(inter) = read.kind else {
            panic!()
        };
        let refs = inter.references;
        assert_eq!(refs.map(|r| r.sign_bias), [false, false, true]);
        assert_eq!(refs.map(|r| r.is_forward), [false, false, !resilient]);
        assert_eq!(read.context(), 0);
    }
}

#[test]
fn a_sequence_can_begin_with_an_intra_only_frame_if_its_context_is_ready() {
    let intra = |reset| {
        Put::profile(0)
            .bits("0 1 0 0 1")
            .u(2, reset)
            .u(24, 0x0049_8342)
            .u(8, 2)
            .size(63, 63)
            .bits("0")
            .finish("0")
    };
    let mut headers = Headers::new();
    assert_eq!(headers.read(&intra(1)), Err(Error::NoContext));
    assert_eq!(headers.slot(1), None);
    let bytes = intra(2);
    let first = frame(&mut headers, &bytes);
    assert_eq!(first.kind, FrameKind::IntraOnly);
    assert_eq!(first.reset_mask(), 1);
    assert_eq!(first.image.color_space, 1);
    assert!(headers.read(&[0x89]).unwrap().is_shown());
    assert_eq!(headers.read(&[0x88]), Err(Error::NoReference));
    let missing = inter(true, 0, 255).bits("1 0 0 1").finish("0");
    assert_eq!(headers.read(&missing), Err(Error::NoReference));
}

#[test]
fn tiles_are_sized_big_endian_and_split_at_whole_superblocks() {
    // Two tile columns across nine superblocks. Only the last row of tiles has any blocks.
    let mut data = key(513, 3).finish("1 11");
    data.pop();
    for _ in 0..7 {
        data.extend([0, 0, 0, 1, 0]);
    }
    data.push(0);
    let mut headers = Headers::new();
    let decoded = frame(&mut headers, &data);
    assert_eq!(decoded.tiles.dimensions(), (2, 4));
    assert_eq!(decoded.compressed, [0]);
    for (n, tile) in decoded.tiles.enumerate() {
        assert_eq!(tile.columns, if n % 2 == 0 { 0..32 } else { 32..65 });
        assert_eq!(tile.rows, if n < 6 { 0..0 } else { 0..1 });
        assert_eq!(tile.data, [0]);
    }
    let end = data.len();
    assert_eq!(headers.read(&data[..end - 1]), Err(Error::Short));
    data[end - 6..end - 2].fill(0);
    assert_eq!(headers.read(&data), Err(Error::Value("tile_size")));
    data[end - 6..end - 2].fill(255);
    assert_eq!(headers.read(&data), Err(Error::Short));
}

#[test]
fn deltas_and_segments_persist_until_an_independent_header() {
    let mut headers = Headers::new();
    let data = key(16, 16)
        .bits("1 0 11")
        // Filter strength 32, sharpness 7, changed reference and mode deltas.
        .bits("100000 111 1 1  1 000101 1  0 0 0  0 1 000111 0")
        .bits("11111111 1 1001 1  1 1111 0  0")
        // Segmentation, updated map, prediction probabilities, first segment only.
        .bits("1 1  1 00101010 000000  1 000  1 0")
        .bits("1 11111111 1  1 010010 0  1 11  1")
        .u(28, 0)
        .bits("0")
        .u(16, 1)
        .bytes(&[0, 0]);
    let first = frame(&mut headers, &data);
    assert_eq!(first.selected, 3);
    assert_eq!(first.context(), 0);
    assert_eq!(first.filter.reference, [-5, 0, -1, -1]);
    assert_eq!(first.filter.mode, [0, 7]);
    assert_eq!(
        (first.quantizer.luma_dc, first.quantizer.chroma_dc),
        (-9, 15)
    );
    assert_eq!(first.segmentation.tree.unwrap()[0], 42);
    assert_eq!(first.segmentation.prediction.unwrap(), [255; 3]);
    let segment = first.segmentation.segments[0];
    assert_eq!(
        (
            segment.quantizer,
            segment.filter,
            segment.reference,
            segment.is_skipped
        ),
        (Some(-255), Some(18), Some(3), true)
    );

    let predicted = inter(true, 0, 0).bits("1 0 0 1").finish("0");
    let next = frame(&mut headers, &predicted);
    assert!(!next.segmentation.is_enabled);
    assert_eq!(next.segmentation.segments[0], segment);
    assert_eq!(next.filter.reference, first.filter.reference);
    let data = key(64, 64).finish("0");
    let reset = frame(&mut headers, &data);
    assert_eq!(reset.segmentation.segments[0].quantizer, None);
    assert_eq!(reset.filter.reference, [1, 0, -1, -1]);
}
