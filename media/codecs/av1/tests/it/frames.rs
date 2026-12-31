//! Frame headers that are put down one by one, in the order of section 5.9 of the standard.

use media_av1::{Decoder, Error, FrameKind, Header, Headers, Restorer, Transforms, Units};

use crate::put::{FRAME_HEADER, Put, SEQUENCE};

/// A sequence of so many columns of 64 samples and 64 rows, in which frames are shown in an order with 4 bits, and motion
/// can be predicted from that of other frames. Nearly nothing else is on.
pub(crate) fn sequence(columns: u32, layers: u32) -> Put {
    sequence_with(columns, layers, "0 0 0", false)
}

/// A sequence of the same size in which frames can also signal film grain.
pub(crate) fn grain_sequence(columns: u32, layers: u32) -> Put {
    sequence_with(columns, layers, "0 0 0", true)
}

/// The same with these bits for superres, CDEF and restoration, and the final film grain flag.
fn sequence_with(columns: u32, layers: u32, filters: &str, grain: bool) -> Put {
    let start = Put::new().bits("000 0 0  0 0 00000").u(12, layers).u(5, 0);
    let size = start.u(4, 12).u(4, 11);
    let size = size.u(13, 64 * columns - 1).u(12, 63).bits("0");
    let tools = size.bits("0 0 0  0 0 0 0  1 0 1  0 0 011").bits(filters);
    tools.bits("0 0 0 0 00 0").u(1, grain.into())
}

/// The header of a frame of that sequence.
#[derive(Clone, Copy)]
pub(crate) struct Shot {
    pub(crate) kind: FrameKind,

    /// Whether it is shown now. If not, it can be shown later.
    pub(crate) is_shown: bool,

    pub(crate) is_resilient: bool,

    pub(crate) order_hint: u32,

    /// As `primary_ref_frame` has it.
    pub(crate) primary: u32,

    pub(crate) refreshes: u32,

    /// Which frames should be in the slots, if it is resilient.
    pub(crate) hints: [u32; 8],

    /// The slots of its references, or only the two that it names.
    pub(crate) slots: Result<[u32; 7], [u32; 2]>,

    /// The width and height, if they are not those of the sequence.
    pub(crate) size: Option<(u32, u32)>,

    /// How tiles are laid out: the bits of `tile_info`.
    pub(crate) tiles: &'static str,
}

impl Shot {
    /// A keyframe that is shown.
    pub(crate) const KEY: Self = Self {
        kind: FrameKind::Key,
        is_shown: true,
        is_resilient: true,
        order_hint: 0,
        primary: 7,
        refreshes: 0xFF,
        hints: [0; 8],
        slots: Ok([0; 7]),
        size: None,
        tiles: "1",
    };

    /// A frame with all of its references in slot 0.
    pub(crate) const INTER: Self = Self {
        kind: FrameKind::Inter,
        is_resilient: false,
        order_hint: 1,
        refreshes: 0,
        ..Self::KEY
    };

    pub(crate) fn put(&self) -> Put {
        self.with_render(None)
    }

