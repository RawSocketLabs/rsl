//! Pictures that are one field of a frame: which two belong together, which of those before them a slice refers to, and
//! what is shown if one is missing.
//!
//! A field has eight macroblocks in a row, and a frame two such rows. As in [`kept`](crate::kept), a picture has one value
//! everywhere, or each of its macroblocks comes from the picture with its number in the list of the slice.

use media_h264::{Decoder, Error, Sets, Shown};
use media_picture::Picture;

use crate::kept::{broken, marked, one_of, push, sample, two};
use crate::put::Put;

/// What the sequence parameter set says.
#[derive(Clone, Copy)]
struct Film {
    /// How many frames are kept for others at most (`max_num_ref_frames`).
    references: u32,

    /// How many can wait until it is their turn. Without it, each is shown right away (`pic_order_cnt_type` is 2).
    reordered: Option<u32>,

    /// How the pictures of two lists are mixed (`weighted_bipred_idc`).
    mix: u32,
}

const FOUR: Film = Film {
    references: 4,
    reordered: Some(0),
    mix: 0,
};

/// Which picture it is.
#[derive(Clone, Copy)]
struct At {
    /// `frame_num`
    number: u32,

    /// 0 for a top field and 1 for a bottom field.
    field: Option<u32>,

    /// `pic_order_cnt_lsb`
    order: u32,
}

const fn top(number: u32, order: u32) -> At {
    At {
        number,
        field: Some(0),
        order,
    }
}

const fn bottom(number: u32, order: u32) -> At {
    At {
        number,
        field: Some(1),
        order,
    }
}

const fn frame(number: u32, order: u32) -> At {
    At {
        number,
        field: None,
        order,
    }
}

/// The first byte of a slice after which nothing depends on what was before, of one that others can depend on, and of
/// one that none does.
const IDR: u8 = 0x65;
const NEEDED: u8 = 0x41;
const UNNEEDED: u8 = 0x01;

impl At {
    fn count(self) -> u32 {
        if self.field.is_some() { 8 } else { 16 }
    }
}

impl Film {
    fn decoder(self, most: u64) -> Decoder {
        let mut decoder = Decoder::new(Sets::new(), most);
        for set in self.sets(8) {
            push(&mut decoder, &set).unwrap();
        }
        decoder
    }

    /// The parameter sets for pictures with so many macroblocks in a row.
    fn sets(self, width: u32) -> [Put; 2] {
        // High profile, in gray. The number of a frame has 4 bits, and the place in the order 6.
        let set = Put::new(0x67).u(8, 100).u(8, 0).u(8, 41);
        let set = set.ue([0, 0, 0, 0]).bits("0 0").ue([0]);
        let set = match self.reordered {
            Some(_) => set.ue([0, 2]),
            None => set.ue([2]),
        };
        let set = set.ue([self.references]).bits("0").ue([width - 1, 0]);
        let set = set.bits("0 0 1 0");
        let set = match self.reordered {
            Some(count) => {
                let set = set.bits("1 0000 0000 1 1").ue([0, 0, 10, 10]);
                set.ue([count, self.references.max(count)])
            }
            None => set.bits("0"),
        };
        let picture = Put::new(0x68).ue([0, 0]).bits("0 0").ue([0, 0, 0]);
        let picture = picture.bits("0").u(2, self.mix).se([0, 0, 0]);
        [set, picture.bits("1 0 0")]
    }

    fn header(self, unit: u8, kind: u32, at: At) -> Put {
        let put = Put::new(unit).ue([0, kind, 0]).u(4, at.number % 16);
        let put = match at.field {
            Some(field) => put.bits("1").u(1, field),
            None => put.bits("0"),
        };
        let put = if unit == IDR { put.ue([0]) } else { put };
        match self.reordered {
            Some(_) => put.u(6, at.order % 64),
            None => put,
        }
    }

    /// The first `count` macroblocks of a picture with one value.
    fn part(self, unit: u8, at: At, marks: &[u32], value: u32, count: u32) -> Put {
        let put = self.header(unit, 7, at);
        let put = match unit {
            IDR => put.bits("0 0"),
            NEEDED => marked(put, marks),
            _ => put,
        };
        (0..count).fold(put.se([0]).ue([1]), |put, _| sample(put, value))
    }

    /// A picture that doesn't depend on others. `marks` are for those before it.
    fn plain(self, unit: u8, at: At, marks: &[u32], value: u32) -> Put {
        self.part(unit, at, marks, value, at.count())
    }

