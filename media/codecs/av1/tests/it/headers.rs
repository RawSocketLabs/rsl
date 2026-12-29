//! What is kept from one header for later ones, also if some are lost or broken.

use std::sync::Arc;

use media_av1::{Again, Error, Frame, FrameKind, Header, Headers};

use crate::frames::{Shot, again, last, sequence};
use crate::put::{
    DELIMITER, FRAME, FRAME_HEADER, Put, REPEATED_HEADER, SEQUENCE, TILE_LIST, TILES,
};

/// After a sequence and a keyframe that is shown.
fn started() -> Headers {
    let mut headers = Headers::new();
    let stream = [sequence(1, 0).unit(SEQUENCE), Shot::KEY.unit()].concat();
    last(&mut headers, &stream).unwrap();
    headers
}

#[track_caller]
fn new(headers: &mut Headers, unit: &[u8]) -> Arc<Frame> {
    match last(headers, unit) {
        Ok(Some(Header::New(frame))) => frame,
        other => panic!("{other:?}"),
    }
}

#[track_caller]
fn shown(headers: &mut Headers, slot: u32) -> Again {
    match last(headers, &again(slot).unit(FRAME_HEADER)) {
        Ok(Some(Header::Again(again))) => again,
        other => panic!("{other:?}"),
    }
}

/// What reading the units ends with, if it is an error or nothing.
#[track_caller]
fn end(headers: &mut Headers, bytes: &[u8]) -> Result<(), Error> {
    last(headers, bytes).map(|header| assert!(header.is_none(), "{header:?}"))
}

/// Whether a frame can depend on the ones in each of the slots.
fn usable(headers: &Headers) -> [bool; 8] {
    [0, 1, 2, 3, 4, 5, 6, 7].map(|slot| {
        let shot = Shot {
            slots: Ok([slot; 7]),
            ..Shot::INTER
        };
        match last(&mut headers.clone(), &shot.unit()) {
            Ok(_) => true,
            Err(Error::NoReference) => false,
            Err(error) => panic!("{error}"),
        }
    })
}

#[test]
fn nothing_can_be_read_without_what_comes_first() {
    let mut headers = Headers::new();
    let error = end(&mut headers, &Shot::KEY.unit());
    assert_eq!(error, Err(Error::NoSequence));
    end(&mut headers, &sequence(1, 0).unit(SEQUENCE)).unwrap();
    assert_eq!(usable(&headers), [false; 8]);
    let error = end(&mut headers, &again(0).unit(FRAME_HEADER));
    assert_eq!(error, Err(Error::NoReference));

    new(&mut headers, &Shot::KEY.unit());
    assert_eq!(usable(&headers), [true; 8]);
}

/// Later frames are made for what a lost one had, not for what was in its slots before.
#[test]
fn a_broken_header_empties_the_slots_of_its_frame() {
    let mut headers = started();
    let shot = Shot {
        refreshes: 0b0010_0010,
        ..Shot::INTER
    };
    // The flags end after 20 bits.
    let broken = shot.put().cut(60).unit(FRAME_HEADER);
    let mut after = headers.clone();
    assert_eq!(end(&mut after, &broken), Err(Error::Short));
    let left = [true, false, true, true, true, false, true, true];
    assert_eq!(usable(&after), left);

    // Something after the end is no better.
    let mut after = headers.clone();
    let broken = shot.put().bits("0 1").unit(FRAME_HEADER);
    assert_eq!(end(&mut after, &broken), Err(Error::Extra));
    assert_eq!(usable(&after), left);

    // Before the flags are known, it could have been any slot.
    let broken = shot.put().cut(12).unit_with(FRAME_HEADER, &[]);
    assert_eq!(end(&mut headers, &broken), Err(Error::Short));
    assert_eq!(usable(&headers), [false; 8]);
}

