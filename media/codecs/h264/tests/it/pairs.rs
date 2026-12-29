//! Frames in which each pair of macroblocks is stored as two halves or as two fields (MBAFF).
//!
//! Most of these are cases in which `FFmpeg` goes against the standard, so that no clip has them: intra prediction may not
//! use macroblocks that depend on other pictures (`constrained_intra_pred_flag`), a field macroblock is next to a pair of
//! frame macroblocks, and only one of those can be used. The upper half of its left edge is next to the upper one of them.

use media_h264::{Decoder, Sets, Shown, Unit};
use media_picture::Picture;

use crate::put::Put;

/// What all samples of the first picture are, and so those of skipped macroblocks in the second.
const BEFORE: u32 = 10;

/// Two columns of macroblocks.
struct Stream {
    /// `chroma_format_idc`
    format: u32,

    /// How many rows of pairs there are.
    rows: u32,
}

impl Stream {
    /// How many rows of color a macroblock has.
    fn color_rows(&self) -> u32 {
        8 * self.format
    }

    /// A decoder that has the sets and the first picture.
    fn decoder(&self) -> Decoder {
        self.decoder_after([BEFORE; 2])
    }

    /// The same if all samples of each column of macroblocks in the first picture are these.
    fn decoder_after(&self, columns: [u32; 2]) -> Decoder {
        let sequence = Put::new(0x67).u(8, 244).u(8, 0).u(8, 41);
        let sequence = sequence.ue([0, self.format, 0, 0]).bits("0 0");
        // Pictures come in the order in which they are shown, and need one other.
        let sequence = sequence.ue([0, 2, 1]).bits("0").ue([1, self.rows - 1]);
        let sequence = sequence.bits("0 1 1 0 0");
        // Blocks of 8x8 are allowed.
        let picture = Put::new(0x68).ue([0, 0]).bits("0 0").ue([0, 0, 0]);
        let picture = picture.bits("0 00").se([0, 0, 0]).bits("1 1 0 1 0");
        let picture = picture.se([0]);
        let slice = Put::new(0x65).ue([0, 7, 0]).bits("0000 0").ue([0]);
        let slice = slice.bits("00").se([0]).ue([1]);
        let pairs = (0..self.rows).flat_map(|_| columns);
        let slice = pairs.fold(slice, |put, value| {
            let put = self.stored(put.bits("0").ue([25]), |_, _| value);
            self.stored(put.ue([25]), |_, _| value)
        });
        let mut decoder = Decoder::new(Sets::new(), u64::MAX);
        for unit in [sequence, picture, slice] {
            push(&mut decoder, &unit);
        }
        assert!(decoder.next_picture().is_some());
        decoder
    }

    /// The rest of a macroblock with samples as they are, all planes with the same ones: that of a column and row.
    fn stored(&self, put: Put, sample: impl Fn(u32, u32) -> u32) -> Put {
        let put = put.align();
        let put = (0..256).fold(put, |put, at| put.u(8, sample(at % 16, at / 16)));
        let color = (0..2 * 8 * self.color_rows()).map(|at| (at % 8, at / 8 % self.color_rows()));
        color.fold(put, |put, (x, y)| put.u(8, sample(x, y)))
    }
}

/// The start of the second picture, up to its first macroblock. Its edges are not smoothed.
fn second() -> Put {
    start().ue([1])
}

/// The same up to where it says whether edges are smoothed.
fn start() -> Put {
    Put::new(0x41).ue([0, 5, 0]).bits("0001 0 0 0 0").se([0])
}

fn push(decoder: &mut Decoder, unit: &Put) {
    let unit = unit.unit();
    decoder.push(&Unit::new(&unit).unwrap(), None).unwrap();
}

/// A sample of a plane.
fn sample(shown: &Shown, plane: usize, x: u32, y: u32) -> u32 {
    let Picture::Eight(frame) = &shown.picture else {
        panic!("8 bits")
    };
    let row = frame.plane(plane).rows().nth(y as usize).unwrap();
    row[x as usize].into()
}

#[test]
fn the_corner_of_the_lower_half_is_from_the_upper_one() {
    let stream = Stream { format: 0, rows: 1 };
    let mut decoder = stream.decoder();
    // The upper macroblock on the left has another value in its row 14, which is row 7 of its field.
    let put = second().ue([0]).bits("0").ue([30]);
    let put = stream.stored(put, |_, y| if y == 14 { 90 } else { 50 });
    // The lower one is skipped. Then come two field macroblocks. The first has blocks of 8x8 without levels, which are the
    // means of what is around them, but the third goes on with the row above.
    let put = put.ue([1]).bits("1").ue([5]).bits("1");
    let put = put.bits("1 1 0000 0001").ue([1]);
    let put = stream.stored(put.ue([0, 30]), |_, _| 200);
    push(&mut decoder, &put);

    let shown = decoder.next_picture().unwrap();
    assert!(!shown.is_damaged);
    assert_eq!(sample(&shown, 0, 0, 16), BEFORE);
    // The left edge is 50 six times, 60 and 80 once it is smoothed.
    let mean = (6 * 50 + 60 + 80 + 4) / 8;
    // The row above is smoothed as well, which for its first sample takes in the corner.
    let first = (90 + 3 * mean + 2) / 4;
    for y in 0..16 {
        let expected = if y < 8 { mean } else { first };
        let row = [16, 17, 31].map(|x| sample(&shown, 0, x, 2 * y));
        assert_eq!(row, [expected, mean, mean], "row {y}");
        assert_eq!(sample(&shown, 0, 16, 2 * y + 1), 200);
    }
}

