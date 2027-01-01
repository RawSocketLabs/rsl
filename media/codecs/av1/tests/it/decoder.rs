//! Which pictures come out of a stream, and when.

use media_av1::{Decoder, Error, FrameKind, Header, Layer, Unit, Units};
use media_picture::Picture;

use crate::frames::{Shot, again, grain_sequence, sequence};
use crate::put::{DELIMITER, FRAME, FRAME_HEADER, Put, SEQUENCE, TILES};

/// Tiles of 64x64 samples that have the same brightness everywhere: 126, 129 and 130. Without values it is 128, as in
/// what could not be decoded.
const DARK: [u8; 2] = [0x03, 0x58];
const LIGHT: [u8; 2] = [0x00, 0xA0];
const LIGHTER: [u8; 2] = [0x03, 0x48];

/// One inter block that predicts its 64x64 samples from the first reference, with no residual.
const PREDICTED: [u8; 2] = [0x04, 0xE2];

/// A frame of one tile.
fn frame(shot: Shot, tile: [u8; 2]) -> Vec<u8> {
    shot.put().unit_with(FRAME, &tile)
}

fn delimiter() -> Vec<u8> {
    Put::new().unit_with(DELIMITER, &[])
}

/// Four tiles next to each other, with sizes of 2 bytes.
const FOUR: Shot = Shot {
    tiles: "1 11 10 01",
    ..Shot::KEY
};

/// Some of them, from number `first` on.
fn tiles(first: u32, tiles: &[&[u8]]) -> Vec<u8> {
    let last = first + u32::try_from(tiles.len()).unwrap() - 1;
    let mut bytes = Vec::new();
    for (number, tile) in (first..).zip(tiles) {
        if number < last {
            bytes.extend([u8::try_from(tile.len()).unwrap() - 1, 0]);
        }
        bytes.extend(*tile);
    }
    let numbers = Put::new().bits("1").u(2, first).u(2, last);
    numbers.unit_with(TILES, &bytes)
}

/// A decoder that has read a sequence of so many columns of 64 samples.
fn started(columns: u32, layers: u32) -> Decoder {
    let mut decoder = Decoder::new(1 << 20);
    push(&mut decoder, &sequence(columns, layers).unit(SEQUENCE), 0).unwrap();
    decoder
}

/// Decodes a unit.
fn push(decoder: &mut Decoder, unit: &[u8], time: i64) -> Result<(), Error> {
    let mut units = Units::new(unit);
    let result = decoder.push(&units.next().unwrap().unwrap(), Some(time));
    assert!(units.next().is_none());
    result
}

/// What there is to show: the time, the brightness of every 64th sample of the first row, and whether it is damaged.
fn shown(decoder: &mut Decoder) -> Vec<(i64, Vec<u8>, bool)> {
    let mut all = Vec::new();
    while let Some(shown) = decoder.next_picture() {
        let Picture::Eight(picture) = &shown.picture else {
            panic!("samples of 16 bits");
        };
        let row = picture.plane(0).row(0).iter().step_by(64);
        all.push((
            shown.time.unwrap(),
            row.copied().collect(),
            shown.is_damaged,
        ));
    }
    all
}

#[test]
fn a_picture_is_ready_with_its_last_tile() {
    let mut decoder = started(4, 0);
    push(&mut decoder, &FOUR.unit(), 7).unwrap();
    push(&mut decoder, &tiles(0, &[&DARK, &LIGHT, &LIGHTER]), 8).unwrap();
    assert_eq!(shown(&mut decoder), []);
    push(&mut decoder, &tiles(3, &[&DARK]), 9).unwrap();
    // The time is that of its header.
    let picture = (7, vec![126, 129, 130, 126], false);
    assert_eq!(shown(&mut decoder), [picture]);
    decoder.finish();
    assert_eq!(shown(&mut decoder), []);
}