/// A frame that can be read without the others says which places they have, so that a loss is noticed.
#[test]
fn a_frame_can_say_that_another_one_is_missing() {
    let mut headers = started();
    let shot = Shot {
        is_resilient: true,
        order_hint: 3,
        refreshes: 0b1000,
        // Slot 1 should have a frame that never came.
        hints: [0, 2, 0, 0, 0, 0, 0, 0],
        slots: Ok([1, 1, 0, 0, 0, 0, 0]),
        ..Shot::INTER
    };
    let frame = new(&mut headers, &shot.unit());
    let references = frame.inter.as_ref().unwrap().references;
    assert_eq!(references.map(|one| one.order_hint), [2, 2, 0, 0, 0, 0, 0]);

    // The place is known now, which is enough unless something else of the frame is needed.
    assert_eq!(usable(&headers), [true; 8]);
    let builds_on = |slot| Shot {
        primary: 0,
        slots: Ok([slot; 7]),
        ..Shot::INTER
    };
    for (slot, end) in [(0, true), (1, false), (3, true)] {
        let header = last(&mut headers.clone(), &builds_on(slot).unit());
        assert_eq!(header.is_ok(), end, "{slot}");
    }
    let error = end(&mut headers, &again(1).unit(FRAME_HEADER));
    assert_eq!(error, Err(Error::NoReference));
}

/// Showing a keyframe would have put it into all slots, but showing another frame changes none of them.
#[test]
fn a_lost_frame_that_is_shown_harms_the_others_only_if_it_may_be_a_keyframe() {
    let mut started = Headers::new();
    let key = Shot {
        is_shown: false,
        is_resilient: false,
        refreshes: 0b1,
        ..Shot::KEY
    };
    let stream = [sequence(1, 0).unit(SEQUENCE), key.unit()].concat();
    last(&mut started, &stream).unwrap();

    // The stream starts in the middle, and this frame depends on one from before.
    let hidden = Shot {
        is_shown: false,
        refreshes: 0b10,
        slots: Ok([2; 7]),
        ..Shot::INTER
    };
    let missing = Err(Error::NoReference);
    let after = |lost: &[u8], error| {
        let mut headers = started.clone();
        assert_eq!(end(&mut headers, lost), error);
        assert_eq!(end(&mut headers, &again_unit(1)), missing);
        usable(&headers)[0]
    };
    assert!(after(&hidden.unit(), missing));

    // A frame that is damaged further on is still known to be no keyframe, unlike one that is so from the start.
    let cut = |shot: &Shot, count| shot.put().cut(count).unit_with(FRAME_HEADER, &[]);
    assert!(after(&cut(&hidden, 24), Err(Error::Short)));
    let key = Shot {
        refreshes: 0b10,
        ..key
    };
    assert!(!after(&cut(&key, 24), Err(Error::Short)));

    // Nothing was read from slot 3 at all.
    let mut headers = started.clone();
    assert_eq!(end(&mut headers, &again_unit(3)), missing);
    assert!(usable(&headers)[0]);
}

/// The places of other frames are as doubtful as the rest of such a header.
#[test]
fn a_broken_header_says_nothing_of_other_frames() {
    let mut headers = started();
    let shot = Shot {
        is_resilient: true,
        hints: [9, 0, 0, 0, 0, 0, 0, 0],
        ..Shot::INTER
    };
    let broken = shot.put().cut(60).unit(FRAME_HEADER);
    assert_eq!(end(&mut headers, &broken), Err(Error::Short));
    let left = [false, true, true, true, true, true, true, true];
    assert_eq!(usable(&headers), left);
}

/// Section 7.21: from there on it is as if the keyframe had just come.
#[test]
fn a_keyframe_that_is_shown_later_goes_to_all_slots_once() {
    let mut headers = started();
    let key = Shot {
        is_shown: false,
        is_resilient: false,
        order_hint: 5,
        refreshes: 0b100,
        ..Shot::KEY
    };
    let key = new(&mut headers, &key.unit());
    let again = shown(&mut headers, 2);
    assert_eq!((again.slot, again.presentation_time), (2, None));
    assert!(Arc::ptr_eq(&again.frame, &key));

    let shot = Shot {
        order_hint: 6,
        slots: Ok([0, 1, 2, 3, 4, 5, 7]),
        ..Shot::INTER
    };
    let frame = new(&mut headers, &shot.unit());
    let references = frame.inter.as_ref().unwrap().references;
    assert_eq!(references.map(|one| one.order_hint), [5; 7]);

    let error = Error::Value("frame_to_show_map_idx");
    let unit = again_unit(2);
    assert_eq!(end(&mut headers, &unit), Err(error));
}

