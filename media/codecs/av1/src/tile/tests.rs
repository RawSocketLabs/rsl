//! Reads the tiles of whole streams. Each has a mark where it ends, and any mistake before it leads elsewhere.

extern crate std;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::{BitXorAssign, Shl, Shr};
use std::{env, fs, println};

use crate::tile::{State, Tile};
use crate::{Error, Frame, FrameKind, Header, Headers, Units};

/// Keyframes of real encoders, many streams one after another. `README.md` says how they were picked.
const STILL: &[u8] = include_bytes!("../../tests/clips/still.obu");

/// Screen patterns with copies in a tile.
const COPIES: &[u8] = include_bytes!("../../tests/clips/copies.obu");

#[test]
fn a_partition_not_yet_read_is_not_a_motion_candidate() {
    use super::block::Blocks;
    use super::size::BlockSize;

    let mut checked = false;
    each_tile(COPIES, |frame, state, number, bytes| {
        if checked {
            return;
        }
        Tile::new(frame, state, number, bytes).decode().unwrap();
        let mut blocks = Blocks::new(&frame.size, Vec::new()).unwrap();
        let mut first = *state.blocks.get(0, 0);
        first.size = BlockSize::B4x4;
        blocks.add(first).unwrap();
        assert!(blocks.written(0, 0).is_some());
        assert!(blocks.written(0, 1).is_none());
        checked = true;
    });
    assert!(checked);
}

#[test]
fn selectable_transforms_of_copies_cost_one_byte_per_unit() {
    use super::{Blocks, Edge, Transforms};

    let mut headers = Headers::new();
    let mut frame = Units::new(COPIES)
        .find_map(|unit| match headers.read(&unit.unwrap()).unwrap()? {
            Header::New(frame) => Some(frame),
            Header::Again(_) => None,
        })
        .unwrap();
    let frame = Arc::make_mut(&mut frame);
    assert!(frame.has_block_copy);
    assert_eq!(frame.transforms, Transforms::Any);
    let size = &frame.size;
    let base = Blocks::most(size) + Edge::bytes(size.columns()) + 512 * 256 * 3 / 2;
    let extra = u64::from(size.columns()) * u64::from(size.rows());
    let start = |frame: &Frame, most| State::<u8>::new(frame, most);
    assert!(matches!(
        start(frame, base + extra - 1),
        Err(Error::OverLimit(_))
    ));
    start(frame, base + extra).unwrap();
    frame.transforms = Transforms::Largest;
    start(frame, base).unwrap();
}

/// The fourth picture in this clip is 39 samples across before widening and 78 afterwards.
pub(super) fn widened() -> Arc<Frame> {
    let mut headers = Headers::new();
    Units::new(include_bytes!("../../tests/clips/filtered.obu"))
        .filter_map(|unit| match headers.read(&unit.unwrap()).unwrap()? {
            Header::New(frame) => Some(frame),
            Header::Again(_) => None,
        })
        .nth(3)
        .unwrap()
}

#[test]
fn a_lost_tile_is_gray_at_the_full_width() {
    let frame = widened();
    let mut state = State::<u8>::new(&frame, 1 << 20).unwrap();
    state.blank_tile(&frame, 0);
    let picture = state.finish(&frame);
    assert_eq!(picture.format().width, 78);
    for plane in 0..3 {
        for row in picture.plane(plane).rows() {
            assert!(row.iter().all(|&sample| sample == 128));
        }
    }
}

#[test]
fn widening_keeps_the_edges_of_a_lost_tile_gray() {
    let mut frame = widened();
    let frame = Arc::make_mut(&mut frame);
    frame.size.coded_width = 256;
    frame.size.width = 512;
    for (lost, gray, kept) in [(0..32, 0..256, 400), (32..64, 256..512, 100)] {
        let mut state = State::<u8>::new(frame, 1 << 20).unwrap();
        for plane in 0..3 {
            state.picture.stored_mut(plane).into_samples().fill(16);
        }
        state.blank(frame, 0..frame.size.rows(), lost);
        let picture = state.finish(frame);
        for plane in 0..3 {
            let step = frame.sequence.layout.step(plane).0 as usize;
            for row in picture.plane(plane).rows() {
                assert_eq!(row[kept / step], 16);
                assert!(
                    row[gray.start / step..gray.end / step]
                        .iter()
                        .all(|&v| v == 128)
                );
            }
        }
    }
}

