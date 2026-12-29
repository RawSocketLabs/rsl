//! Which pictures are kept for others, which of them a slice refers to, and when each is shown.
//!
//! All have four macroblocks in a row. Those of [`Film::plain`] have one value everywhere, and each macroblock of those
//! of [`Film::copy`] comes from the picture with its number in the list of the slice. So the values say which these are.

use std::slice;

use media_h264::{Decoder, Error, Feature, Sets, Shown, Unit};
use media_picture::Picture;

use crate::put::Put;

/// What the parameter sets say.
#[derive(Clone, Copy)]
struct Film {
    /// How many pictures are kept for others at most (`max_num_ref_frames`).
    references: u32,

    /// How many can wait until it is their turn, if slices say when they are shown. Else that is right away.
    reordered: Option<u32>,

    /// Whether numbers of frames may be left out (`gaps_in_frame_num_value_allowed_flag`).
    has_gaps: bool,

    /// Whether pictures can be fields. Then the four macroblocks are in two rows.
    has_fields: bool,

    /// How the two samples of a B slice are mixed (`weighted_bipred_idc`).
    mix: u32,
}

/// Four are kept, and each is shown right away.
const FOUR: Film = Film {
    references: 4,
    reordered: None,
    has_gaps: true,
    has_fields: false,
    mix: 0,
};

/// The same, but every frame has to be there.
const WHOLE: Film = Film {
    has_gaps: false,
    ..FOUR
};

/// The numbers of a slice that say when it is shown (`frame_num` and `pic_order_cnt_lsb`).
#[derive(Clone, Copy)]
struct At(u32, u32);

impl Film {
    fn decoder(self, most: u64) -> Decoder {
        // High profile, in gray.
        let set = Put::new(0x67).u(8, 100).u(8, 0).u(8, 41);
        let set = set.ue([0, 0, 0, 0]).bits("0 0").ue([0]);
        // The number of a frame has 4 bits, like the place in the order.
        let set = match self.reordered {
            Some(_) => set.ue([0, 0]),
            None => set.ue([2]),
        };
        let set = set.ue([self.references]).u(1, self.has_gaps.into());
        let set = if self.has_fields {
            set.ue([1, 0]).bits("0 0 1 0")
        } else {
            set.ue([3, 0]).bits("1 1 0")
        };
        let set = match self.reordered {
            Some(count) => {
                let set = set.bits("1 0000 0000 1 1").ue([0, 0, 10, 10]);
                // There is no more room than there has to be.
                set.ue([count, self.references.max(count)])
            }
            None => set.bits("0"),
        };
        let picture = Put::new(0x68).ue([0, 0]).bits("0 0").ue([0, 0, 0]);
        let picture = picture.bits("0").u(2, self.mix).se([0, 0, 0]);
        let picture = picture.bits("1 0 0");
        let mut decoder = Decoder::new(Sets::new(), most);
        for set in [set, picture] {
            push(&mut decoder, &set).unwrap();
        }
        decoder
    }

    fn header(self, unit: u8, kind: u32, at: At) -> Put {
        self.header_from(0, unit, kind, at)
    }

    /// The same for a slice that starts at another macroblock.
    fn header_from(self, first: u32, unit: u8, kind: u32, at: At) -> Put {
        let put = Put::new(unit).ue([first, kind, 0]).u(4, at.0 % 16);
        let put = if self.has_fields { put.bits("0") } else { put };
        let put = if unit & 31 == 5 { put.ue([0]) } else { put };
        match self.reordered {
            Some(_) => put.u(4, at.1),
            None => put,
        }
    }

    /// The first picture.
    fn first(self, value: u32) -> Put {
        stored(self.header(0x65, 7, At(0, 0)).bits("0 0"), value)
    }

    /// One macroblock of a first picture.
    fn one(self, place: u32, value: u32) -> Put {
        let put = self.header_from(place, 0x65, 7, At(0, 0)).bits("0 0");
        sample(put.se([0]).ue([1]), value)
    }

    /// A picture that doesn't depend on others, but others may on it. `marks` are for those before it.
    fn plain(self, at: At, marks: &[u32], value: u32) -> Put {
        let put = self.header(0x41, 7, at);
        stored(marked(put, marks), value)
    }

    /// A picture that depends on the first `count` pictures of the list, and none on it.
    fn copy(self, at: At, moves: &[u32], count: u32) -> Put {
        copied(self.header(0x01, 5, at), moves, count, None)
    }

    /// A picture whose macroblocks come from these pictures of these lists (0 or 1), and none depends on it. `counts`
    /// and `moves` are for each list.
    fn taken(self, at: At, counts: [u32; 2], moves: [&[u32]; 2], from: [(usize, u32); 4]) -> Put {
        let put = two(self.header(0x01, 6, at), true, counts, moves);
        from.into_iter()
            .fold(put.se([0]).ue([1]), |put, (list, index)| {
                // Not skipped, all of it from one picture (`B_L0_16x16` or `B_L1_16x16`).
                let put = put.ue([0, 1 + u32::from(list == 1)]);
                one_of(put, index, counts[list]).se([0, 0]).ue([0])
            })
    }

    /// A picture all of whose macroblocks are skipped, so that they depend on two pictures by way of others.
    fn direct(self, at: At, is_spatial: bool, counts: [u32; 2]) -> Put {
        let put = two(self.header(0x01, 6, at), is_spatial, counts, [&[]; 2]);
        put.se([0]).ue([1, 4])
    }
}

/// What comes before the marks and the quantizer of a B slice.
fn two(put: Put, is_spatial: bool, counts: [u32; 2], moves: [&[u32]; 2]) -> Put {
    let put = put.u(1, is_spatial.into()).bits("1");
    let put = put.ue(counts.map(|count| count - 1));
    moves.into_iter().fold(put, |put, moves| {
        if moves.is_empty() {
            put.bits("0")
        } else {
            put.bits("1").ue(moves.iter().copied()).ue([3])
        }
    })
}