    /// A picture whose macroblocks come from the first `count` pictures of the list, and those after them from the last.
    /// Others can depend on it.
    fn copy(self, at: At, moves: &[u32], count: u32, marks: &[u32]) -> Put {
        let put = self.header(NEEDED, 5, at).bits("1").ue([count - 1]);
        let put = if moves.is_empty() {
            put.bits("0")
        } else {
            put.bits("1").ue(moves.iter().copied()).ue([3])
        };
        let put = marked(put, marks).se([0]).ue([1]);
        (0..at.count()).fold(put, |put, index| {
            // Not skipped, all of it from one picture, from the same place, and without levels.
            one_of(put.ue([0, 0]), index.min(count - 1), count)
                .se([0, 0])
                .ue([0])
        })
    }

    /// The same for one of the two lists of a B slice, of which each has `count`.
    fn copy_of(self, at: At, list: u32, count: u32) -> Put {
        let put = two(self.header(UNNEEDED, 6, at), true, [count; 2], [&[]; 2]);
        (0..at.count()).fold(put.se([0]).ue([1]), |put, index| {
            one_of(put.ue([0, 1 + list]), index.min(count - 1), count)
                .se([0, 0])
                .ue([0])
        })
    }

    /// The pictures that come of these, and whether they are damaged.
    fn play(self, pictures: &[Put]) -> Vec<([Vec<u8>; 2], bool)> {
        let mut decoder = self.decoder(1 << 20);
        for (number, put) in pictures.iter().enumerate() {
            assert_eq!(push(&mut decoder, put), Ok(()), "{number}");
        }
        decoder.finish();
        ready(&mut decoder)
    }

    /// What a field at the end is like, which must not be damaged.
    fn last(self, pictures: &[Put], at: At) -> Vec<u8> {
        let (fields, is_damaged) = self.play(pictures).pop().unwrap();
        assert!(!is_damaged);
        fields[at.field.unwrap() as usize].clone()
    }
}

/// The first sample of each macroblock of both fields. All rows of a field have to be the same.
fn fields(shown: &Shown) -> [Vec<u8>; 2] {
    let Picture::Eight(frame) = &shown.picture else {
        panic!("8 bits")
    };
    let row = |number| -> Vec<u8> {
        let row = frame.plane(0).row(number);
        row.iter().step_by(16).copied().collect()
    };
    let both = [row(0), row(1)];
    for number in 2..32 {
        assert_eq!(row(number), both[number % 2], "row {number}");
    }
    both
}

fn ready(decoder: &mut Decoder) -> Vec<([Vec<u8>; 2], bool)> {
    std::iter::from_fn(|| decoder.next_picture())
        .map(|shown| (fields(&shown), shown.is_damaged))
        .collect()
}

/// What a picture of two fields with one value each is like.
fn both(top: u8, bottom: u8) -> ([Vec<u8>; 2], bool) {
    ([vec![top; 8], vec![bottom; 8]], false)
}

/// The same, but damaged.
fn damaged(top: u8, bottom: u8) -> ([Vec<u8>; 2], bool) {
    (both(top, bottom).0, true)
}

/// Frames 0 to 3 as two fields each, with the values 10 and 11 to 40 and 41, which are shown in this order. The marks come
/// with the last field.
fn four(marks: &[u32]) -> Vec<Put> {
    let mut all = Vec::new();
    for number in 0..4 {
        let (value, order) = (10 * number + 10, 2 * number);
        let unit = if number == 0 { IDR } else { NEEDED };
        let marks = if number == 3 { marks } else { &[] };
        all.push(FOUR.plain(unit, top(number, order), &[], value));
        all.push(FOUR.plain(NEEDED, bottom(number, order + 1), marks, value + 1));
    }
    all
}

/// What the first `N` pictures are in the list of the slice that follows those.
fn list<const N: usize>(marks: &[u32], more: &[Put], at: At, moves: &[u32]) -> [u8; N] {
    let count = u32::try_from(N).unwrap();
    let pictures = [&four(marks)[..], more, &[FOUR.copy(at, moves, count, &[])]].concat();
    let found = FOUR.last(&pictures, at);
    found[..N].try_into().unwrap()
}

