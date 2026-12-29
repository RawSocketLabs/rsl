//! Pictures.

use media_h264::{Decoder, Error, Feature, Sets, Shown, Unit};
use media_picture::{Layout, Picture};

use crate::put::Put;

/// Parameter sets with number 0, and slices that go with them.
#[derive(Clone, Copy)]
#[expect(clippy::struct_excessive_bools, reason = "each is a flag of the sets")]
struct Stream {
    /// `chroma_format_idc`
    format: u32,

    /// `separate_colour_plane_flag`
    is_separate: bool,

    /// `bit_depth_luma_minus8` and `bit_depth_chroma_minus8`, and 8 more.
    bits: [u32; 2],

    /// `qpprime_y_zero_transform_bypass_flag`
    has_lossless: bool,

    /// What all numbers of the scaling lists for luma and both planes of color are. 16 is the usual one.
    scales: [i32; 3],

    /// `chroma_qp_index_offset`
    color_offset: i32,

    /// How many macroblocks there are in a row and in a column.
    size: [u32; 2],

    /// How many steps are hidden on the left, on the right, on top and at the bottom.
    hidden: [u32; 4],

    /// `entropy_coding_mode_flag`
    has_cabac: bool,

    /// `frame_mbs_only_flag`
    has_frames_only: bool,

    /// `redundant_pic_cnt_present_flag`
    has_redundant: bool,
}

/// Plain gray.
const GRAY: Stream = Stream {
    format: 0,
    is_separate: false,
    bits: [8; 2],
    has_lossless: false,
    scales: [16; 3],
    color_offset: 0,
    size: [2, 1],
    hidden: [0; 4],
    has_cabac: false,
    has_frames_only: true,
    has_redundant: false,
};

/// Any number of bytes.
const NO_LIMIT: u64 = u64::MAX;

impl Stream {
    fn sequence_set(&self) -> Vec<u8> {
        let put = Put::new(0x67).u(8, 244).u(8, 0).u(8, 41);
        let mut put = put.ue([0, self.format]);
        if self.format == 3 {
            put = put.u(1, self.is_separate.into());
        }
        let put = put.ue(self.bits.map(|bits| bits - 8));
        let mut put = put.u(1, self.has_lossless.into()).bits("1");
        for scale in self.scales {
            put = put.bits("1").se([scale - 8]).se([0; 15]);
        }
        // The other lists are like these, or the usual ones.
        let put = put.bits(&"0".repeat(if self.format == 3 { 9 } else { 5 }));
        // Numbers of frames have 4 bits, pictures come in the order in which they are shown, and need one other.
        let put = put.ue([0, 2, 1]).bits("0");
        let put = put.ue(self.size.map(|size| size - 1));
        let put = put.bits(if self.has_frames_only { "1 1" } else { "0 0 1" });
        put.bits("1").ue(self.hidden).bits("0").unit()
    }

    fn picture_set(&self) -> Vec<u8> {
        let put = Put::new(0x68).ue([0, 0]);
        let put = put.u(1, self.has_cabac.into()).bits("0").ue([0, 0, 0]);
        let put = put.bits("0 00").se([0, 0, self.color_offset]).bits("1 0");
        put.u(1, self.has_redundant.into()).unit()
    }

    /// A decoder that has both sets.
    fn decoder(&self, most: u64) -> Decoder {
        let mut decoder = Decoder::new(Sets::new(), most);
        push(&mut decoder, &self.sequence_set()).unwrap();
        push(&mut decoder, &self.picture_set()).unwrap();
        decoder
    }
}

/// The start of an I slice from a macroblock on, of the picture with this number (`idr_pic_id`), up to its first
/// macroblock. No edges are smoothed, and the quantizer is 26.
fn slice(first: u32, picture: u32) -> Put {
    Put::new(0x65)
        .ue([first, 7, 0])
        .bits("0000")
        .ue([picture])
        .bits("00")
        .se([0])
        .ue([1])
}