    /// The same with an optional display size.
    pub(crate) fn with_render(&self, render: Option<(u32, u32)>) -> Put {
        let kind = match self.kind {
            FrameKind::Key => "00",
            FrameKind::Inter => "01",
            FrameKind::IntraOnly => "10",
            FrameKind::Switch => "11",
        };
        let is_key = self.kind == FrameKind::Key;
        let is_intra = is_key || self.kind == FrameKind::IntraOnly;
        let mut put = Put::new().bits("0").bits(kind);
        put = put.bits(if self.is_shown { "1" } else { "0 1" });
        if !(is_key && self.is_shown) {
            put = put.u(1, self.is_resilient.into());
        }

        // Probabilities don't adapt.
        put = put.bits("1").u(1, self.size.is_some().into());
        put = put.u(4, self.order_hint);
        if !is_intra && !self.is_resilient {
            put = put.u(3, self.primary);
        }
        if !(is_key && self.is_shown) {
            put = put.u(8, self.refreshes);
        }
        if self.is_resilient && (!is_intra || self.refreshes != 0xFF) {
            put = self.hints.iter().fold(put, |put, &hint| put.u(4, hint));
        }
        if !is_intra {
            put = match self.slots {
                Ok(slots) => slots
                    .iter()
                    .fold(put.bits("0"), |put, &slot| put.u(3, slot)),
                Err([last, golden]) => put.bits("1").u(3, last).u(3, golden),
            };
        }

        if let Some((width, height)) = self.size {
            if !is_intra && !self.is_resilient {
                // It is not that of any reference.
                put = put.bits("0000000");
            }
            put = put.u(13, width - 1).u(12, height - 1);
        }

        put = match render {
            None => put.bits("0"),
            Some((width, height)) => put.bits("1").u(16, width - 1).u(16, height - 1),
        };

        // Motion is in quarters of samples, with filters chosen by blocks.
        if !is_intra {
            put = put.bits("0 1 0");
            if !self.is_resilient {
                put = put.bits("1");
            }
        }

        // The quantizer, no segments, no loop filter, and the largest transforms.
        put = put.bits(self.tiles).u(8, 100).bits("0 0 0 0  0  0");
        put = put.bits("000000 000000 000 0  0");
        if !is_intra {
            put = put.bits("0");
        }
        put = put.bits("0");
        if is_intra { put } else { put.bits("0000000") }
    }

    pub(crate) fn unit(&self) -> Vec<u8> {
        self.put().unit(FRAME_HEADER)
    }
}

/// `show_existing_frame`
pub(crate) fn again(slot: u32) -> Put {
    Put::new().bits("1").u(3, slot)
}

/// Reads units, and gives what the last one says.
pub(crate) fn last(headers: &mut Headers, bytes: &[u8]) -> Result<Option<Header>, Error> {
    let units = Units::new(bytes).map(Result::unwrap);
    units.map(|unit| headers.read(&unit)).last().unwrap()
}

/// The slots of the references that a frame with short signaling gets, if these are the frames in the 8 slots.
fn chosen(hints: [u32; 8], now: u32, named: [u32; 2]) -> Result<[u8; 7], Error> {
    let mut headers = Headers::new();
    let mut stream = sequence(1, 0).unit(SEQUENCE);
    for (slot, order_hint) in hints.into_iter().enumerate() {
        let kind = if slot == 0 {
            FrameKind::Key
        } else {
            FrameKind::IntraOnly
        };
        let shot = Shot {
            kind,
            is_shown: false,
            is_resilient: false,
            order_hint,
            refreshes: 1 << slot,
            ..Shot::KEY
        };
        stream.extend(shot.unit());
    }
    last(&mut headers, &stream).unwrap();
    let shot = Shot {
        order_hint: now,
        slots: Err(named),
        ..Shot::INTER
    };
    let Some(Header::New(frame)) = last(&mut headers, &shot.unit())? else {
        panic!("no frame");
    };
    let references = frame.inter.as_ref().unwrap().references;
    Ok(references.map(|reference| reference.slot))
}

/// Section 7.8. The order is that of LAST, LAST2, LAST3, GOLDEN, BWDREF, ALTREF2 and ALTREF.
#[test]
fn a_frame_can_name_only_two_of_its_references() {
    // Five frames before and three after: those after go to ALTREF (the last), BWDREF (the next) and ALTREF2, and the
    // rest is filled up from the latest before it on.
    let hints = [4, 3, 2, 1, 0, 6, 7, 8];
    assert_eq!(chosen(hints, 5, [0, 3]), Ok([0, 1, 2, 3, 5, 6, 7]));

    // With nothing after it, those three are filled up last. When all have been used, the earliest comes again.
    let hints = [4, 3, 2, 1, 0, 0, 0, 0];
    assert_eq!(chosen(hints, 5, [0, 3]), Ok([0, 1, 2, 3, 7, 6, 5]));

    // Of several with the same place after it, ALTREF is the one in the highest slot, and BWDREF the one in the lowest.
    let hints = [1, 0, 6, 6, 6, 6, 6, 6];
    assert_eq!(chosen(hints, 5, [0, 1]), Ok([0, 1, 1, 1, 2, 3, 7]));

    // The order goes on from 15 to 0.
    let hints = [15, 14, 13, 12, 11, 1, 2, 3];
    assert_eq!(chosen(hints, 0, [0, 3]), Ok([0, 1, 2, 3, 5, 6, 7]));

    // Both that it names have to come before it.
    let hints = [4, 3, 2, 1, 0, 6, 7, 5];
    assert_eq!(
        chosen(hints, 5, [5, 0]),
        Err(Error::Value("last_frame_idx"))
    );
    assert_eq!(
        chosen(hints, 5, [0, 7]),
        Err(Error::Value("gold_frame_idx"))
    );
}