fn again_unit(slot: u32) -> Vec<u8> {
    again(slot).unit(FRAME_HEADER)
}

#[test]
fn only_frames_that_say_so_can_be_shown_later() {
    let mut headers = started();
    let error = Error::Value("frame_to_show_map_idx");
    assert_eq!(end(&mut headers.clone(), &again_unit(0)), Err(error));

    let hidden = Shot {
        is_shown: false,
        refreshes: 0b10,
        ..Shot::INTER
    };
    let hidden = new(&mut headers, &hidden.unit());
    assert!(Arc::ptr_eq(&shown(&mut headers, 1).frame, &hidden));
    assert_eq!(usable(&headers), [true; 8]);

    // It is a header of its own, not the start of a frame. This doesn't harm the slots, as nothing was to go there.
    let whole = again(1).unit_with(FRAME, &[]);
    let error = Error::Value("show_existing_frame");
    assert_eq!(end(&mut headers, &whole), Err(error));
    assert_eq!(usable(&headers), [true; 8]);
}

#[test]
fn another_sequence_starts_anew() {
    let mut headers = started();
    let before = Arc::clone(headers.sequence().unwrap());
    end(&mut headers, &sequence(1, 0).unit(SEQUENCE)).unwrap();
    assert!(Arc::ptr_eq(headers.sequence().unwrap(), &before));
    assert_eq!(usable(&headers), [true; 8]);

    let mut other = headers.clone();
    end(&mut other, &sequence(2, 0).unit(SEQUENCE)).unwrap();
    assert_eq!(other.sequence().unwrap().width, 128);
    assert_eq!(usable(&other), [false; 8]);

    // Nothing is known of one that can't be read, not even that it is the same.
    let broken = sequence(1, 0).cut(40).unit(SEQUENCE);
    assert_eq!(end(&mut headers, &broken), Err(Error::Short));
    assert!(headers.sequence().is_none());
    let error = end(&mut headers, &Shot::KEY.unit());
    assert_eq!(error, Err(Error::NoSequence));
}

/// The first set of layers has the temporal layers 0 and 1, and the spatial layer 0.
#[test]
fn layers_outside_the_first_set_are_skipped() {
    let mut headers = Headers::new();
    end(&mut headers, &sequence(1, 0x103).unit(SEQUENCE)).unwrap();
    let key = |temporal, spatial| {
        let put = Shot::KEY.put().layer(temporal, spatial);
        put.unit(FRAME_HEADER)
    };
    assert_eq!(end(&mut headers, &key(2, 0)), Ok(()));
    assert_eq!(end(&mut headers, &key(0, 1)), Ok(()));
    assert_eq!(usable(&headers), [false; 8]);
    let frame = new(&mut headers, &key(1, 0));
    assert_eq!((frame.layer.temporal, frame.layer.spatial), (1, 0));

    // A header counts whatever its layer is.
    let other = sequence(2, 0x103).layer(7, 3).unit(SEQUENCE);
    end(&mut headers, &other).unwrap();
    assert_eq!(headers.sequence().unwrap().width, 128);

    // So does a unit that doesn't say a layer.
    end(&mut headers, &sequence(1, 0x103).unit(SEQUENCE)).unwrap();
    new(&mut headers, &Shot::KEY.unit());
}

/// Four tiles next to each other, with the probabilities of the third and sizes of 2 bytes.
const FOUR: Shot = Shot {
    tiles: "1 11 10 01",
    ..Shot::KEY
};