/// The same, but all edges are smoothed, as much as possible. The quantizer is 26 more than `quantizer`.
fn smooth_slice(first: u32, picture: u32, quantizer: i32) -> Put {
    let put = Put::new(0x65).ue([first, 7, 0]).bits("0000").ue([picture]);
    put.bits("00").se([quantizer]).ue([0]).se([6, 6])
}

/// A macroblock with samples as they are (`I_PCM`). `bits` is how many each has.
fn stored(put: Put, bits: usize, samples: impl IntoIterator<Item = u32>) -> Put {
    let put = put.ue([25]).align();
    samples
        .into_iter()
        .fold(put, |put, sample| put.u(bits, sample))
}

/// A gray macroblock all of whose samples are the mean of those around it (`I_16x16_2_0_0`).
fn mean(put: Put) -> Put {
    // No change of the quantizer, and no levels.
    put.ue([3]).se([0]).bits("1")
}

/// The same, but with a level for the mean, and with a change of the quantizer. The macroblocks around it must have no
/// other levels.
fn level(put: Put, step: i32, level: i32) -> Put {
    level_of_luma(put.ue([3]).se([step]), level)
}

/// A block with one level at the first place, or none (section 9.2). `counts` has the codes for none, one that is 1 or
/// -1, and another one.
fn one_level(put: Put, counts: [&str; 3], level: i32) -> Put {
    let sign = u32::from(level < 0);
    // No zeros come before it.
    match level.unsigned_abs() {
        0 => put.bits(counts[0]),
        1 => put.bits(counts[1]).u(1, sign).bits("1"),
        size => {
            let code = 2 * size - 4 + sign;
            let put = put.bits(counts[2]);
            let put = match code {
                0..14 => put.u(code as usize + 1, 1),
                14..30 => put.u(15, 1).u(4, code - 14),
                30..4126 => put.u(16, 1).u(12, code - 30),
                _ => put.u(17, 1).u(13, code - 4126),
            };
            put.bits("1")
        }
    }
}

fn push(decoder: &mut Decoder, unit: &[u8]) -> Result<(), Error> {
    decoder.push(&Unit::new(unit).unwrap(), None)
}

/// The shown samples of a plane, row by row.
fn samples(shown: &Shown, plane: usize) -> Vec<Vec<u32>> {
    match &shown.picture {
        Picture::Eight(frame) => {
            let rows = frame.plane(plane).rows();
            rows.map(|row| row.iter().map(|&sample| sample.into()).collect())
                .collect()
        }
        Picture::Sixteen(frame) => {
            let rows = frame.plane(plane).rows();
            rows.map(|row| row.iter().map(|&sample| sample.into()).collect())
                .collect()
        }
    }
}

/// The first row of the first plane, with each sample that repeats only once.
fn first_row(shown: &Shown) -> Vec<u32> {
    let mut row = samples(shown, 0).swap_remove(0);
    row.dedup();
    row
}

#[test]
fn a_sequence_can_not_change_within_a_picture() {
    let mut decoder = GRAY.decoder(NO_LIMIT);
    push(&mut decoder, &stored(slice(0, 0), 8, [9; 256]).unit()).unwrap();
    // The same number, but another size, depth and layout.
    let other = Stream {
        format: 3,
        bits: [10; 2],
        size: [40, 30],
        ..GRAY
    };
    push(&mut decoder, &other.sequence_set()).unwrap();
    let slice = stored(slice(1000, 0), 10, [700; 768]).unit();
    push(&mut decoder, &slice).unwrap();
    decoder.finish();
    let first = decoder.next_picture().unwrap();
    assert!(first.is_damaged);
    assert_eq!(first_row(&first), [9, 128]);
    let second = decoder.next_picture().unwrap();
    assert!(second.is_damaged);
    assert_eq!(second.picture.format().layout, Layout::Yuv444);
    assert_eq!(samples(&second, 2)[25 * 16][..16], [700; 16]);
}