#[test]
fn two_fields_make_one_picture() {
    let first = |at, value| FOUR.plain(IDR, at, &[], value);
    let second = |at, value| FOUR.plain(NEEDED, at, &[], value);
    let either = [
        [first(top(0, 0), 10), second(bottom(0, 1), 20)],
        [first(bottom(0, 0), 20), second(top(0, 1), 10)],
    ];
    for pictures in either {
        let mut decoder = FOUR.decoder(1 << 20);
        for (put, time) in pictures.iter().zip([5, 6]) {
            assert!(decoder.next_picture().is_none());
            let unit = put.unit();
            let unit = media_h264::Unit::new(&unit).unwrap();
            decoder.push(&unit, Some(time)).unwrap();
        }
        // It is ready with its second field.
        let shown = decoder.next_picture().unwrap();
        assert_eq!((fields(&shown), shown.is_damaged), both(10, 20));
        assert_eq!(shown.time, Some(5));
        decoder.finish();
        assert!(decoder.next_picture().is_none());
    }
}

#[test]
fn a_field_without_another_one_has_its_rows_twice() {
    for at in [top(0, 0), bottom(0, 0)] {
        assert_eq!(FOUR.play(&[FOUR.plain(IDR, at, &[], 10)]), [both(10, 10)]);
        let next = FOUR.plain(NEEDED, frame(1, 2), &[], 20);
        let pictures = [FOUR.plain(IDR, at, &[], 10), next];
        assert_eq!(FOUR.play(&pictures), [both(10, 10), both(20, 20)]);
    }
}

#[test]
fn only_fields_of_the_same_frame_belong_together() {
    let plain = |unit, at, value| FOUR.plain(unit, at, &[], value);
    let start = [
        plain(IDR, top(0, 0), 10),
        plain(NEEDED, bottom(0, 1), 11),
        plain(NEEDED, top(1, 2), 20),
        plain(NEEDED, bottom(1, 3), 21),
    ];
    let after = |pictures: &[Put]| {
        let pictures = [&start[..], pictures].concat();
        let all = FOUR.play(&pictures);
        all[2..]
            .iter()
            .map(|(fields, _)| fields.each_ref().map(|field| field[0]))
            .collect::<Vec<_>>()
    };
    let (needed, unneeded) = (NEEDED, UNNEEDED);
    let pair =
        |[one, two]: [(u8, At); 2]| after(&[plain(one.0, one.1, 30), plain(two.0, two.1, 40)]);

    // Those that others need, and those that none does.
    assert_eq!(
        pair([(needed, top(2, 4)), (needed, bottom(2, 5))]),
        [[30, 40]]
    );
    assert_eq!(
        pair([(unneeded, bottom(2, 4)), (unneeded, top(2, 5))]),
        [[40, 30]]
    );

    let apart = [[30, 30], [40, 40]];
    for (reason, pictures) in [
        (
            "both on top",
            [(unneeded, top(2, 4)), (unneeded, top(2, 6))],
        ),
        (
            "other number",
            [(needed, top(2, 4)), (needed, bottom(3, 6))],
        ),
        (
            "only one needed",
            [(unneeded, top(2, 4)), (needed, bottom(2, 6))],
        ),
        ("a new start", [(needed, top(2, 4)), (IDR, bottom(0, 0))]),
        ("a frame", [(unneeded, top(2, 4)), (unneeded, frame(2, 6))]),
    ] {
        assert_eq!(pair(pictures), apart, "{reason}");
    }

    // The second one makes all before it unneeded, and so starts anew.
    let again = FOUR.plain(NEEDED, bottom(2, 5), &[5], 40);
    assert_eq!(after(&[plain(needed, top(2, 4), 30), again]), apart);
    // If the first one does so, its number is 0 from then on.
    let first = FOUR.plain(NEEDED, top(2, 4), &[5], 30);
    let second = FOUR.copy(bottom(0, 1), &[], 1, &[]);
    assert_eq!(after(&[first, second]), [[30, 30]]);

    // One of another frame is between them.
    let pictures = [
        plain(unneeded, top(2, 4), 30),
        plain(unneeded, frame(2, 6), 50),
        plain(unneeded, bottom(2, 8), 40),
    ];
    assert_eq!(after(&pictures), [[30, 30], [50, 50], [40, 40]]);
}