/// The place of a picture in a list of `count`.
fn one_of(put: Put, index: u32, count: u32) -> Put {
    match count {
        1 => put,
        2 => put.u(1, 1 - index),
        _ => put.ue([index]),
    }
}

/// A macroblock with one value (`I_PCM`) in an I slice.
fn sample(put: Put, value: u32) -> Put {
    (0..256).fold(put.ue([25]).align(), |put, _| put.u(8, value))
}

/// How the pictures before are marked: that the oldest one goes, or with these numbers.
fn marked(put: Put, marks: &[u32]) -> Put {
    if marks.is_empty() {
        put.bits("0")
    } else {
        put.bits("1").ue(marks.iter().copied()).ue([0])
    }
}

/// The rest of an I slice with one value.
fn stored(put: Put, value: u32) -> Put {
    (0..4).fold(put.se([0]).ue([1]), |put, _| sample(put, value))
}

/// The rest of a P slice. `moves` changes the order of the list.
fn copied(put: Put, moves: &[u32], count: u32, marks: Option<&[u32]>) -> Put {
    let put = put.bits("1").ue([count - 1]);
    let put = if moves.is_empty() {
        put.bits("0")
    } else {
        put.bits("1").ue(moves.iter().copied()).ue([3])
    };
    let put = match marks {
        Some(marks) => marked(put, marks),
        None => put,
    };
    (0..4).fold(put.se([0]).ue([1]), |put, index| {
        // Not skipped, all of it from one picture.
        let put = put.ue([0, 0]);
        let put = one_of(put, index.min(count - 1), count);
        // From the same place, and without levels.
        put.se([0, 0]).ue([0])
    })
}

fn push(decoder: &mut Decoder, put: &Put) -> Result<(), Error> {
    decoder.push(&Unit::new(&put.unit()).unwrap(), None)
}

/// The first sample of each macroblock.
fn values(shown: &Shown) -> Vec<u8> {
    let Picture::Eight(frame) = &shown.picture else {
        panic!("8 bits")
    };
    let row = frame.plane(0).row(0);
    row.iter().step_by(16).copied().collect()
}

/// The values of all pictures that are ready, and whether they are damaged.
fn ready(decoder: &mut Decoder) -> Vec<(Vec<u8>, bool)> {
    std::iter::from_fn(|| decoder.next_picture())
        .map(|shown| (values(&shown), shown.is_damaged))
        .collect()
}

/// What the last picture of these is like.
fn last(film: Film, pictures: &[Put]) -> (Vec<u8>, bool) {
    let mut decoder = film.decoder(1 << 20);
    for put in pictures {
        push(&mut decoder, put).unwrap();
    }
    decoder.finish();
    ready(&mut decoder).pop().unwrap()
}

/// Pictures 0 to 3 with the values 10 to 40. The marks come with the last one.
fn four(marks: &[u32]) -> Vec<Put> {
    vec![
        FOUR.first(10),
        FOUR.plain(At(1, 0), &[], 20),
        FOUR.plain(At(2, 0), &[], 30),
        FOUR.plain(At(3, 0), marks, 40),
    ]
}

/// The first `count` pictures of the list after those four.
fn list(marks: &[u32], moves: &[u32], count: u32) -> (Vec<u8>, bool) {
    let mut pictures = four(marks);
    pictures.push(FOUR.copy(At(4, 0), moves, count));
    let (mut values, is_damaged) = last(FOUR, &pictures);
    // The macroblocks after them come from the last one too.
    values.truncate(count as usize);
    (values, is_damaged)
}

#[test]
fn the_latest_picture_comes_first_in_a_list() {
    assert_eq!(list(&[], &[], 4), (vec![40, 30, 20, 10], false));
    // The numbers of frames start over after 15.
    let mut pictures = vec![FOUR.first(0)];
    pictures.extend((1..18).map(|number| FOUR.plain(At(number, 0), &[], number)));
    pictures.push(FOUR.copy(At(18, 0), &[], 4));
    assert_eq!(last(FOUR, &pictures), (vec![17, 16, 15, 14], false));
}

#[test]
fn pictures_kept_for_long_come_last_in_a_list() {
    // Up to two of them. Picture 2 gets the index 1, and then picture 0 gets 0.
    let marks = [4, 2, 3, 0, 1, 3, 2, 0];
    assert_eq!(list(&marks, &[], 4), (vec![40, 20, 10, 30], false));
    // The picture itself gets 1.
    let marks = [4, 2, 6, 1];
    assert_eq!(list(&marks, &[], 4), (vec![30, 20, 10, 40], false));
}

#[test]
fn a_slice_can_change_the_order_of_its_list() {
    // The one 2 before, and the one after that.
    assert_eq!(list(&[], &[0, 1, 1, 0], 4), (vec![30, 40, 20, 10], false));
    // 1 before is 3. 14 before that is 5 after it, as there are 16 numbers: none has it. 15 after 3 is 2.
    assert_eq!(list(&[], &[0, 0, 1, 14], 4), (vec![40, 30, 20, 10], false));
    // Picture 1 has the long-term index 0.
    let marks = [4, 1, 3, 1, 0];
    assert_eq!(list(&marks, &[2, 0, 0, 3], 3), (vec![20, 10, 40], false));
    // The same one can come twice.
    assert_eq!(list(&[], &[0, 3, 0, 15], 3), (vec![10, 10, 40], false));
}