#[test]
fn tiles_that_are_lost_or_broken_are_gray() {
    // Whatever ends the frame, the picture comes with it.
    let ends = [
        Some(delimiter()),
        Some(sequence(5, 0).unit(SEQUENCE)),
        Some(FOUR.unit()),
        None,
    ];
    for end in ends {
        let mut decoder = started(4, 0);
        push(&mut decoder, &FOUR.unit(), 1).unwrap();
        push(&mut decoder, &tiles(0, &[&DARK, &LIGHT]), 1).unwrap();
        match end {
            Some(unit) => push(&mut decoder, &unit, 2).unwrap(),
            None => decoder.finish(),
        }
        let picture = (1, vec![126, 129, 128, 128], true);
        assert_eq!(shown(&mut decoder), [picture]);
    }

    // The others are there if the end of one is not where it should be, or if one has no block.
    let mut decoder = started(4, 0);
    push(&mut decoder, &FOUR.unit(), 1).unwrap();
    let broken = tiles(0, &[&LIGHT, &[0xFF], &DARK, &LIGHTER]);
    let error = push(&mut decoder, &broken, 1).unwrap_err();
    assert_eq!(error, Error::Short);
    let picture = (1, vec![129, 128, 126, 130], true);
    assert_eq!(shown(&mut decoder), [picture]);

    // After a size that can't be, nothing is known of the rest.
    push(&mut decoder, &FOUR.unit(), 1).unwrap();
    let mut cut = tiles(0, &[&LIGHT, &DARK, &DARK, &LIGHTER]);
    // Before it are the numbers of the unit, a size and a tile.
    cut[3 + 4] = 0xFF;
    push(&mut decoder, &cut, 1).unwrap_err();
    let picture = (1, vec![129, 128, 128, 128], true);
    assert_eq!(shown(&mut decoder), [picture]);
}

/// What was decoded before a tile breaks stays, but nothing of the superblock in which it does.
#[test]
fn a_tile_is_gray_from_where_it_breaks() {
    let whole = Shot {
        tiles: "1 0",
        ..Shot::KEY
    };
    for (columns, shot, bytes, complete) in [
        (4, whole, &DARK[..], 1),
        (4, whole, &[0x3D][..], 0),
        (1, Shot::KEY, &[0x3D][..], 0),
    ] {
        let mut decoder = started(columns, 0);
        let unit = shot.put().unit_with(FRAME, bytes);
        assert_eq!(push(&mut decoder, &unit, 1), Err(Error::Short));
        let shown = decoder.next_picture().unwrap();
        let Picture::Eight(picture) = &shown.picture else {
            panic!("samples of 16 bits");
        };
        for (plane, side) in [(0, 64), (1, 32), (2, 32)] {
            for row in picture.plane(plane).rows() {
                assert!(row[complete * side..].iter().all(|sample| *sample == 128));
            }
        }
        if complete == 1 {
            assert_eq!(picture.plane(0).row(0)[0], 126);
        }
        assert!(shown.is_damaged);
    }
}

#[test]
fn a_frame_that_is_refused_is_reported_once() {
    let mut decoder = started(4, 0);
    push(&mut decoder, &FOUR.unit(), 1).unwrap();
    push(&mut decoder, &tiles(0, &[&DARK, &DARK, &DARK, &DARK]), 1).unwrap();
    assert_eq!(shown(&mut decoder).len(), 1);

    // The order hint invalidates the one slot all seven references use.
    let inter = Shot {
        is_resilient: true,
        hints: [3, 0, 0, 0, 0, 0, 0, 0],
        tiles: FOUR.tiles,
        ..Shot::INTER
    };
    let error = push(&mut decoder, &inter.unit(), 2).unwrap_err();
    assert_eq!(error, Error::NoReference);
    push(&mut decoder, &tiles(0, &[&DARK, &DARK, &DARK, &DARK]), 2).unwrap();
    assert_eq!(shown(&mut decoder), []);
}

/// The old slot supplies the prediction even when the new frame will replace it.
#[test]
fn a_hidden_prediction_replaces_its_own_reference() {
    for (tile, level) in [(DARK, 126), (LIGHTER, 130)] {
        let mut decoder = started(1, 0);
        push(&mut decoder, &frame(Shot::KEY, tile), 0).unwrap();
        let hidden = Shot {
            primary: 0,
            is_shown: false,
            refreshes: 0b11,
            ..Shot::INTER
        };
        push(&mut decoder, &frame(hidden, PREDICTED), 1).unwrap();
        assert_eq!(shown(&mut decoder), [(0, vec![level], false)]);
        for slot in [1, 0, 1] {
            push(&mut decoder, &again(slot).unit(FRAME_HEADER), 2).unwrap();
            assert_eq!(shown(&mut decoder), [(2, vec![level], false)]);
        }
    }
}