/// A unit with some of the four tiles.
fn tiles(first: u32, last: u32) -> Vec<u8> {
    let put = Put::new().bits("1").u(2, first).u(2, last);
    put.unit_with(TILES, &[1, 2, 3])
}

#[test]
fn tiles_come_in_order() {
    let mut headers = Headers::new();
    end(&mut headers, &sequence(4, 0).unit(SEQUENCE)).unwrap();
    let open = |headers: &mut Headers| {
        let frame = new(headers, &FOUR.unit());
        assert_eq!(frame.tiles.columns, [0, 16, 32, 48, 64]);
        assert_eq!(frame.tiles.rows, [0, 16]);
        assert_eq!((frame.tiles.count(), frame.tiles.context), (4, 2));
    };
    open(&mut headers);
    let start = Error::Value("tg_start");
    assert_eq!(end(&mut headers, &tiles(1, 1)), Err(start));
    assert_eq!(end(&mut headers, &tiles(0, 1)), Ok(()));
    assert_eq!(end(&mut headers, &tiles(0, 1)), Err(start));
    assert_eq!(end(&mut headers, &tiles(3, 2)), Err(Error::Value("tg_end")));
    let repeated = FOUR.put().unit(REPEATED_HEADER);
    assert_eq!(end(&mut headers, &repeated), Ok(()));
    assert_eq!(end(&mut headers, &tiles(2, 3)), Ok(()));

    // Now the frame is complete.
    assert_eq!(end(&mut headers, &tiles(2, 3)), Err(Error::NoFrame));
    assert_eq!(end(&mut headers, &repeated), Err(Error::NoFrame));

    // Without numbers, a unit has all of them.
    open(&mut headers);
    let all = Put::new().bits("0").unit_with(TILES, &[1]);
    assert_eq!(end(&mut headers, &all), Ok(()));
    assert_eq!(end(&mut headers, &all), Err(Error::NoFrame));

    // The same sequence once more changes nothing.
    open(&mut headers);
    assert_eq!(end(&mut headers, &tiles(0, 1)), Ok(()));
    end(&mut headers, &sequence(4, 0).unit(SEQUENCE)).unwrap();
    assert_eq!(end(&mut headers, &tiles(2, 3)), Ok(()));

    // Whatever starts something new ends the frame.
    for next in [
        Put::new().unit_with(DELIMITER, &[]),
        sequence(5, 0).unit(SEQUENCE),
    ] {
        let mut headers = headers.clone();
        open(&mut headers);
        end(&mut headers, &next).unwrap();
        assert_eq!(end(&mut headers, &tiles(0, 3)), Err(Error::NoFrame));
    }
}

/// Such a unit has all tiles of the frame, and may not say otherwise (section 6.10.1).
#[test]
fn a_frame_can_be_one_unit() {
    let mut headers = Headers::new();
    end(&mut headers, &sequence(4, 0).unit(SEQUENCE)).unwrap();
    let whole = |group: &str| {
        let mut put = FOUR.put();
        while !put.is_aligned() {
            put = put.bits("0");
        }
        put.bits(group).unit_with(FRAME, &[1, 2, 3])
    };
    let frame = new(&mut headers, &whole("0"));
    assert_eq!(frame.kind, FrameKind::Key);
    assert_eq!(end(&mut headers, &tiles(0, 3)), Err(Error::NoFrame));
    let error = Error::Value("tile_start_and_end_present_flag");
    assert_eq!(end(&mut headers, &whole("1 00 11")), Err(error));
    assert_eq!(usable(&headers), [false; 8]);

    // Up to the next byte there are only zeros.
    let crooked = FOUR.put().bits("1").unit_with(FRAME, &[0, 1, 2]);
    assert!(last(&mut headers, &crooked).is_err());
}

#[test]
fn lists_of_tiles_are_refused() {
    let list = Put::new().unit_with(TILE_LIST, &[0, 0, 0, 0]);
    assert_eq!(end(&mut started(), &list), Err(Error::TileList));
}