#[test]
fn slices_say_which_pictures_are_not_needed_any_more() {
    // Picture 1, or the one kept for long that has the index 0.
    let two = [4, 2, 3, 0, 1, 3, 2, 0];
    for (marks, expected) in [
        (vec![1, 1], [40, 30, 10]),
        ([&two[..], &[2, 0]].concat(), [40, 20, 30]),
        // Another one gets the index that one has.
        (vec![4, 1, 3, 2, 0, 3, 0, 0], [40, 20, 30]),
        (vec![4, 1, 3, 2, 0, 6, 0], [30, 20, 40]),
    ] {
        assert_eq!(
            list(&marks, &[], 3),
            (expected.to_vec(), false),
            "{marks:?}"
        );
        // There is no fourth one, so the last one is taken in its place.
        let more = [&expected[..], &expected[2..]].concat();
        assert_eq!(list(&marks, &[], 4), (more, true), "{marks:?}");
    }

    // Pictures 1 and 0 are kept for long, and later only those with an index below 1.
    let pictures = [
        FOUR.first(10),
        FOUR.plain(At(1, 0), &[], 20),
        FOUR.plain(At(2, 0), &[4, 2, 3, 0, 0, 3, 1, 1], 30),
        FOUR.plain(At(3, 0), &[4, 1], 40),
        FOUR.copy(At(4, 0), &[], 3),
    ];
    assert_eq!(last(FOUR, &pictures), (vec![40, 30, 20, 20], false));
}

#[test]
fn the_oldest_picture_goes_if_there_are_too_many() {
    let film = Film {
        references: 2,
        ..FOUR
    };
    let pictures = |count| {
        [
            film.first(10),
            film.plain(At(1, 0), &[], 20),
            film.plain(At(2, 0), &[], 30),
            film.copy(At(3, 0), &[], count),
        ]
    };
    assert_eq!(last(film, &pictures(2)), (vec![30, 20, 20, 20], false));
    assert_eq!(last(film, &pictures(3)), (vec![30, 20, 20, 20], true));
}

#[test]
fn a_picture_can_make_all_before_it_unneeded() {
    // Its own number is 0 from then on.
    let after = |count| {
        let mut pictures = four(&[5]);
        pictures.push(FOUR.copy(At(1, 0), &[], count));
        last(FOUR, &pictures)
    };
    assert_eq!(after(1), (vec![40; 4], false));
    assert_eq!(after(2), (vec![40; 4], true));
}

#[test]
fn frames_that_are_missing_have_a_place_in_the_list() {
    let after = |moves: &[u32], count| {
        let pictures = [
            FOUR.first(10),
            FOUR.plain(At(1, 0), &[], 20),
            // 2 and 3 are missing.
            FOUR.plain(At(4, 0), &[], 50),
            FOUR.copy(At(5, 0), moves, count),
        ];
        last(FOUR, &pictures)
    };
    assert_eq!(after(&[], 1), (vec![50; 4], false));
    // The nearest one in the list is in their place.
    assert_eq!(after(&[], 4), (vec![50, 50, 20, 20], true));
    assert_eq!(after(&[0, 3], 1), (vec![20; 4], false));
}

/// The start of a field at the top, which can't be decoded.
fn field(unit: u8, number: u32) -> Put {
    let put = Put::new(unit).ue([0, 7, 0]).u(4, number).bits("1 0");
    let put = match unit {
        0x65 => put.ue([0]).bits("0 0"),
        0x41 => put.bits("0"),
        _ => put,
    };
    put.se([0]).ue([1])
}

/// A slice whose header is broken after the number of its parameter set.
fn broken(unit: u8) -> Put {
    Put::new(unit).ue([0, 7, 300])
}

/// What the last of these is like, whether or not the others are refused.
fn last_after(film: Film, pictures: &[Put]) -> Result<(Vec<u8>, bool), Error> {
    let mut decoder = film.decoder(1 << 20);
    let (last, before) = pictures.split_last().unwrap();
    for put in before {
        // Whether this one is refused is not the question.
        _ = push(&mut decoder, put);
    }
    push(&mut decoder, last)?;
    decoder.finish();
    Ok(ready(&mut decoder).pop().unwrap())
}

#[test]
fn a_loss_makes_the_pictures_before_it_doubtful() {
    let two = |film: Film| vec![film.first(10), film.plain(At(1, 0), &[], 20)];
    let after = |film: Film, lost: &[Put], next: &[Put]| {
        let pictures = [&two(film)[..], lost, next].concat();
        last_after(film, &pictures).map(|(values, is_damaged)| (values[0], is_damaged))
    };
    let copy = |number| WHOLE.copy(At(number, 0), &[], 1);

    // Without a loss, and with one that no other needs.
    assert_eq!(after(WHOLE, &[], &[copy(2)]), Ok((20, false)));
    assert_eq!(after(WHOLE, &[broken(0x01)], &[copy(2)]), Ok((20, false)));
    // One whose header can't be read, which may start everything over.
    assert_eq!(after(WHOLE, &[broken(0x65)], &[copy(1)]), Ok((20, true)));
    assert_eq!(after(WHOLE, &[broken(0x41)], &[copy(2)]), Ok((20, true)));
    // One that is not even there: only another start can lead to the same number again.
    assert_eq!(after(WHOLE, &[], &[copy(1)]), Ok((20, true)));
    // Picture 2 is not there. What the list has after it could be another one.
    let next = [WHOLE.plain(At(3, 0), &[], 40)];
    let index = |film: Film| film.copy(At(4, 0), &[0, 0, 0, 1], 2);
    let expected = |film, is_damaged| {
        let next = [&next[..], &[index(film)]].concat();
        assert_eq!(after(film, &[], &next), Ok((40, is_damaged)));
    };
    expected(WHOLE, true);
    expected(FOUR, false);

    // The next one that doesn't depend on others is fine, and so is what depends on that.
    let next = [WHOLE.plain(At(2, 0), &[], 30), copy(3)];
    assert_eq!(after(WHOLE, &[broken(0x41)], &next), Ok((30, false)));

    // Fields are refused.
    let film = Film {
        has_fields: true,
        ..WHOLE
    };
    let copy = |number| film.copy(At(number, 0), &[], 1);
    assert_eq!(after(film, &[], &[copy(2)]), Ok((20, false)));
    assert_eq!(after(film, &[field(0x41, 2)], &[copy(3)]), Ok((20, true)));
    assert_eq!(after(film, &[field(0x01, 2)], &[copy(2)]), Ok((20, false)));
    let lost = after(film, &[field(0x65, 0)], &[copy(1)]);
    assert_eq!(lost, Err(Error::NoReference));
}