#[test]
fn a_frame_says_which_references_come_later() {
    let mut headers = Headers::new();
    let later = Shot {
        kind: FrameKind::IntraOnly,
        is_shown: false,
        order_hint: 9,
        refreshes: 0b100,
        ..Shot::KEY
    };
    let first = [
        sequence(1, 0).unit(SEQUENCE),
        Shot::KEY.unit(),
        later.unit(),
    ]
    .concat();
    last(&mut headers, &first).unwrap();
    let shot = Shot {
        order_hint: 4,
        refreshes: 0b10_0001,
        slots: Ok([0, 2, 1, 2, 3, 4, 5]),
        ..Shot::INTER
    };
    let Some(Header::New(frame)) = last(&mut headers, &shot.unit()).unwrap() else {
        panic!("no frame");
    };
    let inter = frame.inter.as_ref().unwrap();
    let said = inter.references.map(|one| (one.order_hint, one.is_later));
    let (key, later) = ((0, false), (9, true));
    assert_eq!(said, [key, later, key, later, key, key, key]);
    assert!(inter.has_projected_motion && inter.filter.is_none());
    assert_eq!((frame.kind, frame.order_hint), (FrameKind::Inter, 4));
    let slots = [0, 1, 5, 7, 8, 32, 255].map(|slot| frame.goes_to(slot));
    assert_eq!(slots, [true, false, true, false, false, false, false]);
    let format = frame.format();
    assert_eq!((format.width, format.height), (64, 64));
}

/// Two keyframes are not told apart by what they hold but by whether nothing can come before them.
#[test]
fn only_a_shown_keyframe_starts_anew() {
    let mut headers = Headers::new();
    let first = [sequence(1, 0).unit(SEQUENCE), Shot::KEY.unit()].concat();
    last(&mut headers, &first).unwrap();

    // An image within the stream can't go to all slots. That needs a keyframe.
    let shot = Shot {
        kind: FrameKind::IntraOnly,
        ..Shot::KEY
    };
    let error = last(&mut headers, &shot.unit()).unwrap_err();
    assert_eq!(error, Error::Value("refresh_frame_flags"));
}

/// A segment can lower the quantizer to nothing, which makes it lossless. If all do, blocks have nothing to change.
#[test]
fn a_frame_without_loss_has_one_quantizer() {
    let mut headers = Headers::new();
    last(&mut headers, &sequence(1, 0).unit(SEQUENCE)).unwrap();
    // Up to the tiles, the quantizer 100, and 8 segments that take 255 from it and have nothing else.
    let start = Shot::KEY.put().cut(12).u(8, 100).bits("0 0 0 0 1");
    let start = start.bits(&"1 100000001 0000000".repeat(8));
    let whole = start.clone().bits("0 0").unit(FRAME_HEADER);
    let Some(Header::New(frame)) = last(&mut headers, &whole).unwrap() else {
        panic!("no frame");
    };
    assert_eq!(frame.is_lossless, [true; 8]);
    assert_eq!(frame.transforms, Transforms::Smallest);
    let segments = frame.segmentation.unwrap().segments;
    assert_eq!(segments.map(|segment| segment.quantizer), [Some(-255); 8]);

    let changing = start.bits("1 00 0 0").unit(FRAME_HEADER);
    let error = last(&mut headers, &changing).unwrap_err();
    assert_eq!(error, Error::Value("delta_q_present"));
}