#[test]
fn stored_samples_come_out_as_they_are() {
    // Of the first sample of a plane, one that no other has.
    let value = |plane: usize, x: u32, y: u32, bits: u32| {
        (x + 40 * y + 77 * u32::try_from(plane).unwrap()) % (1 << bits)
    };
    for (format, layout) in [
        (0, Layout::Gray),
        (1, Layout::Yuv420),
        (2, Layout::Yuv422),
        (3, Layout::Yuv444),
    ] {
        for bits in [8, 9, 14] {
            for is_separate in [false, true] {
                if is_separate && format != 3 {
                    continue;
                }
                let stream = Stream {
                    format,
                    is_separate,
                    bits: [bits; 2],
                    size: [2, 2],
                    hidden: [1, 2, 3, 0],
                    ..GRAY
                };
                let name = format!("{layout:?}, {bits} bits, separate: {is_separate}");
                let plane = |plane: usize, address: u32| {
                    let (across, down) = layout.step(plane);
                    let (width, height) = (16 / across, 16 / down);
                    let (left, top) = (address % 2 * width, address / 2 * height);
                    let places = (0..width * height).map(move |at| (at % width, at / width));
                    places.map(move |(x, y)| value(plane, left + x, top + y, bits))
                };
                let planes = layout.planes();
                let mut decoder = stream.decoder(NO_LIMIT);
                let bits = bits as usize;
                if is_separate {
                    // Each plane has slices of its own, in any order.
                    for number in [2, 0, 1] {
                        let put = Put::new(0x65).ue([0, 7, 0]).u(2, number).bits("0000");
                        let put = put.ue([0]).bits("00").se([0]).ue([1]);
                        let number = number as usize;
                        let put = (0..4).fold(put, |put, address| {
                            stored(put, bits, plane(number, address))
                        });
                        assert!(decoder.next_picture().is_none(), "{name}");
                        push(&mut decoder, &put.unit()).unwrap();
                    }
                } else {
                    let put = (0..4).fold(slice(0, 0), |put, address| {
                        let all = (0..planes).flat_map(|number| plane(number, address));
                        stored(put, bits, all)
                    });
                    push(&mut decoder, &put.unit()).unwrap();
                }

                let shown = decoder.next_picture().expect("all of it was there");
                assert!(!shown.is_damaged, "{name}");
                let format = shown.picture.format();
                assert_eq!(
                    (format.layout, usize::from(format.luma_bits)),
                    (layout, bits)
                );
                // The steps of what is hidden are as large as a sample of color.
                let (across, down) = if planes > 1 { layout.step(1) } else { (1, 1) };
                let edges = [across, 32 - 2 * across, 3 * down, 32];
                for number in 0..planes {
                    let step = layout.step(number);
                    let columns = edges[0] / step.0..edges[1] / step.0;
                    let rows = edges[2] / step.1..edges[3] / step.1;
                    let expected: Vec<Vec<u32>> = rows
                        .map(|y| {
                            let row = columns.clone();
                            row.map(|x| value(number, x, y, format.bits(number).into()))
                                .collect()
                        })
                        .collect();
                    assert_eq!(samples(&shown, number), expected, "{name}, plane {number}");
                }
            }
        }
    }
}

#[test]
fn what_is_missing_or_broken_is_gray() {
    let stream = Stream {
        size: [4, 1],
        ..GRAY
    };
    let mut decoder = stream.decoder(NO_LIMIT);
    // The second macroblock is one that doesn't exist. The third never comes, and the last one comes first.
    let broken = stored(slice(0, 0), 8, [50; 256]).ue([26]).bits("1");
    let last = stored(slice(3, 0), 8, [90; 256]);
    push(&mut decoder, &last.unit()).unwrap();
    let error = push(&mut decoder, &broken.unit());
    assert_eq!(error, Err(Error::Value("mb_type")));
    assert!(decoder.next_picture().is_none());
    // The next picture ends it. Alone, each macroblock is gray, or like the one before it.
    let next = (0..4).fold(slice(0, 1), |put, _| mean(put));
    push(&mut decoder, &next.unit()).unwrap();
    let damaged = decoder.next_picture().unwrap();
    assert!(damaged.is_damaged);
    assert_eq!(first_row(&damaged), [50, 128, 90]);
    let whole = decoder.next_picture().unwrap();
    assert!(!whole.is_damaged);
    assert_eq!(first_row(&whole), [128]);
}