#[test]
fn the_fields_of_a_list_alternate() {
    // Of the latest frame first, and those like the current one before the others.
    let expected = [40, 41, 30, 31, 20, 21, 10, 11];
    assert_eq!(list(&[], &[], top(4, 8), &[]), expected);
    let expected = [41, 40, 31, 30, 21, 20, 11, 10];
    assert_eq!(list(&[], &[], bottom(4, 8), &[]), expected);

    // The second field can refer to the first one, for which the oldest frame had to go.
    let first = [FOUR.plain(NEEDED, top(4, 8), &[], 50)];
    let expected = [41, 50, 31, 40, 21, 30, 20];
    assert_eq!(list(&[], &first, bottom(4, 9), &[]), expected);
    // No other one goes for the second field.
    let two = [&first[..], &[FOUR.plain(NEEDED, bottom(4, 9), &[], 51)]].concat();
    let expected = [50, 51, 40, 41, 30, 31, 20, 21];
    assert_eq!(list(&[], &two, top(5, 10), &[]), expected);
}

#[test]
fn a_slice_names_fields_by_numbers_of_their_own() {
    // The current one is 9, and frame 2 has 5 for the field like it and 4 for the other one.
    assert_eq!(list(&[], &[], top(4, 8), &[0, 3, 0, 0]), [30, 31, 40, 41]);
    assert_eq!(
        list(&[], &[], bottom(4, 8), &[0, 3, 0, 0]),
        [31, 30, 41, 40]
    );
    // And up again, to 7.
    assert_eq!(list(&[], &[], top(4, 8), &[0, 4, 1, 2]), [31, 40, 41]);
}

#[test]
fn lists_of_b_slices_alternate_too() {
    let pair = |number, order, value| {
        let unit = if number == 0 { IDR } else { NEEDED };
        [
            FOUR.plain(unit, top(number, order), &[], value),
            FOUR.plain(NEEDED, bottom(number, order + 1), &[], value + 1),
        ]
    };
    let before = [
        pair(0, 0, 10),
        pair(1, 8, 20),
        pair(2, 4, 30),
        pair(3, 12, 40),
    ]
    .concat();
    let list = |more: &[Put], at, number, count: u32| {
        let pictures = [&before[..], more, &[FOUR.copy_of(at, number, count)]].concat();
        let mut found = FOUR.last(&pictures, at);
        found.truncate(count as usize);
        found
    };
    // The frames before it from the latest on, and then those after it, or the other way round.
    let expected = [30, 31, 10, 11, 20, 21, 40, 41];
    assert_eq!(list(&[], top(4, 6), 0, 8), expected);
    let expected = [21, 20, 41, 40, 31, 30, 11, 10];
    assert_eq!(list(&[], bottom(4, 6), 1, 8), expected);

    // Frame 4 is as late as that one, and frame 0 is gone.
    let first = [
        FOUR.plain(NEEDED, top(4, 6), &[], 50),
        FOUR.plain(NEEDED, bottom(4, 7), &[], 51),
    ];
    let expected = [50, 51, 30, 31, 20, 21, 40, 41];
    assert_eq!(list(&first, top(5, 6), 0, 8), expected);
}

#[test]
fn each_field_is_marked_by_itself() {
    // The current one is 7: the bottom field of frame 2 is not needed any more.
    let expected = [40, 41, 30, 21, 20, 11, 10];
    assert_eq!(list(&[1, 1], &[], top(4, 8), &[]), expected);
    // A frame can't depend on frame 2 then.
    let pictures = [&four(&[1, 1])[..], &[FOUR.copy(frame(4, 8), &[], 3, &[])]].concat();
    let Some(([top_rows, bottom_rows], false)) = play_first_rows(&pictures) else {
        panic!("the last frame is whole")
    };
    assert_eq!(top_rows, [40, 20, 10, 10, 10, 10, 10, 10]);
    assert_eq!(bottom_rows, [41, 21, 11, 11, 11, 11, 11, 11]);
}

/// The first two rows of the last frame, whose lower macroblocks can be different.
fn play_first_rows(pictures: &[Put]) -> Option<([Vec<u8>; 2], bool)> {
    let mut decoder = FOUR.decoder(1 << 20);
    for put in pictures {
        push(&mut decoder, put).unwrap();
    }
    decoder.finish();
    let last = std::iter::from_fn(|| decoder.next_picture()).last()?;
    let Picture::Eight(frame) = &last.picture else {
        return None;
    };
    let row = |number| {
        let row = frame.plane(0).row(number);
        row.iter().step_by(16).copied().collect()
    };
    Some(([row(0), row(1)], last.is_damaged))
}