#[test]
fn the_last_picture_is_in_place_of_all_that_are_lost() {
    // Only one is kept, so nothing is left of those before the loss.
    let film = |references, has_gaps| Film {
        references,
        has_gaps,
        ..WHOLE
    };
    let after = |film: Film, lost: &[Put], next: &[Put]| {
        let before = [film.first(10), film.plain(At(1, 0), &[], 20)];
        let pictures = [&before[..], lost, next].concat();
        last_after(film, &pictures).map(|(values, is_damaged)| (values[0], is_damaged))
    };
    for film in [film(1, false), film(1, true), film(2, false), film(2, true)] {
        let copy = |number| film.copy(At(number, 0), &[], 1);
        // Some are lost, and then more.
        assert_eq!(after(film, &[], &[copy(5)]), Ok((20, true)));
        assert_eq!(after(film, &[copy(4)], &[copy(8)]), Ok((20, true)));
        assert_eq!(after(film, &[broken(0x41)], &[copy(3)]), Ok((20, true)));
        // What comes after the next one that depends on nothing is whole.
        let next = [film.plain(At(5, 0), &[], 30), copy(6)];
        assert_eq!(after(film, &[], &next), Ok((30, false)));

        // One that is there but refused, as there is only room for two.
        let after = |refused: &Put, next: &Put| {
            let mut decoder = film.decoder(2048);
            push(&mut decoder, &film.first(10)).unwrap();
            push(&mut decoder, &film.plain(At(1, 0), &[], 20)).unwrap();
            push(&mut decoder, refused).unwrap_err();
            assert_eq!(ready(&mut decoder).len(), 2);
            push(&mut decoder, next)?;
            decoder.finish();
            Ok(ready(&mut decoder).pop().unwrap())
        };
        let refused = film.plain(At(2, 0), &[], 30);
        assert_eq!(after(&refused, &copy(3)), Ok((vec![20; 4], true)));
        // Nothing from before a new start is in its place.
        let found = after(&film.first(30), &copy(1));
        assert_eq!(found, Err(Error::NoReference));
    }
}

#[test]
fn a_broken_slice_of_a_picture_changes_nothing_about_others() {
    let half = marked(WHOLE.header(0x41, 7, At(2, 0)), &[]);
    let half = half.se([0]).ue([1, 25]).align();
    let half = (0..256).fold(half, |put, _| put.u(8, 30));
    // The one before it, and then that.
    for (moves, expected) in [(&[0, 1][..], (20, false)), (&[], (30, true))] {
        let pictures = [
            WHOLE.first(10),
            WHOLE.plain(At(1, 0), &[], 20),
            half.clone(),
            broken(0x41),
            WHOLE.copy(At(3, 0), moves, 1),
        ];
        let found = last_after(WHOLE, &pictures);
        let found = found.map(|(values, is_damaged)| (values[0], is_damaged));
        assert_eq!(found, Ok(expected));
    }
}

#[test]
fn what_a_refused_picture_says_about_others_counts() {
    // There is no room for more than four.
    let after = |refused: &Put, next: &Put| {
        let mut decoder = WHOLE.decoder(4096);
        for put in four(&[]) {
            push(&mut decoder, &put).unwrap();
        }
        assert_eq!(push(&mut decoder, refused), Err(Error::OverLimit(4096)));
        // The rest of it changes nothing.
        assert_eq!(push(&mut decoder, refused), Err(Error::OverLimit(4096)));
        assert_eq!(ready(&mut decoder).len(), 4);
        push(&mut decoder, next)?;
        Ok(ready(&mut decoder).pop().unwrap())
    };
    let plain = |marks: &[u32]| WHOLE.plain(At(4, 0), marks, 50);
    let next = |number| WHOLE.copy(At(number, 0), &[], 3);
    // The oldest one goes. In place of itself is the nearest one in the list.
    let found = after(&plain(&[]), &next(5));
    assert_eq!(found, Ok((vec![40, 40, 30, 30], true)));
    // Picture 3 goes.
    let found = after(&plain(&[1, 0]), &next(5));
    assert_eq!(found, Ok((vec![30, 30, 20, 20], true)));
    // All go.
    let found = after(&plain(&[5]), &next(1));
    assert_eq!(found, Err(Error::NoReference));
    assert_eq!(after(&WHOLE.first(50), &next(1)), Err(Error::NoReference));
}

