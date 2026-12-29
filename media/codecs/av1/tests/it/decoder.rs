//! Which pictures come out of a stream, and when.

use media_av1::{Decoder, Error, FrameKind, Units};
use media_picture::Picture;

use crate::frames::{Shot, again, sequence};
use crate::put::{DELIMITER, FRAME, FRAME_HEADER, Put, SEQUENCE, TILES};

/// Tiles of 64x64 samples that have the same brightness everywhere: 126, 129 and 130. Without values it is 128, as in
/// what could not be decoded.
const DARK: [u8; 2] = [0x03, 0x58];
const LIGHT: [u8; 2] = [0x00, 0xA0];
const LIGHTER: [u8; 2] = [0x03, 0x48];

/// How many bytes a picture of 64x64 samples takes, with a quarter as many samples of each color.
const BYTES: u64 = 64 * 64 * 3 / 2;

/// A keyframe of one tile.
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
    let mut decoder = started(4, 0);
    let whole = Shot {
        tiles: "1 0",
        ..Shot::KEY
    };
    let unit = whole.put().unit_with(FRAME, &[0x3D]);
    assert_eq!(push(&mut decoder, &unit, 1), Err(Error::Short));
    let shown = decoder.next_picture().unwrap();
    let Picture::Eight(picture) = &shown.picture else {
        panic!("samples of 16 bits");
    };
    for (plane, side) in [(0, 64), (1, 32), (2, 32)] {
        for row in picture.plane(plane).rows() {
            assert!(row[side..].iter().all(|sample| *sample == 128));
        }
    }
    assert_eq!(picture.plane(0).row(0)[0], 107);
    assert!(shown.is_damaged);
}

#[test]
fn a_frame_that_is_refused_is_reported_once() {
    let mut decoder = started(4, 0);
    push(&mut decoder, &FOUR.unit(), 1).unwrap();
    push(&mut decoder, &tiles(0, &[&DARK, &DARK, &DARK, &DARK]), 1).unwrap();
    assert_eq!(shown(&mut decoder).len(), 1);

    let inter = Shot {
        tiles: FOUR.tiles,
        ..Shot::INTER
    };
    let error = push(&mut decoder, &inter.unit(), 2).unwrap_err();
    assert_eq!(error, Error::Unsupported("frames that depend on others"));
    push(&mut decoder, &tiles(0, &[&DARK, &DARK, &DARK, &DARK]), 2).unwrap();
    assert_eq!(shown(&mut decoder), []);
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

#[test]
fn pictures_do_not_take_more_than_allowed() {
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
    assert_eq!(read(BYTES - 1, true), (0, error(BYTES - 1)));

    // The last keyframe stays until the next one is complete.
    assert_eq!(read(2 * BYTES - 1, true), (1, error(2 * BYTES - 1)));
    assert_eq!(read(2 * BYTES, true), (4, Ok(())));

    // Those that nobody takes count too, but only once if they are in the slots as well.
    assert_eq!(read(4 * BYTES - 1, false), (3, error(4 * BYTES - 1)));
    assert_eq!(read(4 * BYTES, false), (4, Ok(())));
}

/// Only a keyframe can be decoded without others, and a new sequence makes a new start.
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
        kind: FrameKind::Inter,
        is_shown: false,
        refreshes: 0b10,
        ..Shot::INTER
    };
    push(&mut decoder, &within.unit(), 1).unwrap_err();
    let error = push(&mut decoder, &again(1).unit(FRAME_HEADER), 2).unwrap_err();
    assert_eq!(error, Error::NoReference);
}