/// An independent primary context cannot make the samples of a lost reference good again.
#[test]
fn a_picture_predicted_from_lost_samples_is_damaged() {
    let mut decoder = started(1, 0);
    push(&mut decoder, &Shot::KEY.unit(), 0).unwrap();
    push(&mut decoder, &delimiter(), 1).unwrap();
    assert_eq!(shown(&mut decoder), [(0, vec![128], true)]);
    push(&mut decoder, &frame(Shot::INTER, PREDICTED), 2).unwrap();
    assert_eq!(shown(&mut decoder), [(2, vec![128], true)]);
    push(&mut decoder, &frame(Shot::KEY, LIGHT), 3).unwrap();
    assert_eq!(shown(&mut decoder), [(3, vec![129], false)]);
}

#[test]
fn a_hidden_frame_is_shown_when_the_stream_says_so() {
    let mut decoder = started(1, 0);
    let hidden = |refreshes, order_hint| Shot {
        is_shown: false,
        is_resilient: false,
        refreshes,
        order_hint,
        ..Shot::KEY
    };
    push(&mut decoder, &frame(Shot::KEY, DARK), 0).unwrap();
    push(&mut decoder, &frame(hidden(0b0110, 1), LIGHT), 1).unwrap();
    push(&mut decoder, &frame(hidden(0b0100, 2), LIGHTER), 2).unwrap();
    assert_eq!(shown(&mut decoder), [(0, vec![126], false)]);

    // The time is that of the unit that shows it.
    let show = |slot| again(slot).unit(FRAME_HEADER);
    push(&mut decoder, &show(2), 3).unwrap();
    assert_eq!(shown(&mut decoder), [(3, vec![130], false)]);

    // Shown again, a keyframe takes the place of all others, and that is possible only once.
    let error = push(&mut decoder, &show(1), 4).unwrap_err();
    assert_eq!(error, Error::Value("frame_to_show_map_idx"));

    // Nothing is left after the end.
    decoder.finish();
    push(&mut decoder, &sequence(1, 0).unit(SEQUENCE), 6).unwrap();
    let error = push(&mut decoder, &show(2), 6).unwrap_err();
    assert_eq!(error, Error::NoReference);
}

/// Of several layers, the best one that is there is shown, once for each time.
#[test]
fn the_best_layer_is_shown() {
    let layer = |spatial, tile: [u8; 2]| {
        let put = Shot::KEY.put().layer(0, spatial);
        put.unit_with(FRAME, &tile)
    };
    // Two layers of the same size.
    let mut decoder = started(1, 0x301);
    let mut stream = |units: &[Vec<u8>], time| {
        for unit in units {
            push(&mut decoder, unit, time).unwrap();
        }
        shown(&mut decoder)
    };
    let both = [delimiter(), layer(0, DARK), layer(1, LIGHT)];
    assert_eq!(stream(&both, 1), [(1, vec![129], false)]);

    // That there is no better one is known only when the next time starts.
    assert_eq!(stream(&[delimiter(), layer(0, DARK)], 2), []);
    let next = stream(&both, 3);
    assert_eq!(next, [(2, vec![126], false), (3, vec![129], false)]);

    // Without delimiters, the time tells them apart.
    assert_eq!(stream(&[layer(0, LIGHTER)], 4), []);
    let next = stream(&[layer(1, LIGHT)], 5);
    assert_eq!(next, [(4, vec![130], false), (5, vec![129], false)]);
    assert_eq!(stream(&[layer(0, LIGHTER)], 6), []);
    decoder.finish();
    assert_eq!(shown(&mut decoder), [(6, vec![130], false)]);
}

/// An intra-only frame can be shown any number of times, even in another layer.
const REPEATABLE: Shot = Shot {
    kind: FrameKind::IntraOnly,
    refreshes: 1,
    ..Shot::KEY
};

#[test]
fn showing_an_earlier_frame_uses_the_layer_that_shows_it() {
    let mut decoder = started(1, 0x301);
    let first = REPEATABLE.put().layer(0, 0).unit_with(FRAME, &DARK);
    push(&mut decoder, &first, 7).unwrap();
    assert_eq!(shown(&mut decoder), []);
    push(&mut decoder, &again(0).layer(0, 1).unit(FRAME_HEADER), 7).unwrap();
    decoder.finish();
    assert_eq!(shown(&mut decoder), [(7, vec![126], false)]);
}