/// Both fields of frame 1 are kept for long, with the index 0. They are 3 and 2, and the current one is 7.
const LONG: [u32; 8] = [4, 1, 3, 3, 0, 3, 4, 0];

#[test]
fn fields_can_be_kept_for_long() {
    let expected = [40, 41, 30, 31, 10, 11, 20, 21];
    assert_eq!(list(&LONG, &[], top(4, 8), &[]), expected);
    // They are 1 and 0 in a top field, and the other way round in a bottom field.
    assert_eq!(list(&LONG, &[], top(4, 8), &[2, 1, 2, 0]), [20, 21, 40]);
    assert_eq!(list(&LONG, &[], bottom(4, 8), &[2, 1, 2, 0]), [21, 20, 41]);

    // What the first field of frame 4 says, and the list of the second one.
    let after = |marks: &[u32]| [FOUR.plain(NEEDED, top(4, 8), marks, 50)];
    // The bottom field of frame 1 goes, and both of frame 0, which are 1 and 0.
    let first = after(&[2, 0, 1, 7, 1, 8]);
    assert_eq!(
        list(&LONG, &first, bottom(4, 9), &[]),
        [41, 50, 31, 40, 30, 20]
    );
    // All that are kept for long go.
    let first = after(&[4, 0]);
    let expected = [41, 50, 31, 40, 11, 30, 10];
    assert_eq!(list(&LONG, &first, bottom(4, 9), &[]), expected);
    // It gets the index itself.
    let first = after(&[6, 0]);
    let expected = [41, 40, 31, 30, 11, 10, 50];
    assert_eq!(list(&LONG, &first, bottom(4, 9), &[]), expected);
    // So does the second one.
    let second = FOUR.plain(NEEDED, bottom(4, 9), &[6, 0], 51);
    let two = [&first[..], &[second]].concat();
    let expected = [40, 41, 30, 31, 10, 11, 50, 51];
    assert_eq!(list(&LONG, &two, top(5, 10), &[]), expected);
}

#[test]
fn fields_and_frames_can_refer_to_each_other() {
    // Each row of the frame has another value than the next one.
    let put = FOUR.header(IDR, 7, frame(0, 0)).bits("0 0").se([0]).ue([1]);
    let striped = (0..16).fold(put, |put, _| {
        let put = put.ue([25]).align();
        (0..256).fold(put, |put, place| put.u(8, 10 + place / 16 % 2))
    });
    let pictures = [
        striped,
        FOUR.copy(top(1, 2), &[], 2, &[]),
        FOUR.copy(bottom(1, 3), &[], 3, &[]),
        FOUR.copy(frame(2, 4), &[], 1, &[]),
    ];
    let pair = [
        vec![10, 11, 11, 11, 11, 11, 11, 11],
        // The bottom field of the frame, the top field of its own one, and the top field of the frame.
        vec![11, 11, 10, 10, 10, 10, 10, 10],
    ];
    let found = FOUR.play(&pictures);
    assert_eq!(found, [both(10, 11), (pair.clone(), false), (pair, false)]);
}

#[test]
fn a_pair_is_shown_by_its_earlier_field() {
    let film = Film {
        reordered: Some(1),
        ..FOUR
    };
    let pair = |unit, number, [one, two]: [u32; 2], value| {
        [
            film.plain(unit, top(number, one), &[], value),
            film.plain(unit.min(NEEDED), bottom(number, two), &[], value),
        ]
    };
    let pictures = [
        pair(IDR, 0, [0, 1], 10),
        pair(NEEDED, 1, [9, 8], 40),
        pair(UNNEEDED, 2, [7, 2], 20),
        pair(UNNEEDED, 2, [3, 4], 30),
    ];
    let expected = [both(10, 10), both(20, 20), both(30, 30), both(40, 40)];
    assert_eq!(film.play(&pictures.concat()), expected);

    // Without places in the order, each is shown when it is there.
    let film = Film {
        reordered: None,
        ..FOUR
    };
    let mut decoder = film.decoder(1 << 20);
    for (number, unit) in [(0, IDR), (1, NEEDED), (2, UNNEEDED)] {
        push(&mut decoder, &film.plain(unit, top(number, 0), &[], number)).unwrap();
        assert_eq!(ready(&mut decoder), []);
        let second = film.plain(unit.min(NEEDED), bottom(number, 0), &[], 50);
        push(&mut decoder, &second).unwrap();
        let [value, ..] = number.to_le_bytes();
        assert_eq!(ready(&mut decoder), [both(value, 50)]);
    }
}