#[test]
fn filters_charge_all_rows_to_the_frame() {
    // CDEF reads the 40 coded columns including padding, and half as many in the two color planes.
    // Only Y and V are restored. Both cross one stripe boundary. One buffer serves them and widening.
    const CDEF: u64 = 2 * (44 * 12 + 2 * 24 * 8);
    const KEPT: u64 = 4 * (78 + 39);
    const SCRATCH: u64 = (78 + 6) * (58 + 6);
    const BYTES: u64 = CDEF + KEPT + SCRATCH;
    let frame = widened();
    let mut short = BYTES - 1;
    let mut enough = BYTES;
    let reserve = |left| super::filters::Work::<u8>::new(&frame, left);
    assert!(matches!(reserve(&mut short), Err(Error::OverLimit(_))));
    reserve(&mut enough).unwrap();
    assert_eq!(enough, 0);
}

/// Random headers, which `README.md` tells more about.
const RANDOM: &[u8] = include_bytes!("../../tests/clips/random.obu");

/// What came of the frames of a stream that build on no other.
#[derive(Debug, Default, PartialEq, Eq)]
struct Count {
    /// How many tiles were read to their end.
    tiles: usize,

    /// How many use something that isn't supported.
    unsupported: usize,

    /// What was wrong with the others.
    failures: Vec<String>,
}

impl Count {
    fn of(stream: &[u8]) -> Self {
        let mut count = Self::default();
        each_tile(stream, |frame, state, number, bytes| {
            match Tile::new(frame, state, number, bytes).decode() {
                Ok(()) => count.tiles += 1,
                Err(Error::Unsupported(_)) => count.unsupported += 1,
                Err(error) => {
                    let failure = format!("{:?} tile {number}: {error}", frame.kind);
                    count.failures.push(failure);
                }
            }
        });
        count
    }
}

/// That of a frame before its first tile.
fn state(frame: &Frame) -> State<u16> {
    State::new(frame, 1 << 30).expect("a small frame")
}

/// Calls `then` with every tile of the frames that build on no other.
fn each_tile(stream: &[u8], mut then: impl FnMut(&Frame, &mut State<u16>, u32, &[u8])) {
    let mut headers = Headers::new();
    let mut open: Option<(Arc<Frame>, State<u16>)> = None;
    for unit in Units::new(stream) {
        let unit = unit.expect("a unit");
        let (header, tiles) = headers.read_all(&unit).expect("a header");
        if let Some(header) = header {
            open = match header {
                Header::New(frame) if frame.inter.is_none() => {
                    let state = state(&frame);
                    Some((frame, state))
                }
                _ => None,
            };
        }
        let (Some(mut tiles), Some((frame, state))) = (tiles, &mut open) else {
            continue;
        };
        let is_first = matches!(frame.kind, FrameKind::Key | FrameKind::IntraOnly);
        while let Some(tile) = tiles.next().filter(|_| is_first && frame.primary.is_none()) {
            let (number, bytes) = tile.expect("a tile");
            then(frame, state, number, bytes);
        }
    }
}

#[test]
fn tiles_end_where_they_should() {
    let expected = Count {
        tiles: 38,
        ..Count::default()
    };
    assert_eq!(Count::of(STILL), expected);
}

#[test]
fn an_end_at_another_place_is_an_error() {
    each_tile(STILL, |frame, _, number, bytes| {
        let read = |bytes: &[u8]| Tile::new(frame, &mut state(frame), number, bytes).decode();
        let last = bytes.len() - 1;
        assert!(read(&bytes[..last]).is_err(), "a tile that is cut");

        let mark = Err(Error::Value("trailing_bit"));
        assert_eq!(read(&[bytes, &[0x80]].concat()), mark, "a second mark");
        assert_eq!(read(&[bytes, &[0; 3]].concat()), Ok(()), "zeros at the end");

        let mut changed = bytes.to_vec();
        changed[last] = changed[last].wrapping_add(1);
        assert_eq!(read(&changed), mark, "a mark that is later");
    });
}