#[test]
fn pictures_wait_as_long_as_the_level_allows() {
    // The profile, the constraints, the level, and the size in macroblocks.
    for (sets, size, expected) in [
        // 4 of 99 macroblocks have room at the levels 1 and 1b, 9 at level 1.1, and never more than 16.
        ([66, 0, 10], [11, 9], 4),
        ([66, 0x10, 11], [11, 9], 4),
        ([66, 0, 11], [11, 9], 9),
        ([100, 0, 41], [11, 9], 16),
        ([100, 0, 12], [22, 18], 6),
        ([100, 0, 13], [22, 18], 6),
        ([100, 0, 20], [22, 18], 6),
        ([100, 0, 21], [22, 18], 12),
        ([100, 0, 22], [45, 36], 5),
        ([100, 0, 30], [45, 36], 5),
        ([100, 0, 31], [45, 36], 11),
        ([100, 0, 32], [80, 45], 5),
        ([100, 0, 40], [80, 45], 9),
        ([100, 0, 41], [80, 45], 9),
        ([100, 0, 42], [128, 68], 4),
        ([100, 0, 50], [120, 68], 13),
        ([100, 0, 51], [160, 90], 12),
        // No picture depends on others here, so none waits.
        ([100, 0x10, 41], [11, 9], 0),
        ([244, 0x10, 41], [11, 9], 0),
        ([66, 0x10, 41], [11, 9], 16),
    ] {
        let set = sets
            .iter()
            .fold(Put::new(0x67), |put, &byte| put.u(8, byte));
        let set = set.ue([0]);
        let set = if sets[0] == 66 {
            set
        } else {
            set.ue([1, 0, 0]).bits("0 0")
        };
        // The place in the order has 8 bits.
        let set = set.ue([0, 0, 4, 1]).bits("0").ue(size.map(|size| size - 1));
        let picture = Put::new(0x68).ue([0, 0]).bits("0 0").ue([0, 0, 0]);
        let picture = picture.bits("0 00").se([0, 0, 0]).bits("1 0 0");
        let mut decoder = Decoder::new(Sets::new(), 1 << 30);
        for put in [set.bits("1 1 0 0"), picture] {
            push(&mut decoder, &put).unwrap();
        }
        // Each macroblock is the mean of what is around it, and then none changes.
        let count = size[0] * size[1];
        let first = Put::new(0x65).ue([0, 7, 0]).u(4, 0).ue([0]).u(8, 0);
        let first = first.bits("0 0").se([0]).ue([1]);
        let first = (0..count).fold(first, |put, _| put.ue([3, 0]).se([0]).bits("1"));
        push(&mut decoder, &first).unwrap();
        let mut number = 0;
        while decoder.next_picture().is_none() {
            number += 1;
            let next = Put::new(0x41).ue([0, 5, 0]).u(4, number % 16);
            let next = next.u(8, 2 * number).bits("0 0 0").se([0]).ue([1, count]);
            push(&mut decoder, &next).unwrap();
        }
        assert_eq!(number, expected, "{sets:?} {size:?}");
    }
}

#[test]
fn what_depends_on_a_damaged_picture_is_damaged() {
    let film = Film {
        references: 4,
        reordered: Some(0),
        ..FOUR
    };
    let mut decoder = film.decoder(1 << 20);
    push(&mut decoder, &film.first(10)).unwrap();
    // It ends after the first macroblock.
    let header = film.header(0x41, 5, At(1, 2));
    let broken = marked(header.bits("0 0"), &[]).se([0]).ue([1, 0, 0]);
    push(&mut decoder, &broken.se([0, 0]).ue([0])).unwrap();
    // All of the last one, all of the first one, and all of what depends on the last one.
    push(
        &mut decoder,
        &copied(film.header(0x41, 5, At(2, 4)), &[], 1, Some(&[])),
    )
    .unwrap();
    push(&mut decoder, &film.copy(At(3, 6), &[0, 2], 1)).unwrap();
    push(&mut decoder, &film.copy(At(3, 8), &[], 1)).unwrap();
    push(&mut decoder, &film.first(60)).unwrap();
    push(&mut decoder, &film.copy(At(1, 2), &[], 1)).unwrap();
    let found = ready(&mut decoder);
    let partly = vec![10, 128, 128, 128];
    let expected = [
        (vec![10; 4], false),
        (partly.clone(), true),
        (partly.clone(), true),
        (vec![10; 4], false),
        (partly, true),
        (vec![60; 4], false),
        (vec![60; 4], false),
    ];
    assert_eq!(found, expected);
}

#[test]
fn a_slice_needs_a_picture_to_depend_on() {
    let mut decoder = FOUR.decoder(1 << 20);
    let copy = FOUR.copy(At(1, 0), &[], 1);
    assert_eq!(push(&mut decoder, &copy), Err(Error::NoReference));
    push(&mut decoder, &FOUR.first(10)).unwrap();
    push(&mut decoder, &copy).unwrap();
    // Nothing of a part of the stream is left for the next one.
    decoder.finish();
    assert_eq!(push(&mut decoder, &copy), Err(Error::NoReference));
    decoder.finish();
    assert_eq!(ready(&mut decoder), vec![(vec![10; 4], false); 2]);
}

#[test]
fn pictures_are_shown_in_their_order() {
    let film = Film {
        references: 4,
        reordered: Some(1),
        ..FOUR
    };
    let mut decoder = film.decoder(1 << 20);
    let mut shown = |put: &Put| {
        push(&mut decoder, put).unwrap();
        let ready = ready(&mut decoder);
        ready
            .iter()
            .map(|(values, _)| values[0])
            .collect::<Vec<_>>()
    };
    // Each waits until one more is there.
    assert_eq!(shown(&film.first(10)), []);
    assert_eq!(shown(&film.plain(At(1, 4), &[], 30)), [10]);
    assert_eq!(shown(&film.plain(At(2, 2), &[], 20)), [20]);
    assert_eq!(shown(&film.plain(At(3, 8), &[], 50)), [30]);
    // The places have 4 bits: this is 6 after 16, and not before.
    assert_eq!(shown(&film.plain(At(4, 14), &[], 60)), [50]);
    assert_eq!(shown(&film.plain(At(5, 4), &[], 80)), [60]);
    assert_eq!(shown(&film.plain(At(6, 0), &[], 70)), [70]);
    // One that starts everything over comes after all before it, whatever its place, and those after count from it.
    assert_eq!(shown(&film.plain(At(7, 6), &[5], 90)), [80]);
    assert_eq!(shown(&film.plain(At(1, 4), &[], 110)), [90]);
    assert_eq!(shown(&film.plain(At(2, 2), &[], 100)), [100]);
    // So does one that doesn't depend on others.
    assert_eq!(shown(&film.first(120)), [110]);
    decoder.finish();
    assert_eq!(ready(&mut decoder), [(vec![120; 4], false)]);
}