#[test]
fn a_slice_does_not_look_at_others() {
    let mut decoder = GRAY.decoder(NO_LIMIT);
    let first = stored(slice(0, 0), 8, [70; 256]);
    // Like `mean`, but the code that says that there are no levels is another one after so many.
    let first = first.ue([3]).se([0]).bits("0000 11");
    push(&mut decoder, &first.unit()).unwrap();
    push(&mut decoder, &stored(slice(0, 1), 8, [70; 256]).unit()).unwrap();
    push(&mut decoder, &mean(slice(1, 1)).unit()).unwrap();
    assert_eq!(first_row(&decoder.next_picture().unwrap()), [70]);
    assert_eq!(first_row(&decoder.next_picture().unwrap()), [70, 128]);
}

#[test]
fn a_picture_is_ready_once_it_is_whole() {
    let mut decoder = GRAY.decoder(NO_LIMIT);
    let slice = |first, picture, value| stored(slice(first, picture), 8, [value; 256]).unit();
    let mut push = |unit: &[u8], time| {
        let result = decoder.push(&Unit::new(unit).unwrap(), time);
        (result, decoder.next_picture())
    };
    let (result, shown) = push(&slice(0, 0, 1), Some(-5));
    assert!(result.is_ok() && shown.is_none());
    // The time of the first slice counts.
    let (result, shown) = push(&slice(1, 0, 2), Some(99));
    let shown = shown.unwrap();
    assert!(result.is_ok() && !shown.is_damaged);
    assert_eq!((first_row(&shown), shown.time), (vec![1, 2], Some(-5)));
    // The picture is whole, so there is no place for another slice of it.
    let (result, shown) = push(&slice(1, 0, 3), None);
    assert_eq!(result, Err(Error::Value("first_mb_in_slice")));
    assert!(shown.is_none());

    // After the end of a sequence, the same number is another picture (`nal_unit_type` 10).
    let (result, shown) = push(&slice(0, 0, 4), None);
    assert!(result.is_err() && shown.is_none());
    let (result, shown) = push(&[0x0A], None);
    assert!(result.is_ok() && shown.is_none());
    let (result, shown) = push(&slice(0, 0, 4), None);
    assert!(result.is_ok() && shown.is_none());
    let (result, shown) = push(&[0x0A], None);
    let shown = shown.unwrap();
    assert!(result.is_ok() && shown.is_damaged);
    assert_eq!((first_row(&shown), shown.time), (vec![4, 128], None));

    decoder.finish();
    assert!(decoder.next_picture().is_none());
}

#[test]
fn a_macroblock_comes_only_once() {
    let mut decoder = GRAY.decoder(NO_LIMIT);
    let slice = |value| stored(slice(0, 0), 8, [value; 256]).unit();
    push(&mut decoder, &slice(1)).unwrap();
    let error = push(&mut decoder, &slice(2));
    assert_eq!(error, Err(Error::Value("macroblock address")));
    decoder.finish();
    let shown = decoder.next_picture().unwrap();
    assert!(shown.is_damaged);
    assert_eq!(first_row(&shown), [1, 128]);
}