/// Whatever the bytes are, there is an end to it, and nothing panics.
#[test]
fn damaged_tiles_are_read_without_a_panic() {
    let mut tiles = 0_usize;
    let mut unnoticed = 0_usize;
    each_tile(STILL, |frame, _, number, bytes| {
        for step in 0..32 {
            let mut changed = bytes.to_vec();
            let place = bytes.len() * step / 32;
            changed[place].bitxor_assign(1_u8.rotate_left(step.try_into().unwrap_or_default()));
            let read = Tile::new(frame, &mut state(frame), number, &changed).decode();
            tiles += 1;
            unnoticed += usize::from(read.is_ok());
        }
    });
    assert!(unnoticed * 20 < tiles, "{unnoticed} of {tiles} not noticed");
}

/// Tiles of random bytes in frames with random headers, which use far more than those of encoders do.
#[test]
fn random_tiles_are_read_without_a_panic() {
    let mut frames = Vec::new();
    let mut headers = Headers::new();
    for unit in Units::new(RANDOM) {
        let Ok(Some(Header::New(frame))) = headers.read(&unit.expect("a unit")) else {
            continue;
        };
        let is_first = matches!(frame.kind, FrameKind::Key | FrameKind::IntraOnly);
        let area = u64::from(frame.size.coded_width) * u64::from(frame.size.height);
        if is_first && area <= 1 << 20 {
            frames.push(frame);
        }
    }
    assert!(frames.len() >= 100, "{} frames", frames.len());

    let mut seed = 1_u32;
    let mut random = || {
        seed.bitxor_assign(seed.shl(13_u32));
        seed.bitxor_assign(seed.shr(17_u32));
        seed.bitxor_assign(seed.shl(5_u32));
        seed.to_le_bytes()[0]
    };
    let mut blocks = 0;
    for frame in &frames {
        for _ in 0..4 {
            let mut state = state(frame);
            for number in 0..(frame.tiles.columns.len() - 1) * (frame.tiles.rows.len() - 1) {
                let bytes: Vec<u8> = (0..400).map(|_| random()).collect();
                let number = number.try_into().expect("a number");
                // Random bytes hardly ever have the mark at the right place.
                let _ = Tile::new(frame, &mut state, number, &bytes).decode();
            }
            blocks += state.blocks.len();
        }
    }
    assert!(
        blocks > 100 * frames.len(),
        "{blocks} blocks in {} frames",
        frames.len()
    );
}

/// However large a frame is, few bytes are read quickly.
#[test]
fn nothing_is_read_after_the_bytes() {
    let mut most = 0;
    each_tile(STILL, |frame, _, number, bytes| {
        for few in [&[0], &[0xFF], &bytes[..1]] {
            let mut state = state(frame);
            let read = Tile::new(frame, &mut state, number, few).decode();
            assert!(read.is_err(), "a tile of one byte");
            most = most.max(state.blocks.len());
        }
    });
    assert!(most < 10, "{most} blocks in one byte");
}

#[test]
#[expect(clippy::print_stdout, reason = "this is what the test is run for")]
#[ignore = "needs a folder of streams in AV1_STREAMS"]
fn tiles_of_other_streams_end_where_they_should() {
    let folder = env::var("AV1_STREAMS").expect("the variable AV1_STREAMS");
    let mut has_failed = false;
    for entry in fs::read_dir(folder).expect("the folder") {
        let path = entry.expect("a file").path();
        if path.extension().is_none_or(|extension| extension != "obu") {
            continue;
        }
        let mut count = Count::of(&fs::read(&path).expect("a stream"));
        has_failed |= !count.failures.is_empty();
        let failures = count.failures.len();
        count.failures.truncate(3);
        println!("{failures:3} {count:?} {}", path.display());
    }
    assert!(!has_failed, "all tiles end where they should");
}
