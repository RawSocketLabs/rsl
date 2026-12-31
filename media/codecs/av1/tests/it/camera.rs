//! Large scale tiles with caller-owned anchors, without an encoder or an archive.

use std::sync::Arc;

use media_av1::{Decoder, Error, Layer, Unit, Units};
use media_picture::{Edges, Format, Frame, Layout, Picture};

use crate::put::{FRAME, FRAME_HEADER, Put, SEQUENCE, TILE_LIST};

fn unit(bytes: &[u8]) -> Unit<'_> {
    Units::new(bytes).next().unwrap().unwrap()
}

/// Two rows of superblocks with order hints and post-processing disabled.
fn decoder(most: u64, width: u32) -> Decoder {
    let sequence = Put::new()
        .bits("000 0 0  0 0 00000")
        .u(12, 0x101)
        .u(5, 0)
        .bits("1010 0111")
        .u(11, width - 1)
        .u(8, 127)
        .bits("0")
        .bits("0 0 0  0 0 0 0  0  0 0  0 0 0")
        .bits("0 0 0 0 00 0 0")
        .unit(SEQUENCE);
    let mut decoder = Decoder::new(most);
    decoder.push(&unit(&sequence), None).unwrap();
    decoder
}

/// An inter frame with no saved state, no adaptive probabilities and one tile per superblock.
fn header(primary: u32, refreshes: u32) -> Vec<u8> {
    with_tiles(primary, refreshes, "1 1 1 00 00")
}

fn with_tiles(primary: u32, refreshes: u32, tiles: &str) -> Vec<u8> {
    Put::new()
        .bits("0 01 1 0 1 0")
        .u(3, primary)
        .u(8, refreshes)
        .u(21, 0)
        .bits("0 0 1 0")
        .bits(tiles)
        .u(8, 100)
        .bits("0 0 0 0  0 0")
        .bits("000000 000000 000 0  0 0 0  0000000")
        .unit(FRAME_HEADER)
}

#[test]
fn camera_uses_external_dimensions_even_when_last_supplies_the_tables() {
    let mut decoder = decoder(1 << 24, 2048);
    let independent = with_tiles(7, 0, "1 10 1 00 00");
    let primary = with_tiles(0, 0, "1 10 1 00 00");
    assert_eq!(
        decoder
            .camera(&unit(&independent))
            .unwrap()
            .tile_format()
            .width,
        1024
    );

    // A 64x64 keyframe in every slot. A 2048-wide normal frame cannot use it for prediction.
    let key = Put::new()
        .bits("0 00 1 1 1")
        .u(11, 63)
        .u(8, 63)
        .bits("0 1")
        .u(8, 100)
        .bits("0 0 0 0  0 0")
        .bits("000000 000000 000 0 0 0")
        .unit_with(FRAME, &[3, 88]);
    decoder.push(&unit(&key), None).unwrap();
    let shown = decoder.next_picture().unwrap();
    assert!(!shown.is_damaged);
    assert_eq!(shown.picture.format().width, 64);
    for bytes in [&independent, &primary] {
        let camera = decoder.camera(&unit(bytes)).unwrap();
        assert_eq!(camera.tile_format().width, 1024);
    }
    assert_eq!(
        decoder.push(&unit(&independent), None),
        Err(Error::Value("frame size"))
    );
}

/// Every plane, anchor and source tile can be told apart.
fn anchor(start: u8) -> Picture {
    let format = Format::new(128, 128, Layout::Yuv420, 8);
    let mut frame = Frame::new(format, Edges::default(), 1 << 16).unwrap();
    for (plane, value) in (0..3).zip([start, start + 10, start + 20]) {
        let side = if plane == 0 { 64 } else { 32 };
        for (y, row) in frame.stored_mut(plane).rows_mut().enumerate() {
            let left = if y < side { value } else { value + 2 };
            row[..side].fill(left);
            row[side..].fill(left + 1);
        }
    }
    frame.into()
}

/// A sparse 2 by 2 output with the same source position in two different anchors.
/// Both entries consist of one inter block copying `LAST_FRAME` with no residual.
fn list() -> Vec<u8> {
    Put::new().unit_with(
        TILE_LIST,
        &[1, 1, 0, 1, 0, 1, 1, 0, 1, 4, 226, 1, 1, 1, 0, 1, 4, 226],
    )
}