#[test]
fn every_shown_layer_can_be_taken_separately() {
    let mut decoder = started(1, 0x303).all_layers();
    let first = REPEATABLE.put().layer(1, 0).unit_with(FRAME, &DARK);
    let higher = again(0).layer(1, 1).unit(FRAME_HEADER);
    let excluded = again(0).layer(1, 2).unit(FRAME_HEADER);
    for (spatial, unit) in [(0, first), (1, higher)] {
        push(&mut decoder, &unit, 7).unwrap();
        let picture = decoder.next_picture().unwrap();
        assert_eq!(picture.time, Some(7));
        assert_eq!(
            picture.layer,
            Layer {
                temporal: 1,
                spatial
            }
        );
        assert!(!picture.is_damaged);
    }
    push(&mut decoder, &excluded, 7).unwrap();
    decoder.finish();
    assert!(decoder.next_picture().is_none());
}

#[test]
fn selecting_all_layers_releases_the_waiting_picture() {
    let mut decoder = started(1, 0x301);
    let first = Shot::KEY.put().layer(0, 0).unit_with(FRAME, &DARK);
    push(&mut decoder, &first, 7).unwrap();
    assert_eq!(shown(&mut decoder), []);
    let mut decoder = decoder.all_layers();
    assert_eq!(shown(&mut decoder), [(7, vec![126], false)]);
}

#[test]
fn a_packet_ends_without_losing_the_frame_or_its_display_size() {
    let mut decoder = started(1, 0x301);
    let first = REPEATABLE
        .with_render(Some((80, 60)))
        .layer(0, 0)
        .unit_with(FRAME, &DARK);
    let mut headers = decoder.headers().clone();
    let header = headers.read(&Units::new(&first).next().unwrap().unwrap());
    let Ok(Some(Header::New(frame))) = header else {
        panic!("expected a new frame");
    };
    let next = again(0).layer(0, 0).unit(FRAME_HEADER);

    // Reading ahead changed only the copy.
    let unit = Units::new(&next).next().unwrap().unwrap();
    let error = decoder.headers().clone().read(&unit).unwrap_err();
    assert_eq!(error, Error::NoReference);
    for (time, packet) in [(7, first), (8, next)] {
        push(&mut decoder, &packet, time).unwrap();
        assert!(decoder.next_picture().is_none());
        decoder.push(&Unit::DELIMITER, None).unwrap();
        let shown = decoder.next_picture().unwrap();
        assert_eq!(shown.time, Some(time));
        assert_eq!(shown.size, frame.size);
        assert_eq!(
            (shown.size.render_width, shown.size.render_height),
            (80, 60)
        );
        assert_eq!((shown.size.width, shown.size.height), (64, 64));
        assert!(!shown.is_damaged);
    }
}

#[test]
fn tiles_need_their_own_layers_header() {
    let mut decoder = started(1, 0x303);
    let first = Shot::KEY.put().layer(0, 0).unit(FRAME_HEADER);
    push(&mut decoder, &first, 7).unwrap();
    for other in [Put::new(), Put::new().layer(0, 1), Put::new().layer(1, 0)] {
        let wrong = other.unit_with(TILES, &LIGHT);
        assert_eq!(push(&mut decoder, &wrong, 7), Err(Error::NoFrame));
    }

    // None advanced the tile number. Tiles outside the operating point are still skipped.
    let skipped = Put::new().layer(2, 0).unit_with(TILES, &LIGHT);
    push(&mut decoder, &skipped, 7).unwrap();
    let right = Put::new().layer(0, 0).unit_with(TILES, &DARK);
    push(&mut decoder, &right, 7).unwrap();
    push(&mut decoder, &first, 8).unwrap();
    assert_eq!(push(&mut decoder, &skipped, 8), Ok(()));
    decoder.finish();
    assert_eq!(
        shown(&mut decoder),
        [(7, vec![126], false), (8, vec![128], true)]
    );
}

#[test]
fn even_repeated_displays_fill_the_queue() {
    let mut decoder = started(1, 0);
    push(&mut decoder, &frame(REPEATABLE, LIGHT), 0).unwrap();
    let show = again(0).unit(FRAME_HEADER);
    for time in 1..8 {
        push(&mut decoder, &show, time).unwrap();
    }
    assert_eq!(push(&mut decoder, &show, 8), Err(Error::OutputFull));
    assert_eq!(decoder.next_picture().unwrap().time, Some(0));
    push(&mut decoder, &show, 8).unwrap();
    let expected: Vec<_> = (1..=8).map(|time| (time, vec![129], false)).collect();
    assert_eq!(shown(&mut decoder), expected);
}