#[test]
fn redundant_slices_change_nothing() {
    let stream = Stream {
        has_redundant: true,
        ..GRAY
    };
    let slice = |first: u32, redundant: u32, value: u32| {
        let put = Put::new(0x65).ue([first, 7, 0]).bits("0000").ue([0]);
        let put = put.ue([redundant]).bits("00").se([0]).ue([1]);
        stored(put, 8, [value; 256]).unit()
    };
    let mut decoder = stream.decoder(NO_LIMIT);
    for (first, redundant, value) in [(0, 0, 1), (0, 1, 2), (1, 1, 3), (1, 0, 4)] {
        push(&mut decoder, &slice(first, redundant, value)).unwrap();
    }
    let shown = decoder.next_picture().unwrap();
    assert_eq!((first_row(&shown), shown.is_damaged), (vec![1, 4], false));
}

#[test]
fn what_can_not_be_decoded_yet_is_refused() {
    let has_fields = Stream {
        has_frames_only: false,
        ..GRAY
    };
    let field = Put::new(0x65).ue([0, 7, 0]).bits("0000 1 0").ue([0]);
    let field = field.bits("00").se([0]).ue([1]);
    for (stream, slice, feature) in [
        (GRAY, slice_of_b(), Feature::Bidirectional),
        (has_fields, field, Feature::Fields),
    ] {
        let mut decoder = stream.decoder(NO_LIMIT);
        let error = push(&mut decoder, &slice.bits("1111 1111").unit());
        assert_eq!(error, Err(Error::Unsupported(feature)));
        decoder.finish();
        assert!(decoder.next_picture().is_none(), "{feature}");
    }
}

#[test]
fn pictures_take_no_more_than_the_limit() {
    // 512 samples.
    let slice = mean(mean(slice(0, 0))).unit();
    let mut decoder = GRAY.decoder(511);
    assert_eq!(push(&mut decoder, &slice), Err(Error::OverLimit(511)));
    assert!(decoder.next_picture().is_none());
    let mut decoder = GRAY.decoder(512);
    push(&mut decoder, &slice).unwrap();
    assert!(decoder.next_picture().is_some());
}

/// A slice of a B picture (`frame_num` 1), which can't be decoded yet.
fn slice_of_b() -> Put {
    // `direct_spatial_mv_pred_flag`, `num_ref_idx_active_override_flag`, `ref_pic_list_modification_flag_l0` and the
    // same for `l1`, no marking, and no smoothing.
    let put = Put::new(0x41).ue([0, 6, 0]).bits("0001 1 0 0 0 0").se([0]);
    put.ue([1]).bits("1111 1111")
}

#[test]
fn a_refused_slice_ends_the_picture_before_it() {
    let half = |first, value| stored(slice(first, 0), 8, [value; 256]);
    let whole = |value| stored(half(0, value), 8, [value; 256]);
    let missing = Err(Error::Unsupported(Feature::Bidirectional));

    // Two whole pictures with the same number, which is fine as another picture is between them.
    let mut decoder = GRAY.decoder(NO_LIMIT);
    push(&mut decoder, &whole(10).unit()).unwrap();
    assert_eq!(push(&mut decoder, &slice_of_b().unit()), missing);
    push(&mut decoder, &whole(200).unit()).unwrap();
    for value in [10, 200] {
        let shown = decoder.next_picture().unwrap();
        assert_eq!((first_row(&shown), shown.is_damaged), (vec![value], false));
    }

    // The first half of one, and the second half of the other.
    let mut decoder = GRAY.decoder(NO_LIMIT);
    push(&mut decoder, &half(0, 10).unit()).unwrap();
    assert_eq!(push(&mut decoder, &slice_of_b().unit()), missing);
    push(&mut decoder, &half(1, 200).unit()).unwrap();
    decoder.finish();
    for row in [[10, 128], [128, 200]] {
        let shown = decoder.next_picture().unwrap();
        assert_eq!((first_row(&shown), shown.is_damaged), (row.to_vec(), true));
    }
}