#[test]
fn a_frame_without_one_of_its_fields_is_damaged() {
    let play = |most: u64, pictures: &[(Put, Result<(), Error>)]| {
        let mut decoder = FOUR.decoder(most);
        for (put, expected) in pictures {
            assert_eq!(push(&mut decoder, put), *expected);
        }
        decoder.finish();
        ready(&mut decoder)
    };
    let fine = |unit, at, value| (FOUR.plain(unit, at, &[], value), Ok(()));
    let unreadable = |unit| (broken(unit), Err(Error::Value("pic_parameter_set_id")));
    let start = fine(IDR, frame(0, 0), 10);
    for unit in [NEEDED, UNNEEDED] {
        let (first, second) = (fine(unit, top(1, 2), 20), fine(unit, bottom(1, 3), 30));
        // The header of the other one can't be read.
        let pictures = [start.clone(), first.clone(), unreadable(unit)];
        assert_eq!(play(1 << 20, &pictures), [both(10, 10), damaged(20, 20)]);
        let pictures = [start.clone(), unreadable(unit), second.clone()];
        assert_eq!(play(1 << 20, &pictures), [both(10, 10), damaged(30, 30)]);
        // That was another picture. But if no others need them, the first one could belong to that.
        let pictures = [start.clone(), unreadable(unit), first, second];
        let (fields, _) = both(20, 30);
        let expected = [both(10, 10), (fields, unit == UNNEEDED)];
        assert_eq!(play(1 << 20, &pictures), expected);
    }

    // There is nothing that the first one could depend on.
    let first = FOUR.copy(top(1, 2), &[], 1, &[]);
    let pictures = [
        (first, Err(Error::NoReference)),
        fine(NEEDED, bottom(1, 3), 30),
    ];
    assert_eq!(play(1 << 20, &pictures), [damaged(30, 30)]);

    // There is no room for the second one, as a frame takes 4096 bytes.
    let second = FOUR.plain(NEEDED, bottom(0, 1), &[], 30);
    let first = fine(IDR, top(0, 0), 20);
    let refused = (second, Err(Error::OverLimit(4096)));
    assert_eq!(play(4096, &[first.clone(), refused]), [damaged(20, 20)]);

    // Only a part of it is there.
    let part = (FOUR.part(NEEDED, bottom(0, 1), &[], 30, 4), Ok(()));
    let rows = [vec![20; 8], [[30; 4], [128; 4]].concat()];
    assert_eq!(play(1 << 20, &[first, part]), [(rows, true)]);
}

/// What comes after a whole frame with the value 10.
fn after_frame(pictures: &[(Put, bool)]) -> Vec<([Vec<u8>; 2], bool)> {
    let mut decoder = FOUR.decoder(1 << 20);
    push(&mut decoder, &FOUR.plain(IDR, frame(0, 0), &[], 10)).unwrap();
    for (put, is_fine) in pictures {
        assert_eq!(push(&mut decoder, put).is_ok(), *is_fine);
    }
    decoder.finish();
    ready(&mut decoder).split_off(1)
}

#[test]
fn frames_that_may_be_put_together_wrongly_are_damaged() {
    let field = |at, value| (FOUR.plain(UNNEEDED, at, &[], value), true);
    // The top field of frame 1. No others need any of these, so they all have the number 1.
    let lost = (broken(UNNEEDED), false);
    let shifted = [
        lost,
        field(bottom(1, 3), 21),
        field(top(1, 4), 30),
        field(bottom(1, 5), 31),
        field(top(1, 6), 40),
        field(bottom(1, 7), 41),
    ];
    let wrong = [damaged(30, 21), damaged(40, 31), damaged(41, 41)];
    assert_eq!(after_frame(&shifted), wrong);

    // It is clear again which two belong together after two fields on the same side, a frame, another number, or a picture
    // that others need.
    let pair = |number, order, value| {
        [
            field(top(number, order), value),
            field(bottom(number, order + 1), value + 1),
        ]
    };
    let whole = (FOUR.plain(UNNEEDED, frame(1, 6), &[], 40), true);
    let needed = [
        (FOUR.plain(NEEDED, bottom(1, 5), &[], 40), true),
        (FOUR.plain(NEEDED, top(1, 6), &[], 41), true),
    ];
    let start = [
        (FOUR.plain(IDR, bottom(0, 0), &[], 40), true),
        (FOUR.plain(NEEDED, top(0, 1), &[], 41), true),
    ];
    let cases = [
        (3, pair(1, 6, 50).to_vec(), vec![both(50, 51)]),
        (
            3,
            [&[whole], &pair(1, 8, 50)[..]].concat(),
            vec![both(40, 40), both(50, 51)],
        ),
        (3, needed.to_vec(), vec![both(41, 40)]),
        (3, start.to_vec(), vec![both(41, 40)]),
    ];
    for (count, more, expected) in cases {
        let found = after_frame(&[&shifted[..count], &more].concat());
        assert_eq!(found[0], damaged(30, 21));
        assert_eq!(found[1..], expected);
    }
    // A single field that fits can still belong to the one before it.
    let two = [field(bottom(1, 5), 31), field(bottom(1, 7), 41)];
    let found = after_frame(&[&shifted[..3], &two].concat());
    assert_eq!(found, [damaged(30, 21), damaged(31, 31), both(41, 41)]);
}