fn assert_tile(tile: &Picture, start: u8) {
    let Picture::Eight(frame) = tile else {
        panic!()
    };
    assert_eq!((frame.format().width, frame.format().height), (64, 64));
    for (plane, expected) in (0..3).zip([start, start + 10, start + 20]) {
        let side = if plane == 0 { 64 } else { 32 };
        assert_eq!(frame.plane(plane).rows().len(), side);
        for row in frame.plane(plane).rows() {
            assert_eq!(row, vec![expected; side]);
        }
    }
}

#[test]
fn tiles_can_be_read_in_any_order_and_again_after_an_error() {
    let mut decoder = decoder(1 << 20, 128);
    let anchors = [anchor(40), anchor(90)];
    let bytes = list();
    let mut camera = decoder.camera(&unit(&header(7, 0))).unwrap();
    let mut entries = camera.list(&unit(&bytes)).unwrap().unwrap();
    assert_eq!(entries.dimensions(), (2, 2));
    assert_eq!(camera.tile_format().width, 64);
    let second = entries.clone().nth(1).unwrap();
    assert_eq!(second.destination, (1, 0));
    assert_tile(&camera.decode(&second, &anchors).unwrap(), 93);

    let mut broken = second;
    let mut padded = vec![0; 65_537];
    padded[..2].copy_from_slice(second.data);
    broken.data = &padded;
    assert!(matches!(
        camera.decode(&broken, &anchors),
        Err(Error::Value("camera tile length"))
    ));
    broken.data = &padded[..65_536];
    assert_tile(&camera.decode(&broken, &anchors).unwrap(), 93);
    broken.data = &[0];
    assert!(camera.decode(&broken, &anchors).is_err());
    let Picture::Eight(frame) = &anchors[1] else {
        panic!()
    };
    assert_eq!(Arc::strong_count(frame), 1);
    let mut first = entries.next().unwrap();
    assert_tile(&camera.decode(&first, &anchors).unwrap(), 43);
    first.row = 0;
    assert_tile(&camera.decode(&first, &anchors).unwrap(), 41);
    first.column = 0;
    assert_tile(&camera.decode(&first, &anchors).unwrap(), 40);
    assert_tile(&camera.decode(&second, &anchors).unwrap(), 93);

    // Ordinary decoding still needs references. A camera never fills the normal slots.
    assert_eq!(decoder.push(&unit(&bytes), None), Err(Error::TileList));
    assert_eq!(
        decoder.push(&unit(&header(7, 0)), None),
        Err(Error::NoReference)
    );
}

#[test]
fn source_index_and_plane_storage_are_checked_before_prediction() {
    let mut decoder = decoder(1 << 20, 128);
    let mut camera = decoder.camera(&unit(&header(7, 0))).unwrap();
    let mut bytes = list();
    let mut entry = camera.list(&unit(&bytes)).unwrap().unwrap().next().unwrap();
    assert!(matches!(
        camera.decode(&entry, &[]),
        Err(Error::NoReference)
    ));
    let bad = Frame::<u16>::new(*anchor(0).format(), Edges::default(), 1 << 16).unwrap();
    assert!(matches!(
        camera.decode(&entry, &[bad.into()]),
        Err(Error::Value("anchor format"))
    ));
    entry.column = 2;
    assert!(camera.decode(&entry, &[anchor(0)]).is_err());

    // Invalid second entry in a selected list, ignored on an excluded layer.
    bytes[14] = 2;
    let mut bad = unit(&bytes);
    assert!(camera.list(&bad).is_err());
    bad.layer = Some(Layer {
        temporal: 1,
        spatial: 0,
    });
    assert!(camera.list(&bad).unwrap().is_none());

    // The layer of a unit is public and can be supplied by the application.
    bad.layer = Some(Layer {
        temporal: 0,
        spatial: u8::MAX,
    });
    assert!(camera.list(&bad).unwrap().is_none());
    bad.layer = Some(Layer {
        temporal: u8::MAX,
        spatial: 0,
    });
    assert!(camera.list(&bad).unwrap().is_none());
}

#[test]
fn header_limits_apply_before_reading_any_tile() {
    let mut decoder = decoder(1 << 20, 128);
    assert_eq!(
        decoder.camera(&unit(&header(0, 0))).unwrap_err(),
        Error::NoReference
    );
    assert_eq!(
        decoder.camera(&unit(&header(7, 1))).unwrap_err(),
        Error::Value("camera frame")
    );
    assert_eq!(
        self::decoder(1, 128)
            .camera(&unit(&header(7, 0)))
            .unwrap_err(),
        Error::OverLimit(1)
    );
    assert_eq!(
        self::decoder(1 << 20, 127)
            .camera(&unit(&header(7, 0)))
            .unwrap_err(),
        Error::Value("camera tile size")
    );
}