#[test]
fn what_only_comes_before_a_picture_ends_the_last_one() {
    let half = |first, value| stored(slice(first, 0), 8, [value; 256]).unit();
    // A delimiter, information, and both parameter sets.
    for unit in [
        vec![0x09, 0xF0],
        vec![0x06, 5, 1, 0, 0x80],
        GRAY.sequence_set(),
        GRAY.picture_set(),
    ] {
        let mut decoder = GRAY.decoder(NO_LIMIT);
        push(&mut decoder, &half(0, 10)).unwrap();
        push(&mut decoder, &unit).unwrap();
        let first = decoder.next_picture().unwrap();
        assert_eq!((first_row(&first), first.is_damaged), (vec![10, 128], true));
        push(&mut decoder, &half(1, 200)).unwrap();
        decoder.finish();
        let second = decoder.next_picture().unwrap();
        assert_eq!(first_row(&second), [128, 200]);
        assert!(second.is_damaged && decoder.next_picture().is_none());
    }
}

#[test]
fn an_error_after_the_last_macroblock_is_damage() {
    let mut decoder = GRAY.decoder(NO_LIMIT);
    let slice = mean(mean(mean(slice(0, 0))));
    let error = push(&mut decoder, &slice.unit());
    assert_eq!(error, Err(Error::Value("macroblock address")));
    assert!(decoder.next_picture().unwrap().is_damaged);
}

#[test]
fn levels_of_color_that_there_is_no_place_for_are_refused() {
    for format in [0, 3] {
        let mut decoder = Stream { format, ..GRAY }.decoder(NO_LIMIT);
        // `I_16x16_2_1_0`
        let error = push(&mut decoder, &slice(0, 0).ue([7]).bits("1111 1111").unit());
        assert_eq!(error, Err(Error::Value("mb_type")));
    }
}

#[test]
fn levels_can_be_as_large_as_the_longest_codes() {
    let stream = Stream {
        size: [1, 1],
        ..GRAY
    };
    let mut decoder = stream.decoder(NO_LIMIT);
    // The quantizer is 0, so a level counts 10 * 16 / 64 / 64.
    let slice = level(slice(0, 0), -26, -2100);
    push(&mut decoder, &slice.unit()).unwrap();
    assert_eq!(first_row(&decoder.next_picture().unwrap()), [128 - 82]);
}

#[test]
fn stored_samples_are_smoothed_as_if_their_quantizer_was_0() {
    // FFmpeg takes -12 with 10 bits, for which fewer samples would change (section 8.7.2.1).
    let stream = Stream {
        bits: [10; 2],
        ..GRAY
    };
    let mut decoder = stream.decoder(NO_LIMIT);
    let first = stored(smooth_slice(0, 0, 0), 10, [472; 256]);
    push(&mut decoder, &first.unit()).unwrap();
    // Without the other slice, it is 512. The quantizer is 51.
    push(&mut decoder, &mean(smooth_slice(1, 0, 25)).unit()).unwrap();
    let shown = decoder.next_picture().unwrap();
    assert!(!shown.is_damaged);
    // Three on each side by equations 8-478 to 8-484, and then two at the next edge inside the second macroblock.
    let row = [472, 477, 482, 487, 497, 502, 507, 511, 513, 512];
    assert_eq!(first_row(&shown), row);
}

#[test]
fn macroblocks_are_predicted_from_what_is_not_smoothed() {
    // FFmpeg takes the smoothed row if there is no loss. See section 8.3.
    let stream = Stream {
        has_lossless: true,
        size: [2, 2],
        ..GRAY
    };
    let mut decoder = stream.decoder(NO_LIMIT);
    let first = stored(smooth_slice(0, 0, 0), 8, [118; 256]);
    // 14 more, with quantizer 51. There are other codes for the counts next to stored samples.
    let second = first.ue([3]).se([25]);
    let second = one_level(second, ["000011", "000001", "000000"], 1);
    // Both like the row above (`I_16x16_0_0_0`), with quantizer 0 and no levels.
    let third = second.ue([1]).se([1]).bits("000011");
    let slice = third.ue([1]).se([0]).bits("1");
    push(&mut decoder, &slice.unit()).unwrap();
    let shown = decoder.next_picture().unwrap();
    assert!(!shown.is_damaged);
    assert!(first_row(&shown).len() > 2, "the edge is smoothed");
    let mut last = samples(&shown, 0).swap_remove(31);
    last.dedup();
    assert_eq!(last, [118, 132]);
}