#[test]
fn a_field_can_start_anew_after_one_with_its_number() {
    let first = FOUR.plain(NEEDED, top(1, 4), &[], 30);
    // The last bottom field comes before the top field that was just there.
    let again = FOUR.copy(bottom(1, 5), &[], 2, &[5]);
    let found = after_frame(&[(first, true), (again, true)]);
    let rows = vec![10, 30, 30, 30, 30, 30, 30, 30];
    assert_eq!(found, [both(30, 30), ([rows.clone(), rows], false)]);
}

#[test]
fn a_new_stream_has_nothing_to_do_with_a_loss_before_it() {
    let mut decoder = FOUR.decoder(1 << 20);
    push(&mut decoder, &broken(UNNEEDED)).unwrap_err();
    decoder.finish();
    let field = FOUR.plain(NEEDED, top(1, 2), &[], 20);
    push(&mut decoder, &field).unwrap();
    decoder.finish();
    assert_eq!(ready(&mut decoder), [both(20, 20)]);
}

#[test]
fn fields_of_another_size_do_not_belong_together() {
    let mut decoder = FOUR.decoder(1 << 20);
    push(&mut decoder, &FOUR.plain(IDR, top(0, 0), &[], 10)).unwrap();
    for set in FOUR.sets(12) {
        push(&mut decoder, &set).unwrap();
    }
    let field = FOUR.part(NEEDED, bottom(0, 1), &[], 20, 12);
    push(&mut decoder, &field).unwrap();
    decoder.finish();
    let wider = [vec![20; 12], vec![20; 12]];
    assert_eq!(ready(&mut decoder), [both(10, 10), (wider, false)]);
}

#[test]
fn the_fields_of_a_frame_can_be_kept_in_different_ways() {
    let film = Film { mix: 2, ..FOUR };
    // Only the bottom field of frame 1 is kept for long. The current one is as far from its top field as 6 is from 4, as
    // seen from the top field of frame 3, and so has -1/2 of the one and 3/2 of the other.
    let at = top(4, 8);
    let put = two(film.header(UNNEEDED, 6, at), true, [5, 2], [&[]; 2]);
    let last = (0..8).fold(put.se([0]).ue([1]), |put, _| {
        // Not skipped, all of it from both, from the same places, and without levels.
        let put = one_of(put.ue([0, 3]), 4, 5);
        one_of(put, 1, 2).se([0; 4]).ue([0])
    });
    let pictures = [&four(&LONG[..5])[..], &[last]].concat();
    assert_eq!(film.last(&pictures, at), [50; 8]);
}

#[test]
fn a_lost_picture_can_be_kept_for_as_many_frames_as_there_is_room_for() {
    for count in 0..6 {
        let pairs = (1..=count).flat_map(|number| {
            let field = |at| (FOUR.plain(NEEDED, at, &[], 20), true);
            [
                field(top(number, 2 * number)),
                field(bottom(number, 2 * number + 1)),
            ]
        });
        let last = FOUR.copy_of(top(count + 1, 2 * count + 2), 0, 1);
        let mut pictures = vec![(broken(NEEDED), false)];
        pictures.extend(pairs);
        pictures.push((last, true));
        let (_, is_damaged) = after_frame(&pictures).pop().unwrap();
        assert_eq!(is_damaged, count < 4, "{count}");
    }
}