/// `is_upper` is whether the upper macroblock on the left can be used, and else it is the lower one. `mode` is
/// `intra_chroma_pred_mode`. This gives both planes of color of the field macroblock next to them.
fn color(stream: &Stream, is_upper: bool, mode: u32) -> [Vec<[u32; 8]>; 2] {
    let mut decoder = stream.decoder();
    // Above are two pairs of frame macroblocks, in which all rows are the same.
    let mut put = second();
    for _ in 0..2 {
        put = stream.stored(put.ue([0]).bits("0").ue([30]), |x, _| above(x));
        put = stream.stored(put.ue([0, 30]), |x, _| above(x));
    }
    // On the left, one is skipped.
    put = if is_upper {
        let put = put.ue([0]).bits("0").ue([30]);
        stream.stored(put, |_, y| left(y)).ue([1])
    } else {
        let put = put.ue([1]).bits("0").ue([30]);
        stream.stored(put, |_, y| left(y)).ue([0])
    };
    // A macroblock whose luma is a mean, and which has no levels. The one above it counts as if it had many.
    put = put.bits("1").ue([8, mode]).se([0]).bits("0000 11");
    put = stream.stored(put.ue([0, 30]), |_, _| 200);
    push(&mut decoder, &put);

    let shown = decoder.next_picture().unwrap();
    assert!(!shown.is_damaged);
    let rows = stream.color_rows();
    [1, 2].map(|plane| {
        let row =
            |y| [0, 1, 2, 3, 4, 5, 6, 7].map(|x| sample(&shown, plane, 8 + x, 2 * (rows + y)));
        (0..rows).map(row).collect()
    })
}

/// What is above, in each column.
const fn above(x: u32) -> u32 {
    100 + 9 * x
}

/// What is on the left, in each row of a macroblock.
const fn left(y: u32) -> u32 {
    40 + 3 * y
}

#[test]
fn a_mean_of_color_takes_in_the_half_that_can_be_used() {
    for (format, is_upper) in [(1, true), (1, false), (2, true), (2, false)] {
        let stream = Stream { format, rows: 2 };
        let rows = stream.color_rows();
        let expected: Vec<[u32; 8]> = (0..rows)
            .map(|y| {
                // Each block of 4x4 has its own.
                let [first, second] = [0, 4].map(|x| (x..x + 4).map(above).sum::<u32>());
                let top = y / 4 * 4;
                // Each row of a field is every second one of the frame.
                let beside = (top..top + 4).map(|y| left(2 * y % rows)).sum::<u32>();
                let can_use = (top < rows / 2) == is_upper;
                let (first, second) = match (can_use, top) {
                    (true, 0) => ((first + beside + 4) / 8, (second + 2) / 4),
                    (true, _) => ((beside + 2) / 4, (second + beside + 4) / 8),
                    (false, _) => ((first + 2) / 4, (second + 2) / 4),
                };
                [first, first, first, first, second, second, second, second]
            })
            .collect();
        let found = color(&stream, is_upper, 0);
        assert_eq!(found, [expected.clone(), expected], "{format} {is_upper}");
    }
}

#[test]
fn color_can_go_on_with_the_row_above_if_half_of_the_left_is_missing() {
    for (format, is_upper) in [(1, true), (1, false), (2, true), (2, false)] {
        let stream = Stream { format, rows: 2 };
        let row = [0, 1, 2, 3, 4, 5, 6, 7].map(above);
        let expected = vec![row; stream.color_rows() as usize];
        let found = color(&stream, is_upper, 2);
        assert_eq!(found, [expected.clone(), expected], "{format} {is_upper}");
    }
}

#[test]
fn edges_between_fields_are_smoothed_for_smaller_vertical_differences() {
    let stream = Stream { format: 0, rows: 1 };
    // Half a row of a field is a whole one of the frame, from which on the edge is smoothed.
    let cases = [
        (1, [100, 100, 100, 105, 105, 105]),
        (2, [100, 101, 102, 103, 104, 105]),
    ];
    for (difference, expected) in cases {
        let mut decoder = stream.decoder_after([100, 105]);
        let mut put = start().ue([0]).se([0, 0]);
        // Two pairs of fields that come from the first picture as they are, but for the vector of the second pair.
        for down in [0, difference] {
            let whole = |put: Put| put.ue([0]).bits("1").se([0, down]).ue([0]);
            put = whole(put.ue([0]).bits("1"));
            put = whole(put.ue([0]));
        }
        push(&mut decoder, &put);
        let shown = decoder.next_picture().unwrap();
        assert!(!shown.is_damaged);
        for y in 0..32 {
            let row = [13, 14, 15, 16, 17, 18].map(|x| sample(&shown, 0, x, y));
            assert_eq!(row, expected, "{difference}, row {y}");
        }
    }
}

#[test]
fn a_field_keeps_its_rows_if_the_other_one_of_its_pair_is_missing() {
    let stream = Stream { format: 0, rows: 1 };
    let mut decoder = stream.decoder();
    let put = second().ue([0]).bits("1").ue([30]);
    push(&mut decoder, &stream.stored(put, |_, _| 50));
    decoder.finish();

    let shown = decoder.next_picture().unwrap();
    assert!(shown.is_damaged);
    for y in 0..32 {
        let expected = if y % 2 == 0 { 50 } else { 128 };
        assert_eq!(sample(&shown, 0, 0, y), expected, "row {y}");
        assert_eq!(sample(&shown, 0, 16, y), 128, "row {y}");
    }
}