#[test]
fn edges_to_missing_macroblocks_are_not_smoothed() {
    let mut decoder = GRAY.decoder(NO_LIMIT);
    // 16, which is close to the 0 of samples that are not there yet.
    let slice = level(smooth_slice(1, 0, 25), 0, -8);
    push(&mut decoder, &slice.unit()).unwrap();
    decoder.finish();
    assert_eq!(first_row(&decoder.next_picture().unwrap()), [128, 16]);
}

/// A slice of a gray picture with different levels and quantizers for each `kind`. It starts with the bits of `start`.
fn varied(start: Put, kind: i32) -> Put {
    let put = start.se([7 + 6 * kind]);
    let put = if kind == 1 {
        put.ue([0]).se([3, -2])
    } else {
        put.ue([0]).se([kind, kind])
    };
    let steps = [[0, 6], [3, -7], [-5, 9], [2 * kind, -8], [1, 5], [-4, 3]];
    (steps.into_iter()).fold(put, |put, [step, size]| level(put, step, size))
}

/// The start of a P slice, for the first picture after one that doesn't depend on others. `plane` is only there if each
/// has slices of its own.
fn slice_of_p(plane: Option<u32>) -> Put {
    let put = Put::new(0x41).ue([0, 5, 0]);
    let put = plane.into_iter().fold(put, |put, plane| put.u(2, plane));
    // One picture in the list, which stays as it is, and the oldest one goes.
    put.bits("0001 0 0 0")
}

/// The rest of it, for `count` macroblocks that all come from the same distance and have no levels. All edges are
/// smoothed as much as possible.
fn moved(start: Put, count: u32, vector: [i32; 2], quantizer: i32) -> Put {
    let put = start.se([quantizer]).ue([0]).se([6, 6]);
    (0..count).fold(put, |put, index| {
        // Only the first vector is not as expected.
        let change = if index == 0 { vector } else { [0; 2] };
        put.ue([0, 0]).se(change).ue([0])
    })
}

#[test]
fn separate_planes_are_like_gray_pictures() {
    let separate = Stream {
        format: 3,
        is_separate: true,
        scales: [16, 30, 9],
        color_offset: -7,
        size: [3, 2],
        ..GRAY
    };
    let mut decoder = separate.decoder(NO_LIMIT);
    for (plane, kind) in [(2, 2), (0, 0), (1, 1)] {
        let start = Put::new(0x65).ue([0, 7, 0]).u(2, plane).bits("0000");
        let slice = varied(start.ue([0]).bits("00"), kind);
        push(&mut decoder, &slice.unit()).unwrap();
    }
    let shown = decoder.next_picture().unwrap();
    assert!(!shown.is_damaged);
    // Each plane of the next picture moves by itself.
    let vector = |kind: i32| [5 + kind, 3 - 2 * kind];
    for (plane, kind) in [(1, 1), (2, 2), (0, 0)] {
        let slice = moved(slice_of_p(Some(plane)), 6, vector(kind), 12);
        push(&mut decoder, &slice.unit()).unwrap();
    }
    let next = decoder.next_picture().unwrap();
    assert!(!next.is_damaged);
    for (plane, kind) in [(0, 0), (1, 1), (2, 2)] {
        let gray = Stream {
            format: 0,
            is_separate: false,
            scales: [separate.scales[plane]; 3],
            ..separate
        };
        let mut decoder = gray.decoder(NO_LIMIT);
        let start = Put::new(0x65).ue([0, 7, 0]).bits("0000");
        let slice = varied(start.ue([0]).bits("00"), kind);
        push(&mut decoder, &slice.unit()).unwrap();
        let alone = decoder.next_picture().unwrap();
        assert!(first_row(&alone).len() > 6, "the edges are smoothed");
        assert_eq!(samples(&shown, plane), samples(&alone, 0), "plane {plane}");
        let slice = moved(slice_of_p(None), 6, vector(kind), 12);
        push(&mut decoder, &slice.unit()).unwrap();
        let next_alone = decoder.next_picture().unwrap();
        assert_ne!(samples(&alone, 0), samples(&next_alone, 0));
        assert_eq!(samples(&next, plane), samples(&next_alone, 0), "{plane}");
    }
}