/// A refused header must leave room to complete the old frame, even with a layer still waiting.
#[test]
fn a_full_queue_leaves_the_open_frame_alone() {
    let mut decoder = started(1, 0x301);
    let top = Shot::KEY.put().layer(0, 1).unit_with(FRAME, &DARK);
    for time in 0..6 {
        push(&mut decoder, &top, time).unwrap();
    }
    let low = Shot::KEY.put().layer(0, 0).unit_with(FRAME, &LIGHT);
    push(&mut decoder, &low, 6).unwrap();
    let header = Shot::KEY.put().layer(0, 1).unit(FRAME_HEADER);
    push(&mut decoder, &header, 7).unwrap();
    assert_eq!(push(&mut decoder, &top, 8), Err(Error::OutputFull));
    let last = Put::new().layer(0, 1).unit_with(TILES, &LIGHTER);
    push(&mut decoder, &last, 7).unwrap();
    let mut expected: Vec<_> = (0..6).map(|time| (time, vec![126], false)).collect();
    expected.extend([(6, vec![129], false), (7, vec![130], false)]);
    assert_eq!(shown(&mut decoder), expected);
    push(&mut decoder, &top, 8).unwrap();
    assert_eq!(shown(&mut decoder), [(8, vec![126], false)]);
}

#[test]
fn pictures_do_not_take_more_than_allowed() {
    // A 64x64 picture in 4:2:0. While decoding it, allow for a 36-byte block, its index and six colors per
    // 4x4 unit, plus one row of traces for each plane, with room for a transform beyond the edge.
    const BYTES: u64 = 64 * 64 * 3 / 2;
    const TABLES: u64 = 16 * 16 * (36 + 4 + 6 * 2) + 3 * (16 + 16);

    let read = |most, takes: bool| {
        let mut decoder = Decoder::new(most);
        push(&mut decoder, &sequence(1, 0).unit(SEQUENCE), 0).unwrap();
        for time in 0..4 {
            let result = push(&mut decoder, &frame(Shot::KEY, DARK), time);
            if let Err(error) = result {
                return (time, Err(error));
            }
            if takes {
                assert_eq!(shown(&mut decoder).len(), 1);
            }
        }
        (4, Ok(()))
    };
    let error = |most| Err(Error::OverLimit(most));
    let one = BYTES + TABLES;
    assert_eq!(read(one - 1, true), (0, error(one - 1)));
    assert_eq!(read(one, true), (1, error(one)));

    // The display copy is reserved before the tiles come. A grain header with no active plane
    // still needs only the reference, just like a frame that disables grain altogether.
    let with_grain = |most, header: Put| {
        let mut decoder = Decoder::new(most);
        push(&mut decoder, &grain_sequence(1, 0).unit(SEQUENCE), 0).unwrap();
        push(&mut decoder, &header.unit(FRAME_HEADER), 0)
    };
    let empty = Shot::KEY
        .put()
        .bits("1")
        .u(16, 7)
        .bits("0000 0  00 00 00 00  0 0");
    assert_eq!(with_grain(one, empty), Ok(()));
    assert_eq!(with_grain(one, Shot::KEY.put().bits("0")), Ok(()));
    let both = one + BYTES;
    assert_eq!(with_grain(both - 1, grain(Shot::KEY)), error(both - 1));
    assert_eq!(with_grain(both, grain(Shot::KEY)), Ok(()));

    // The last keyframe stays until the next one is complete.
    let two = one + BYTES;
    assert_eq!(read(two - 1, true), (1, error(two - 1)));
    assert_eq!(read(two, true), (4, Ok(())));

    // Those that nobody takes count too, but only once if they are in the slots as well.
    let four = one + 3 * BYTES;
    assert_eq!(read(four - 1, false), (3, error(four - 1)));
    assert_eq!(read(four, false), (4, Ok(())));

    // A lower layer keeps both its clean reference and its grain until a better one is ready.
    let layer = |spatial, tile: [u8; 2]| grain(Shot::KEY).layer(0, spatial).unit_with(FRAME, &tile);
    for (most, result, tile) in [(four - 1, error(four - 1), DARK), (four, Ok(()), LIGHT)] {
        let mut decoder = Decoder::new(most);
        push(&mut decoder, &grain_sequence(1, 0x301).unit(SEQUENCE), 0).unwrap();
        push(&mut decoder, &layer(0, DARK), 1).unwrap();
        assert!(decoder.next_picture().is_none());
        assert_eq!(push(&mut decoder, &layer(1, LIGHT), 1), result);
        decoder.finish();
        let display = brightness(&mut decoder, false);
        assert!(decoder.next_picture().is_none());

        // Compare with that layer shown on its own.
        push(&mut decoder, &layer(1, tile), 2).unwrap();
        assert_eq!(display, brightness(&mut decoder, false));
    }

    // Inter pictures keep one 6-byte displacement per 8x8 square. The next one also needs a projected
    // field and a 64x64 prediction. Refreshing all eight slots never holds eight copies of the field.
    let predicted = Shot {
        refreshes: 0xFF,
        ..Shot::INTER
    };
    let field = 8 * 8 * 6;
    let first = two + 64 * 64 * 4 + 2 * field;
    let next = first + field;
    for (most, count) in [(first - 1, 0), (first, 1), (next - 1, 1), (next, 4)] {
        let mut decoder = Decoder::new(most);
        push(&mut decoder, &sequence(1, 0).unit(SEQUENCE), 0).unwrap();
        push(&mut decoder, &frame(Shot::KEY, DARK), 0).unwrap();
        decoder.next_picture().unwrap();
        for time in 0..count {
            push(&mut decoder, &frame(predicted, PREDICTED), time).unwrap();
            assert_eq!(shown(&mut decoder), [(time, vec![126], false)]);
        }
        if count < 4 {
            assert_eq!(push(&mut decoder, &predicted.unit(), count), error(most));
        }
    }
}