/// Only if the width stays as it was coded is there nothing left to restore (section 5.9.2, `AllLossless`).
#[test]
fn a_frame_without_loss_can_be_restored_after_superres() {
    let mut headers = Headers::new();
    let sequence = sequence_with(1, 0, "1 0 1", false).unit(SEQUENCE);
    last(&mut headers, &sequence).unwrap();
    let read = |superres: &str, rest: &str| {
        // Up to the size, whether it is that of the sequence for showing too, one tile, and a quantizer of 0.
        let put = Shot::KEY.put().cut(10).bits(superres).bits("0 1");
        let put = put.u(8, 0).bits("0 0 0 0  0").bits(rest);
        match last(&mut headers.clone(), &put.unit(FRAME_HEADER)) {
            Ok(Some(Header::New(frame))) => (frame.size.coded_width, frame.restoration),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(read("0", "0"), (64, None));
    let (width, restoration) = read("1 000", "10 00 00  0  0");
    let planes = restoration.unwrap().planes;
    assert_eq!((width, planes), (57, [Some(Restorer::Wiener), None, None]));
}

/// At a denominator of 9 a width of 6 needs 5 coded columns, but its 4:2:0 color would stay at 3 (section 7.16).
#[test]
fn upscaling_must_widen_every_plane() {
    let sequence = sequence_with(1, 0, "1 0 0", false).unit(SEQUENCE);
    for (width, expected) in [(6, Err(Error::Value("use_superres"))), (7, Ok(()))] {
        let shot = Shot {
            size: Some((width, 64)),
            ..Shot::KEY
        };
        let put = shot
            .put()
            .cut(35)
            .bits("1 000  0 1")
            .u(8, 0)
            .bits("0 0 0 0  0  0");
        let mut decoder = Decoder::new(1 << 20);
        let mut push = |bytes| decoder.push(&Units::new(bytes).next().unwrap().unwrap(), None);
        push(&sequence).unwrap();
        assert_eq!(push(&put.unit(FRAME_HEADER)), expected);
    }
}

/// `MAX_TILE_COLS`
#[test]
fn a_frame_has_at_most_64_columns_of_tiles() {
    let read = |columns: u32| {
        let mut headers = Headers::new();
        last(&mut headers, &sequence(65, 0).unit(SEQUENCE)).unwrap();
        // Each is as narrow as it can be, except that the last has what is left. The one row has no choice.
        let mut put = Shot::KEY.put().cut(11).bits("0");
        for column in 1..columns {
            let left: u32 = 66 - column;
            put = put.u(left.min(64).ilog2() as usize, 0);
        }
        if columns == 64 {
            put = put.bits("1");
        }
        let put = put.u(6, 0).bits("00").u(8, 100).bits("0 0 0 0  0  0");
        let put = put.bits("000000 000000 000 0  0  0");
        last(&mut headers, &put.unit(FRAME_HEADER)).map(|header| match header {
            Some(Header::New(frame)) => frame.tiles.count(),
            other => panic!("{other:?}"),
        })
    };
    assert_eq!(read(64), Ok(64));
    assert_eq!(read(65), Err(Error::Value("tile_info")));
}

/// Blocks can be predicted from frames that are up to twice as large each way, or down to a sixteenth (section 6.8.6).
#[test]
fn references_have_a_size_that_is_near_enough() {
    let read = |key, size| {
        let mut headers = Headers::new();
        let key = Shot {
            size: Some(key),
            ..Shot::KEY
        };
        let start = [sequence(1, 0).unit(SEQUENCE), key.unit()].concat();
        last(&mut headers, &start).unwrap();
        let shot = Shot {
            size: Some(size),
            ..Shot::INTER
        };
        last(&mut headers, &shot.unit()).map(|header| match header {
            Some(Header::New(frame)) => (frame.size.width, frame.size.height),
            other => panic!("{other:?}"),
        })
    };
    let error = Err(Error::Value("frame size"));
    assert_eq!(read((64, 64), (32, 32)), Ok((32, 32)));
    assert_eq!(read((64, 64), (31, 32)), error);
    assert_eq!(read((64, 64), (32, 31)), error);
    assert_eq!(read((4, 4), (64, 64)), Ok((64, 64)));
    assert_eq!(read((3, 4), (64, 64)), error);
    assert_eq!(read((4, 3), (64, 64)), error);
}