#[test]
fn luma_and_color_can_have_different_depths() {
    let decode = |luma: u32, color: u32, quantizer: i32| {
        let stream = Stream {
            format: 1,
            bits: [luma, color],
            color_offset: -12,
            ..GRAY
        };
        let slice = smooth_slice(0, 0, quantizer);
        // `I_16x16_2_1_0` with color that is the mean as well, and a level for each plane.
        let put = level_of_luma(slice.ue([7]).ue([0]).se([0]), 1);
        let put = level_of_color(level_of_color(put, 3), -2);
        // The next one has samples as they are.
        let put = put.ue([25]).align();
        let put = (0..256).fold(put, |put, _| put.u(luma as usize, (1 << (luma - 1)) + 9));
        let put = (0..128).fold(put, |put, _| put.u(color as usize, (1 << (color - 1)) + 5));
        let mut decoder = stream.decoder(NO_LIMIT);
        // The next picture comes from between the samples of this one.
        let next = moved(slice_of_p(None), 2, [5, 3], quantizer);
        [put, next].map(|put| {
            push(&mut decoder, &put.unit()).unwrap();
            let shown = decoder.next_picture().unwrap();
            assert!(!shown.is_damaged);
            shown
        })
    };
    for (luma, color) in [(8, 14), (14, 8), (9, 11), (11, 9)] {
        for quantizer in [-26, 14, 25] {
            let name = format!("{luma} and {color} bits, quantizer {}", quantizer + 26);
            let both = decode(luma, color, quantizer);
            let like_luma = decode(luma, luma, quantizer);
            let like_color = decode(color, color, quantizer);
            assert_ne!(samples(&both[0], 0), samples(&both[1], 0), "{name}");
            for (both, (like_luma, like_color)) in
                both.iter().zip(like_luma.iter().zip(&like_color))
            {
                assert_eq!(samples(both, 0), samples(like_luma, 0), "{name}");
                for plane in 1..3 {
                    let (own, other) = (samples(both, plane), samples(like_color, plane));
                    assert_eq!(own, other, "{name}, plane {plane}");
                }
            }
        }
    }
}

/// The DC levels of a macroblock without others next to it.
fn level_of_luma(put: Put, level: i32) -> Put {
    one_level(put, ["1", "01", "000101"], level)
}

/// Those of a plane of color in 4:2:0.
fn level_of_color(put: Put, level: i32) -> Put {
    one_level(put, ["01", "1", "000111"], level)
}

#[test]
fn slices_with_contexts_start_at_a_whole_byte() {
    let stream = Stream {
        has_cabac: true,
        ..GRAY
    };
    let slice = slice(0, 0);
    let filler = "1".repeat(slice.shown().len().next_multiple_of(8) - slice.shown().len());
    assert!(filler.len() > 1, "there is something to fill");
    let refused = |slice: Put, name| {
        let mut decoder = stream.decoder(NO_LIMIT);
        let error = push(&mut decoder, &slice.unit());
        assert_eq!(error, Err(Error::Value(name)));
        // Nothing of the picture is there.
        decoder.finish();
        assert!(decoder.next_picture().unwrap().is_damaged);
    };
    // The first 9 bits are 510, which is too large.
    refused(slice.clone().bits(&filler).u(16, 0xFF00), "codIOffset");
    let wrong = filler.replacen('1', "0", 1);
    refused(slice.bits(&wrong).u(16, 0), "cabac_alignment_one_bit");
}