/// A new sequence clears the slots of the old one.
#[test]
fn a_frame_that_is_gone_can_not_be_shown() {
    let hidden = Shot {
        is_shown: false,
        ..Shot::KEY
    };
    let mut decoder = started(1, 0);
    push(&mut decoder, &frame(hidden, DARK), 0).unwrap();
    // The same sequence again changes nothing, another one does.
    push(&mut decoder, &sequence(1, 0).unit(SEQUENCE), 0).unwrap();
    let mut other = started(1, 0);
    push(&mut other, &frame(hidden, DARK), 0).unwrap();
    push(&mut other, &sequence(2, 0).unit(SEQUENCE), 0).unwrap();
    let show = again(3).unit(FRAME_HEADER);
    assert_eq!(push(&mut decoder, &show, 1), Ok(()));
    assert_eq!(shown(&mut decoder), [(1, vec![126], false)]);
    assert_eq!(push(&mut other, &show, 1), Err(Error::NoReference));
}

/// A refused frame empties the slots that it would go to.
#[test]
fn a_refused_frame_can_not_be_shown_later() {
    let mut decoder = started(1, 0);
    push(&mut decoder, &frame(Shot::KEY, DARK), 0).unwrap();
    let within = Shot {
        is_resilient: true,
        hints: [3, 0, 0, 0, 0, 0, 0, 0],
        is_shown: false,
        refreshes: 0b10,
        ..Shot::INTER
    };
    assert_eq!(
        push(&mut decoder, &within.unit(), 1),
        Err(Error::NoReference)
    );
    let error = push(&mut decoder, &again(1).unit(FRAME_HEADER), 2).unwrap_err();
    assert_eq!(error, Error::NoReference);
}

/// One point gives luma grain of constant strength. No color grain or correlated neighbors.
fn grain(shot: Shot) -> Put {
    shot.put()
        .bits("1")
        .u(16, 12345)
        .bits("0001")
        .u(8, 0)
        .u(8, 200)
        .bits("0 0000 0000  00 00  00 00  1 0")
}

/// Visible luma samples of the next 8-bit picture.
fn brightness(decoder: &mut Decoder, damaged: bool) -> Vec<u8> {
    let shown = decoder.next_picture().unwrap();
    assert_eq!(shown.is_damaged, damaged);
    let Picture::Eight(canvas) = shown.picture else {
        panic!("expected 8 bits")
    };
    canvas.plane(0).rows().flatten().copied().collect()
}