/// NVENC makes such streams, with fewer pictures that wait than it says.
#[test]
fn pictures_that_others_need_dont_change_the_order() {
    let film = Film {
        references: 3,
        reordered: Some(2),
        ..FOUR
    };
    let mut decoder = film.decoder(1 << 20);
    push(&mut decoder, &film.first(0)).unwrap();
    // When the fourth is there, the first of these isn't needed any more, but waits. With the next two there would be
    // no room left for another.
    for (number, order) in [(1, 5), (2, 1), (3, 2), (4, 3), (5, 4), (6, 7), (7, 6)] {
        push(&mut decoder, &film.plain(At(number, order), &[], order)).unwrap();
    }
    decoder.finish();
    let shown: Vec<u8> = (ready(&mut decoder).iter())
        .map(|(values, _)| values[0])
        .collect();
    assert_eq!(shown, [0, 1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn pictures_that_are_kept_count_for_the_limit() {
    // 1024 bytes each.
    for (most, count) in [(2048, 2), (3071, 2), (3072, 3), (4096, 4), (5120, 9)] {
        let mut decoder = FOUR.decoder(most);
        push(&mut decoder, &FOUR.first(0)).unwrap();
        for number in 1..count {
            assert_eq!(ready(&mut decoder).len(), 1);
            push(&mut decoder, &FOUR.plain(At(number, 0), &[], number)).unwrap();
        }
        ready(&mut decoder);
        let next = push(&mut decoder, &FOUR.plain(At(count, 0), &[], count));
        let is_enough = most == 5120;
        let expected = if is_enough {
            Ok(())
        } else {
            Err(Error::OverLimit(most))
        };
        assert_eq!(next, expected, "{most}");
    }
}

/// Pictures say when they are shown, and none waits.
const TIMED: Film = Film {
    reordered: Some(0),
    ..FOUR
};

#[test]
fn a_refused_slice_ends_the_picture_before_it() {
    let film = Film {
        has_fields: true,
        ..WHOLE
    };
    let missing = Err(Error::Unsupported(Feature::Fields));

    // Two whole pictures with the same number, which is fine as another picture is between them.
    let mut decoder = film.decoder(1 << 20);
    push(&mut decoder, &film.first(10)).unwrap();
    assert_eq!(push(&mut decoder, &field(0x41, 1)), missing);
    push(&mut decoder, &film.first(200)).unwrap();
    let whole = |value| (vec![value; 2], false);
    assert_eq!(ready(&mut decoder), [whole(10), whole(200)]);

    // The first macroblock of one, and the second one of the other.
    let mut decoder = film.decoder(1 << 20);
    push(&mut decoder, &film.one(0, 10)).unwrap();
    assert_eq!(push(&mut decoder, &field(0x41, 1)), missing);
    push(&mut decoder, &film.one(1, 200)).unwrap();
    decoder.finish();
    let expected = [(vec![10, 128], true), (vec![128, 200], true)];
    assert_eq!(ready(&mut decoder), expected);
}

/// The first two of each list.
const EACH: [(usize, u32); 4] = [(0, 0), (0, 1), (1, 0), (1, 1)];

#[test]
fn lists_of_b_slices_start_with_the_pictures_shown_next_to_it() {
    // Shown at 0, 8, 4 and 12.
    let pictures = |marks: &[u32], moves, from| {
        let pictures = [
            TIMED.first(10),
            TIMED.plain(At(1, 8), &[], 20),
            TIMED.plain(At(2, 4), &[], 30),
            TIMED.plain(At(3, 12), marks, 40),
            TIMED.taken(At(4, 6), [4, 4], moves, from),
        ];
        last(TIMED, &pictures)
    };
    let all = |list| [0, 1, 2, 3].map(|index| (list, index));
    let none: [&[u32]; 2] = [&[]; 2];
    assert_eq!(pictures(&[], none, all(0)), (vec![30, 10, 20, 40], false));
    assert_eq!(pictures(&[], none, all(1)), (vec![20, 40, 30, 10], false));

    // The one at 4 is kept for long.
    let marks = [4, 1, 3, 0, 0];
    assert_eq!(
        pictures(&marks, none, all(0)),
        (vec![10, 20, 40, 30], false)
    );
    assert_eq!(
        pictures(&marks, none, all(1)),
        (vec![20, 40, 10, 30], false)
    );

    // Each list can be changed by itself: first the one 4 before, and first the one 2 before.
    let moves: [&[u32]; 2] = [&[0, 3], &[0, 1]];
    assert_eq!(pictures(&[], moves, EACH), (vec![10, 30, 30, 20], false));
}

#[test]
fn the_second_list_starts_with_another_picture_if_it_is_like_the_first() {
    // All are shown before the last one.
    let after = |counts, from| {
        let pictures = [
            TIMED.first(10),
            TIMED.plain(At(1, 2), &[], 20),
            TIMED.plain(At(2, 4), &[], 30),
            TIMED.taken(At(3, 6), counts, [&[]; 2], from),
        ];
        last(TIMED, &pictures)
    };
    assert_eq!(after([3, 3], EACH), (vec![30, 20, 20, 30], false));
    // What counts is the lists before they are cut to their lengths.
    let from = [(0, 0), (1, 0), (0, 0), (1, 0)];
    assert_eq!(after([1, 1], from), (vec![30, 20, 30, 20], false));

    // There is no other one.
    let pictures = [
        TIMED.first(10),
        TIMED.taken(At(1, 2), [1, 1], [&[]; 2], from),
    ];
    assert_eq!(last(TIMED, &pictures), (vec![10; 4], false));
}

#[test]
fn b_slices_leave_out_missing_frames_that_have_no_time() {
    let after = |film: Film, from| {
        let pictures = [
            film.first(10),
            film.plain(At(1, 2), &[], 20),
            // 2 is missing.
            film.plain(At(3, 8), &[], 40),
            film.taken(At(4, 6), [2, 2], [&[]; 2], from),
        ];
        last(film, &pictures)
    };
    assert_eq!(after(TIMED, EACH), (vec![20, 10, 40, 20], false));
    // If it is lost, nobody knows where it would be.
    let film = Film {
        has_gaps: false,
        ..TIMED
    };
    assert_eq!(after(film, EACH), (vec![20, 10, 40, 20], true));
    // Here the number says when it would have been shown: right before 3, which is the nearest one.
    assert_eq!(after(FOUR, EACH), (vec![40, 40, 40, 40], true));
}

/// Nobody knows which pictures there were before the start, but only that they were shown before it.
#[test]
fn b_slices_need_what_was_there_before_the_start() {
    let near = |at, counts| TIMED.taken(at, counts, [&[]; 2], [(0, 0), (1, 0), (0, 0), (1, 0)]);
    let start = TIMED.plain(At(1, 8), &[], 40);
    let after = |others: &[Put]| {
        let pictures = [slice::from_ref(&start), others].concat();
        last(TIMED, &pictures)
    };
    // It is shown before the start, in between two pictures of which one is missing.
    let is_damaged = |others: &[Put]| after(others).1;
    assert!(is_damaged(&[near(At(2, 4), [1, 1])]));
    assert!(is_damaged(&[near(At(2, 4), [2, 2])]));
    assert!(is_damaged(&[TIMED.direct(At(2, 4), false, [1, 1])]));
    // The second list would start with one from before the start.
    assert!(is_damaged(&[near(At(2, 10), [1, 1])]));
    // It is shown between the start and the one after it.
    let next = TIMED.plain(At(2, 12), &[], 50);
    let between = [next, near(At(3, 10), [1, 1])];
    assert_eq!(after(&between), (vec![40, 50, 40, 50], false));

    // The start is there, but can't be read.
    let pictures = [broken(0x65), start.clone(), near(At(2, 4), [1, 1])];
    assert!(last_after(TIMED, &pictures).unwrap().1);
}

/// What is lost may be the nearest one, even if frames can be left out. That is over once as many others have come as
/// there can be.
#[test]
fn b_slices_after_a_loss_are_damaged() {
    let film = Film {
        references: 2,
        ..TIMED
    };
    let one = |at, list| film.taken(at, [1, 1], [&[]; 2], [(list, 0); 4]);
    let first = film.first(10);
    let lost = broken(0x41);
    for (order, now, list) in [(7, 4, 1), (3, 7, 0)] {
        let next = film.plain(At(2, order), &[], 40);
        let pictures = [first.clone(), next.clone(), one(At(3, now), list)];
        assert_eq!(last(film, &pictures), (vec![40; 4], false));
        let pictures = [first.clone(), lost.clone(), next, one(At(3, now), list)];
        assert_eq!(last_after(film, &pictures), Ok((vec![40; 4], true)));
    }
    // It could have been the start of another part, whose numbers fit.
    let next = film.plain(At(1, 8), &[], 40);
    let pictures = [first.clone(), broken(0x65), next, one(At(2, 4), 1)];
    assert_eq!(last_after(film, &pictures), Ok((vec![40; 4], true)));

    let two = [At(2, 3), At(3, 7)].map(|at| film.plain(at, &[], 40));
    let pictures = [&[first, lost][..], &two, &[one(At(4, 5), 1)]].concat();
    assert_eq!(last_after(film, &pictures), Ok((vec![40; 4], false)));
}

#[test]
fn b_slices_after_refused_fields_are_damaged() {
    let film = Film {
        has_fields: true,
        references: 2,
        ..TIMED
    };
    // Two fields that belong together.
    let pair = |units: [u8; 2], number, order| {
        [(0, "1 0"), (1, "1 1")].map(|(which, structure)| {
            let put = Put::new(units[which]).ue([0, 7, 0]).u(4, number);
            let put = put.bits(structure);
            let is_first = units[which] == 0x65;
            let put = if is_first { put.ue([0]) } else { put };
            let put = put.u(4, order).bits(if is_first { "0 0" } else { "0" });
            put.se([0]).ue([1])
        })
    };
    let one = |at, list: usize| {
        let put = two(film.header(0x01, 6, at), true, [1, 1], [&[]; 2]);
        (0..4).fold(put.se([0]).ue([1]), |put, _| {
            put.ue([0, 1 + u32::from(list == 1)]).se([0, 0]).ue([0])
        })
    };
    let next = |at| film.plain(at, &[], 40);
    let later = pair([0x41; 2], 1, 6);
    for (order, now, list) in [(7, 4, 1), (4, 7, 0)] {
        let pictures = [
            &[film.first(10)],
            &later[..],
            &[next(At(2, order)), one(At(3, now), list)],
        ];
        let expected = Ok((vec![40; 2], true));
        assert_eq!(last_after(film, &pictures.concat()), expected);
    }
    let first = pair([0x65, 0x41], 0, 0);
    let rest = [next(At(1, 8)), one(At(2, 4), 0)];
    let pictures = [&first[..], &rest].concat();
    assert_eq!(last_after(film, &pictures), Ok((vec![40; 2], true)));
    // Both can have been forgotten then.
    let rest = [next(At(1, 8)), next(At(2, 4)), one(At(3, 6), 0)];
    let pictures = [&first[..], &rest].concat();
    assert_eq!(last_after(film, &pictures), Ok((vec![40; 2], false)));
}

#[test]
fn a_picture_that_starts_numbers_over_does_so_for_its_time() {
    let pictures = [
        TIMED.first(10),
        TIMED.plain(At(1, 8), &[5], 20),
        TIMED.plain(At(1, 4), &[], 30),
        TIMED.taken(At(2, 2), [2, 2], [&[]; 2], EACH),
    ];
    assert_eq!(last(TIMED, &pictures), (vec![20, 30, 30, 20], false));
}

#[test]
fn samples_can_count_by_their_time() {
    let film = Film { mix: 2, ..TIMED };
    let between = |times: [u32; 2], marks: &[u32], now| {
        let pictures = [
            film.first(10),
            film.plain(At(1, times[0]), &[], 40),
            film.plain(At(2, times[1]), marks, 72),
            film.direct(At(3, now), true, [1, 1]),
        ];
        let (values, is_damaged) = last(film, &pictures);
        assert!(!is_damaged);
        values[0]
    };
    // Between both, and after both: 72 + (72 - 40) / 2.
    assert_eq!(between([2, 10], &[], 4), 48);
    assert_eq!(between([2, 10], &[], 6), 56);
    assert_eq!(between([2, 6], &[], 8), 88);
    // The one at 2 is kept for long, so the one at 0 is before this. Its time still counts.
    assert_eq!(between([2, 10], &[4, 1, 3, 0, 0], 5), 41);
    // Two that are kept for long have no time, so this is the mean.
    let marks = [4, 2, 3, 0, 0, 3, 1, 1];
    let pictures = [
        film.first(10),
        film.plain(At(1, 2), &[], 40),
        film.plain(At(2, 4), &marks, 90),
        film.direct(At(3, 6), true, [2, 2]),
    ];
    assert_eq!(last(film, &pictures).0, [65; 4]);
}

/// Pictures at 0 and 2, and one at 8 whose first half comes from the second one, and the other half from the first one.
/// Each half is a slice, and has it as the first one in its list.
fn halves() -> Vec<Put> {
    let half = |first, moves: &[u32]| {
        let put = TIMED.header_from(first, 0x41, 5, At(2, 8)).bits("1");
        let put = put.ue([0]).bits("1").ue(moves.iter().copied()).ue([3]);
        // Two that are not skipped, from the same place, and without levels.
        let put = marked(put, &[]).se([0]).ue([1]);
        (0..2).fold(put, |put, _| put.ue([0, 0]).se([0, 0]).ue([0]))
    };
    vec![
        TIMED.first(10),
        TIMED.plain(At(1, 2), &[], 20),
        half(0, &[0, 0]),
        half(2, &[0, 1]),
    ]
}

#[test]
fn what_follows_another_picture_depends_on_the_same_ones() {
    let after = |counts| {
        let mut pictures = halves();
        pictures.push(TIMED.direct(At(3, 4), false, counts));
        last(TIMED, &pictures)
    };
    assert_eq!(after([2, 1]), (vec![20, 20, 10, 10], false));
    // The one at 0 is not in the list, so it is the first one. The standard rules this out, and yet some of its own
    // test streams do so.
    assert_eq!(after([1, 1]), (vec![20, 20, 15, 15], false));
}

#[test]
fn what_follows_a_damaged_picture_is_damaged() {
    let half = TIMED.header(0x41, 7, At(2, 8));
    let half = sample(marked(half, &[]).se([0]).ue([1]), 30);
    // The first macroblock says that all after it come from the first list, unless something moves there.
    let first = two(TIMED.header(0x01, 6, At(3, 4)), true, [1, 1], [&[]; 2]);
    let first = first.se([0]).ue([1, 0, 1]).se([0, 0]).ue([0, 3]);
    let after = |third: &Put| {
        let pictures = [
            TIMED.first(10),
            TIMED.plain(At(1, 2), &[], 20),
            third.clone(),
            first.clone(),
        ];
        last(TIMED, &pictures)
    };
    let whole = TIMED.plain(At(2, 8), &[], 30);
    assert_eq!(after(&whole), (vec![20; 4], false));
    assert_eq!(after(&half), (vec![20; 4], true));
}

#[test]
fn what_comes_from_the_same_picture_by_way_of_another_list_is_not_smoothed() {
    // The second half is a bit brighter.
    let bright = |put: Put| {
        let put = put.se([0]).ue([1]);
        [100, 100, 104, 104].into_iter().fold(put, sample)
    };
    let smooth = |put: Put| put.se([25]).ue([0]).se([6, 6]);
    let after = |index| {
        // It is the second one in the list, which starts with the latest one.
        let first = TIMED.header(0x01, 5, At(2, 4)).bits("1").ue([1]).bits("0");
        let first = (0..2).fold(smooth(first), |put, _| {
            one_of(put.ue([0, 0]), 1, 2).se([0, 0]).ue([0])
        });
        let second = TIMED.header_from(2, 0x01, 6, At(2, 4));
        let second = two(second, true, [2, 2], [&[]; 2]);
        let second = (0..2).fold(smooth(second), |put, _| {
            one_of(put.ue([0, 2]), index, 2).se([0, 0]).ue([0])
        });
        let pictures = [
            bright(TIMED.header(0x65, 7, At(0, 0)).bits("0 0")),
            bright(marked(TIMED.header(0x41, 7, At(1, 8)), &[])),
            first,
            second,
        ];
        last(TIMED, &pictures)
    };
    assert_eq!(after(1), (vec![100, 100, 104, 104], false));
    // By equation 8-475, ((104 - 100) * 4 + (100 - 104) + 4) / 8 less.
    assert_eq!(after(0), (vec![100, 100, 102, 104], false));
}