#[test]
fn grain_belongs_to_the_display_and_never_the_prediction() {
    let mut decoder = Decoder::new(1 << 20);
    push(&mut decoder, &grain_sequence(1, 0).unit(SEQUENCE), 0).unwrap();
    push(&mut decoder, &grain(REPEATABLE).unit_with(FRAME, &DARK), 1).unwrap();
    let display = brightness(&mut decoder, false);
    assert!(display.iter().any(|&sample| sample != 126));
    for time in 2..=3 {
        push(&mut decoder, &again(0).unit(FRAME_HEADER), time).unwrap();
        assert_eq!(brightness(&mut decoder, false), display);
    }

    // Reuse the stored parameters, changing only the seed. The prediction is still constant.
    let inherited = Shot::INTER.put().bits("1").u(16, 54321).bits("0 000");
    push(&mut decoder, &inherited.unit_with(FRAME, &PREDICTED), 4).unwrap();
    assert_ne!(brightness(&mut decoder, false), display);
    let clean = Shot::INTER.put().bits("0");
    push(&mut decoder, &clean.unit_with(FRAME, &PREDICTED), 5).unwrap();
    assert_eq!(brightness(&mut decoder, false), vec![126; 64 * 64]);
}

#[test]
fn grain_preserves_missing_regions_but_runs_after_a_bad_end_mark() {
    let mut decoder = Decoder::new(1 << 20);
    push(&mut decoder, &grain_sequence(1, 0).unit(SEQUENCE), 0).unwrap();
    let open = grain(REPEATABLE);
    push(&mut decoder, &open.unit(FRAME_HEADER), 1).unwrap();
    push(&mut decoder, &delimiter(), 2).unwrap();
    assert_eq!(brightness(&mut decoder, true), vec![128; 64 * 64]);
    push(&mut decoder, &again(0).unit(FRAME_HEADER), 3).unwrap();
    assert_eq!(brightness(&mut decoder, true), vec![128; 64 * 64]);

    let extra = open.unit_with(FRAME, &[DARK[0], DARK[1], 1]);
    assert_eq!(
        push(&mut decoder, &extra, 4),
        Err(Error::Value("trailing_bit"))
    );
    let marked = brightness(&mut decoder, true);
    push(&mut decoder, &open.unit_with(FRAME, &DARK), 5).unwrap();
    assert_eq!(marked, brightness(&mut decoder, false));
}

#[test]
fn an_over_budget_display_still_restores_the_clean_keyframe() {
    const BYTES: u64 = 64 * 64 * 3 / 2;
    const MOST: u64 = BYTES * 8;
    let mut decoder = Decoder::new(MOST);
    push(&mut decoder, &grain_sequence(2, 0).unit(SEQUENCE), 0).unwrap();
    let hidden = Shot {
        is_shown: false,
        tiles: "1 1 0 00",
        ..Shot::KEY
    };
    // Tile group without explicit numbers, then a one-byte size and both tiles.
    let two = [0, 1, DARK[0], DARK[1], DARK[0], DARK[1]];
    push(&mut decoder, &grain(hidden).unit_with(FRAME, &two), 0).unwrap();

    // One large and one small reference, then five small displays. Slot 1 holds the small frame.
    let small = Shot {
        refreshes: 2,
        size: Some((64, 64)),
        ..REPEATABLE
    };
    push(&mut decoder, &grain(small).unit_with(FRAME, &LIGHT), 1).unwrap();
    let show = |slot| again(slot).unit(FRAME_HEADER);
    for time in 2..=5 {
        push(&mut decoder, &show(1), time).unwrap();
    }
    assert_eq!(push(&mut decoder, &show(1), 6), Err(Error::OverLimit(MOST)));

    // Restoring the large keyframe frees the small reference, leaving only half the space needed.
    assert_eq!(push(&mut decoder, &show(0), 7), Err(Error::OverLimit(MOST)));
    assert_eq!(shown(&mut decoder).len(), 5);

    // Slot 1 now has the large keyframe, despite the failed display.
    let from_restored = Shot {
        slots: Ok([1; 7]),
        size: Some((64, 64)),
        ..Shot::INTER
    };
    let unit = from_restored.put().bits("0").unit_with(FRAME, &PREDICTED);
    push(&mut decoder, &unit, 8).unwrap();
    assert_eq!(brightness(&mut decoder, false), vec![126; 64 * 64]);

    // The request was consumed. A second display of the same keyframe is invalid.
    assert_eq!(
        push(&mut decoder, &show(0), 9),
        Err(Error::Value("frame_to_show_map_idx"))
    );
}
