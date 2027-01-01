//! Tests of pictures that are made to be looked at.

use media_picture::{
    Color, Edges, Error, Format, Frame, Layout, Picture, Range, Rendering, Sample, Siting, Turn,
};
use proptest::prelude::*;

use crate::MOST;
use crate::model::Model;

/// A picture whose samples come from their plane and place.
fn made<S: Sample>(format: Format, sample: impl Fn(usize, usize, usize) -> u16) -> Picture {
    hiding::<S>(format, Edges::default(), sample)
}

/// The same with samples that are not to be seen. Places count from the first of these.
fn hiding<S: Sample>(
    format: Format,
    hidden: Edges,
    sample: impl Fn(usize, usize, usize) -> u16,
) -> Picture {
    let mut frame = Frame::<S>::new(format, hidden, MOST).expect("a good format");
    for plane in 0..format.layout.planes() {
        for (y, row) in frame.stored_mut(plane).rows_mut().enumerate() {
            for (x, to) in row.iter_mut().enumerate() {
                *to = S::try_from(sample(plane, x, y)).expect("in range");
            }
        }
    }
    frame.into()
}

/// The rows of all planes.
fn rows(picture: &Picture) -> Vec<Vec<Vec<u16>>> {
    (0..picture.format().layout.planes())
        .map(|index| match picture {
            Picture::Eight(frame) => {
                let rows = frame.plane(index).rows();
                rows.map(|row| row.iter().map(|&sample| sample.into()).collect())
                    .collect()
            }
            Picture::Sixteen(frame) => frame.plane(index).rows().map(<[u16]>::to_vec).collect(),
        })
        .collect()
}

/// The first sample of each plane.
fn first(picture: &Picture) -> Vec<u16> {
    rows(picture).iter().map(|plane| plane[0][0]).collect()
}

#[test]
fn a_container_can_locate_chroma_for_one_rendering_only() {
    let sample = |plane, x, y| match plane {
        0 => 128,
        1 => {
            if x == 0 {
                96
            } else {
                160
            }
        }
        _ => {
            if y == 0 {
                96
            } else {
                160
            }
        }
    };
    let mut format = Format::new(7, 5, Layout::Yuv420, 8);
    format.color = Color {
        primaries: 1,
        transfer: 1,
        matrix: 1,
        range: Range::Limited,
    };
    format.siting = Siting::TopLeft;
    let picture = made::<u8>(format, sample);
    format.siting = Siting::Center;
    let centered = made::<u8>(format, sample);

    // The placement applies before cutting through a shared sample and turning.
    let mut to = Rendering::new(4, 6);
    to.hidden.left = 1;
    to.hidden.top = 1;
    to.turn = Turn::Quarter;
    let render =
        |source: &Picture, to: &Rendering| rows(&source.rendered(Color::UNKNOWN, to).unwrap());
    let initial = render(&picture, &to);
    let expected = render(&centered, &to);
    assert_ne!(initial, expected);
    to.source_siting = Siting::Center;
    assert_eq!(render(&picture, &to), expected);
    assert_eq!(picture.format().siting, Siting::TopLeft);
    to.source_siting = Siting::Unspecified;
    assert_eq!(render(&picture, &to), initial);
}

#[test]
fn fine_lines_keep_their_light() {
    // Half of the light is 188, not 128.
    for turn in [0, 1] {
        let format = Format::new(64, 64, Layout::Gray, 8);
        let lines = made::<u8>(
            format,
            |_, x, y| if [x, y][turn] % 2 == 0 { 0 } else { 255 },
        );
        let color = Color {
            range: Range::Full,
            ..Color::SRGB
        };
        let small = lines
            .rendered(color, &Rendering::new(16, 16))
            .expect("smaller");
        assert_eq!(small.format().layout, Layout::Gray);
        assert_eq!(rows(&small), [vec![vec![188; 16]; 16]]);
    }
}

#[test]
fn nothing_is_lost_in_long_rows() {
    for (width, height) in [(1 << 22, 1), (1, 1 << 22)] {
        let format = Format::new(width, height, Layout::Gray, 8);
        let picture = made::<u8>(format, |_, _, _| 128);
        let color = Color {
            range: Range::Full,
            ..Color::SRGB
        };
        let mut to = Rendering::new(1, 1);
        to.bits = 16;
        let small = picture.rendered(color, &to).expect("smaller");
        assert_eq!(first(&small), [128 * 257], "{width} x {height}");
    }
}

#[test]
fn video_becomes_the_colors_that_it_stands_for() {
    // Black, white, and red, green and blue as BT.709, BT.601 and BT.2020 write them, with the usual rounding.
    for (matrix, bits, samples, expected) in [
        (1, 8, [16, 128, 128], [0, 0, 0]),
        (1, 8, [235, 128, 128], [255, 255, 255]),
        (1, 8, [63, 102, 240], [255, 0, 0]),
        (1, 8, [173, 42, 26], [0, 255, 0]),
        (1, 8, [32, 240, 118], [0, 0, 255]),
        (6, 8, [81, 90, 240], [255, 0, 0]),
        (5, 8, [145, 54, 34], [0, 255, 0]),
        (6, 8, [41, 240, 110], [0, 0, 255]),
        (9, 10, [294, 387, 960], [255, 0, 0]),
        (9, 10, [658, 189, 100], [0, 255, 0]),
    ] {
        let mut format = Format::new(4, 4, Layout::Yuv420, bits);
        // Below, only the numbers of a color that others say count.
        format.color.matrix = 7;
        let picture = made::<u16>(format, |plane, _, _| samples[plane]);
        let color = Color {
            primaries: 1,
            transfer: 1,
            matrix,
            range: Range::Limited,
        };
        let ours = first(
            &picture
                .rendered(color, &Rendering::new(3, 2))
                .expect("known"),
        );
        for (our, expected) in ours.iter().zip(expected) {
            assert!(
                our.abs_diff(expected) <= 1,
                "{matrix} {samples:?}: {ours:?}"
            );
        }
    }
}

#[test]
fn colors_beyond_the_screen_become_the_nearest() {
    // By the matrix of BT.2087, the red of BT.2020 has more than all of that of BT.709, and less than nothing of the
    // others. The last has 0.591, 0.0618 and 0.2064 there.
    for (light, expected) in [
        ([1.0, 0.0, 0.0], [255, 0, 0]),
        ([0.0, 1.0, 0.0], [0, 255, 0]),
        ([0.0, 0.0, 1.0], [0, 0, 255]),
        ([0.4, 0.1, 0.2], [202, 70, 125]),
    ] {
        let mut format = Format::new(1, 1, Layout::Rgb, 16);
        // What the picture itself says counts where nothing else does.
        format.color = Color {
            primaries: 9,
            transfer: 8,
            matrix: 0,
            range: Range::Full,
        };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "they are from 0 to 65535"
        )]
        let picture = made::<u16>(format, |plane, _, _| (light[plane] * 65535.0_f64) as u16);
        let small = picture
            .rendered(Color::UNKNOWN, &Rendering::new(1, 1))
            .expect("known");
        assert_eq!(first(&small), expected, "{light:?}");
    }
}

#[test]
fn planes_of_green_blue_and_red_change_places() {
    let format = Format::new(1, 1, Layout::Yuv444, 8);
    let picture = made::<u8>(format, |plane, _, _| [10, 20, 30][plane]);
    let color = Color::SRGB;
    let small = picture
        .rendered(color, &Rendering::new(1, 1))
        .expect("known");
    assert_eq!(first(&small), [30, 10, 20]);
    let limited = Color {
        range: Range::Limited,
        ..color
    };
    let picture = made::<u8>(format, |plane, _, _| [16, 235, 126][plane]);
    let small = picture
        .rendered(limited, &Rendering::new(1, 1))
        .expect("known");
    assert_eq!(first(&small), [128, 0, 255]);
}

#[test]
fn pictures_are_turned() {
    // 1 2
    // 3 4
    // 5 6
    let format = Format::new(2, 3, Layout::Rgb, 8);
    let picture = made::<u8>(format, |plane, x, y| {
        u16::try_from(plane * 100 + 2 * y + x + 1).expect("small")
    });
    let gray = Format::new(2, 3, Layout::Gray, 8);
    let alpha = made::<u8>(gray, |_, x, y| u16::try_from(2 * y + x + 1).expect("small"));
    for (is_mirrored, turn, expected) in [
        (false, Turn::None, vec![vec![1, 2], vec![3, 4], vec![5, 6]]),
        (false, Turn::Quarter, vec![vec![5, 3, 1], vec![6, 4, 2]]),
        (false, Turn::Half, vec![vec![6, 5], vec![4, 3], vec![2, 1]]),
        (
            false,
            Turn::ThreeQuarters,
            vec![vec![2, 4, 6], vec![1, 3, 5]],
        ),
        (true, Turn::None, vec![vec![2, 1], vec![4, 3], vec![6, 5]]),
        (true, Turn::Quarter, vec![vec![6, 4, 2], vec![5, 3, 1]]),
        (true, Turn::Half, vec![vec![5, 6], vec![3, 4], vec![1, 2]]),
        (
            true,
            Turn::ThreeQuarters,
            vec![vec![1, 3, 5], vec![2, 4, 6]],
        ),
    ] {
        let mut to = Rendering::new(
            u32::try_from(expected[0].len()).expect("small"),
            u32::try_from(expected.len()).expect("small"),
        );
        (to.is_mirrored, to.turn) = (is_mirrored, turn);
        let turned = rows(&picture.rendered(Color::SRGB, &to).expect("the same size"));
        let (_, opaque) = picture
            .rendered_with_alpha(&alpha, Color::SRGB, &to)
            .expect("the same size");
        assert_eq!(rows(&opaque)[0], expected, "{to:?}");
        for (plane, rows) in turned.iter().enumerate() {
            let more = u16::try_from(plane * 100).expect("small");
            let expected: Vec<Vec<u16>> = expected
                .iter()
                .map(|row| row.iter().map(|sample| sample + more).collect())
                .collect();
            assert_eq!(rows, &expected, "{to:?}");
        }
    }
}

#[test]
fn nothing_changes_without_a_reason() {
    for transfer in [1, 4, 5, 8, 13, 16, 18] {
        for (primaries, bits) in [(1, 8), (9, 12), (12, 16)] {
            let mut format = Format::new(256, 3, Layout::Rgb, bits);
            format.color = Color {
                primaries,
                transfer,
                matrix: 0,
                range: Range::Full,
            };
            let most = u32::from(u16::MAX) >> (16 - bits);
            // Without the first values, as some curves are too flat there to be exact.
            let picture = made::<u16>(format, |plane, x, y| {
                let value = u32::try_from(x + 256 * (y + 3 * plane)).expect("small");
                u16::try_from(most / 128 + value * 0x1C1 % (most - most / 128 + 1))
                    .expect("in range")
            });
            let mut to = Rendering::new(256, 3);
            (to.bits, to.primaries, to.transfer) = (bits, primaries, transfer);
            let same = picture.rendered(format.color, &to).expect("known");
            assert_eq!(same.format(), &format);
            for (our, expected) in rows(&same)
                .into_iter()
                .flatten()
                .flatten()
                .zip(rows(&picture).into_iter().flatten().flatten())
            {
                assert!(
                    our.abs_diff(expected) <= u16::from(bits == 16),
                    "{transfer}: {our} is not {expected}"
                );
            }
        }
    }
}

#[test]
fn what_is_not_possible_is_refused() {
    let try_with = |layout, color, change: fn(&mut Rendering)| {
        let picture = made::<u8>(Format::new(4, 2, layout, 8), |_, _, _| 128);
        let mut to = Rendering::new(4, 2);
        change(&mut to);
        picture
            .rendered(color, &to)
            .map(|picture| first(&picture).len())
    };
    let color = |primaries, transfer, matrix| Color {
        primaries,
        transfer,
        matrix,
        range: Range::Full,
    };
    let video = |color, change| try_with(Layout::Yuv420, color, change);
    let good = color(1, 1, 1);
    assert_eq!(video(good, |_| {}), Ok(3));
    assert_eq!(video(good, |to| to.width = 0), Err(Error::Empty));
    assert_eq!(video(good, |to| to.height = 0), Err(Error::Empty));
    assert_eq!(video(good, |to| to.width = 5), Err(Error::Larger));
    assert_eq!(video(good, |to| to.height = 3), Err(Error::Larger));
    assert_eq!(
        video(good, |to| to.turn = Turn::Quarter),
        Err(Error::Larger)
    );
    assert_eq!(video(good, |to| to.hidden.left = 1), Err(Error::Larger));
    assert_eq!(video(good, |to| to.hidden.bottom = 1), Err(Error::Larger));
    for hide in [
        |to| to.hidden.left = 4,
        |to| to.hidden.right = 5,
        |to| to.hidden.top = 2,
        |to| (to.hidden.top, to.hidden.bottom) = (1, 1),
        |to| (to.hidden.left, to.hidden.right) = (u32::MAX, u32::MAX),
    ] as [fn(&mut Rendering); 5]
    {
        assert_eq!(video(good, hide), Err(Error::Empty));
    }
    assert_eq!(video(good, |to| to.bits = 0), Err(Error::Bits(0)));
    assert_eq!(video(good, |to| to.bits = 17), Err(Error::Bits(17)));
    assert_eq!(video(good, |to| to.primaries = 3), Err(Error::Primaries(3)));
    assert_eq!(video(good, |to| to.transfer = 3), Err(Error::Transfer(3)));
    assert_eq!(video(good, |to| to.transfer = 16), Err(Error::Hdr));
    assert_eq!(video(color(1, 16, 1), |_| {}), Err(Error::Hdr));
    assert_eq!(
        video(color(1, 18, 1), |to| to.transfer = 16),
        Err(Error::Hdr)
    );
    assert_eq!(video(color(0, 1, 1), |_| {}), Err(Error::Primaries(0)));
    assert_eq!(video(color(1, 0, 1), |_| {}), Err(Error::Transfer(0)));
    assert_eq!(video(color(1, 1, 3), |_| {}), Err(Error::Matrix(3)));
    assert_eq!(video(color(1, 1, 0), |_| {}), Err(Error::Matrix(0)));
    for layout in [Layout::Yuv422, Layout::Yuv440, Layout::Yuv411] {
        assert_eq!(
            try_with(layout, color(1, 1, 0), |_| {}),
            Err(Error::Matrix(0))
        );
    }
    assert_eq!(try_with(Layout::Yuv444, color(1, 1, 0), |_| {}), Ok(3));
    // That both would be the same doesn't make them known.
    assert_eq!(
        video(color(77, 1, 1), |to| to.primaries = 77),
        Err(Error::Primaries(77))
    );
    // Neither has a use for the matrix, and gray none for the primaries.
    assert_eq!(try_with(Layout::Rgb, color(1, 1, 3), |_| {}), Ok(3));
    assert_eq!(try_with(Layout::Gray, color(3, 1, 3), |_| {}), Ok(1));
}

#[test]
fn unknown_colors_are_the_usual_ones() {
    let completed = |color: Color, width, height| {
        let color = color.completed(&Format::new(width, height, Layout::Yuv420, 8));
        assert_eq!(color.range, Range::Limited);
        (color.primaries, color.transfer, color.matrix)
    };
    let unknown = Color::UNKNOWN;
    assert_eq!(completed(unknown, 1920, 1080), (1, 1, 1));
    assert_eq!(completed(unknown, 1280, 10), (1, 1, 1));
    assert_eq!(completed(unknown, 10, 577), (1, 1, 1));
    assert_eq!(completed(unknown, 720, 576), (5, 1, 6));
    assert_eq!(completed(unknown, 720, 480), (6, 1, 6));
    assert_eq!(completed(unknown, 720, 486), (6, 1, 6));
    assert_eq!(completed(unknown, 640, 360), (1, 1, 6));
    assert_eq!(
        completed(
            Color {
                matrix: 9,
                ..unknown
            },
            1920,
            1080
        ),
        (9, 1, 9)
    );
    assert_eq!(
        completed(
            Color {
                primaries: 9,
                ..unknown
            },
            720,
            576
        ),
        (9, 1, 9)
    );
    assert_eq!(
        completed(
            Color {
                matrix: 1,
                ..unknown
            },
            720,
            576
        ),
        (1, 1, 1)
    );
    assert_eq!(
        completed(
            Color {
                transfer: 16,
                ..unknown
            },
            720,
            576
        ),
        (9, 16, 9)
    );
    for (transfer, wide) in [(14, 9), (15, 9), (18, 9), (6, 1), (13, 1)] {
        let color = Color {
            transfer,
            ..unknown
        };
        assert_eq!(completed(color, 1920, 1080), (wide, transfer, wide));
    }
    let known = Color {
        transfer: 16,
        matrix: 1,
        ..unknown
    };
    assert_eq!(completed(known, 1920, 1080), (1, 16, 1));
    let known = Color {
        primaries: 12,
        transfer: 13,
        matrix: 0,
        range: Range::Full,
    };
    assert_eq!(
        known.completed(&Format::new(1, 1, Layout::Yuv420, 8)),
        known
    );
    assert_eq!(
        unknown.completed(&Format::new(1, 1, Layout::Rgb, 8)),
        Color::SRGB
    );
}

/// White light on the left and nothing at all on the right, where the file says red.
#[test]
fn what_is_not_seen_adds_no_color() {
    let format = Format::new(4, 1, Layout::Rgb, 8);
    let picture = made::<u8>(format, |plane, x, _| [[200; 3], [255, 0, 0]][x / 2][plane]);
    let gray = Format::new(4, 1, Layout::Gray, 4);
    // Of 15: twice all, a third and none.
    let alpha = made::<u8>(gray, |_, x, _| [15, 15, 5, 0][x]);
    let to = |width| Rendering::new(width, 1);
    let render = |width| picture.rendered_with_alpha(&alpha, Color::SRGB, &to(width));

    let (small, opaque) = render(2).expect("smaller");
    assert_eq!(rows(&small), [[[200, 255]], [[200, 0]], [[200, 0]]]);
    assert_eq!(rows(&opaque), [[[255, 43]]]);
    let (same, opaque) = render(4).expect("the same");
    // What nothing is seen of is black.
    assert_eq!(rows(&same)[0], [[200, 200, 255, 0]]);
    assert_eq!(rows(&opaque), [[[255, 255, 85, 0]]]);

    // Two thirds of the light of white is 213 of 255.
    let white = picture.rendered_on_white(&alpha, Color::SRGB, &to(4));
    let white = rows(&white.expect("the same"));
    assert_eq!(
        white,
        [
            [[200, 200, 255, 255]],
            [[200, 200, 213, 255]],
            [[200, 200, 213, 255]]
        ]
    );
}

/// This curve makes 155 of 65535 of three hundred millionths of the light of white.
#[test]
fn no_white_shines_through_what_is_opaque() {
    let picture = made::<u8>(Format::new(37, 5, Layout::Rgb, 8), |plane, x, y| {
        [0, 0, 1, 7][(x / 4 + y + plane) % 4]
    });
    let alpha = made::<u8>(Format::new(37, 5, Layout::Gray, 8), |_, _, _| 255);
    for (transfer, bits) in [(4, 16), (5, 16), (5, 8), (13, 16)] {
        for width in 1..=37 {
            let mut to = Rendering::new(width, 2);
            (to.transfer, to.bits) = (transfer, bits);
            let expected = picture.rendered(Color::SRGB, &to).expect("smaller");
            let white = picture.rendered_on_white(&alpha, Color::SRGB, &to);
            assert_eq!(rows(&white.expect("smaller")), rows(&expected), "{to:?}");
        }
    }
}

#[test]
fn opacity_that_does_not_fit_is_refused() {
    let picture =
        |width, height, layout| made::<u8>(Format::new(width, height, layout, 8), |_, _, _| 128);
    let video = picture(4, 2, Layout::Yuv420);
    let to = Rendering::new(2, 1);
    for alpha in [
        picture(4, 2, Layout::Rgb),
        picture(5, 2, Layout::Gray),
        picture(4, 1, Layout::Gray),
    ] {
        let kept = video.rendered_with_alpha(&alpha, Color::UNKNOWN, &to);
        assert_eq!(kept.err(), Some(Error::Alpha));
        let on_white = video.rendered_on_white(&alpha, Color::UNKNOWN, &to);
        assert_eq!(on_white.err(), Some(Error::Alpha));
    }
    let alpha = picture(4, 2, Layout::Gray);
    for transfer in [16, 18] {
        let color = Color {
            transfer,
            ..Color::UNKNOWN
        };
        let mut to = to.clone();
        to.transfer = transfer;
        assert!(video.rendered_with_alpha(&alpha, color, &to).is_ok());
        let on_white = video.rendered_on_white(&alpha, color, &to);
        assert_eq!(on_white.err(), Some(Error::Hdr));
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1000, ..ProptestConfig::default() })]

    /// Every sample is what the equations say, summed up the slow way.
    #[test]
    fn samples_are_the_mean_light_of_their_area(
        layout in prop::sample::select(&[Layout::Gray, Layout::Yuv420, Layout::Yuv422, Layout::Yuv440, Layout::Yuv411, Layout::Yuv444, Layout::Rgb][..]),
        siting in prop::sample::select(&[Siting::Unspecified, Siting::Left, Siting::Center, Siting::TopLeft, Siting::Top, Siting::BottomLeft, Siting::Bottom][..]),
        override_siting: bool,
        (width, height) in (1..14_u32, 1..14_u32),
        hidden in (0..3_u32, 0..3_u32, 0..3_u32, 0..3_u32),
        left_out in (0..4_u32, 0..4_u32, 0..4_u32, 0..4_u32),
        (new_width, new_height) in (1..14_u32, 1..14_u32),
        (bits, chroma_bits, new_bits) in (1..=16_u8, 1..=16_u8, 1..=16_u8),
        (primaries, new_primaries) in (prop::sample::select(&Model::PRIMARIES[..]), prop::sample::select(&Model::PRIMARIES[..])),
        (transfer, new_transfer) in prop::sample::select(&[(1_u8, 13_u8), (6, 1), (4, 13), (5, 8), (8, 5), (13, 4), (14, 13), (15, 14), (16, 16), (18, 18)][..]),
        matrix in prop::sample::select(&[1_u8, 4, 5, 6, 7, 9][..]),
        is_limited: bool,
        // The bits of what says how opaque it is, and how many of 4 samples are neither 0 nor the most.
        transparency in prop::option::of((1..=16_u8, 0..=4_u32)),
        is_on_white: bool,
        seed: u32,
    ) {
        let mut format = Format::new(width, height, layout, bits);
        (format.siting, format.chroma_bits) = (siting, chroma_bits);
        let mut stored = format;
        if override_siting {
            stored.siting = Siting::Unspecified;
        }
        let (left, right, top, bottom) = hidden;
        // No sample of color is cut through.
        let hidden = Edges { left: left * 4, right, top: top * 2, bottom };
        let random = |plane, x, y| {
            let place = u32::try_from(x + 32 * (y + 32 * plane)).expect("small");
            (place ^ seed).wrapping_mul(0x9E37_79B1).rotate_left(13).wrapping_mul(0x85EB_CA77)
        };
        let picture = hiding::<u16>(stored, hidden, |plane, x, y| {
            u16::try_from(random(plane, x, y) >> (32 - u32::from(format.bits(plane)))).expect("16 bits")
        });
        let alpha = transparency.map(|(bits, partly)| {
            let format = Format::new(width, height, Layout::Gray, bits);
            // Other samples are hidden than in the picture.
            let hidden = Edges { left: 1, right: 0, top: 3, bottom: 1 };
            let sample = |_, x, y| {
                let random = random(3, x, y);
                let sample = match random % 8 {
                    kind if kind < 2 * partly => random >> (32 - u32::from(bits)),
                    kind if kind % 2 == 0 => 0,
                    _ => (1 << bits) - 1,
                };
                u16::try_from(sample).expect("16 bits")
            };
            if bits > 8 {
                hiding::<u16>(format, hidden, sample)
            } else {
                hiding::<u8>(format, hidden, sample)
            }
        });
        let is_hdr = matches!(transfer, 16 | 18);
        let is_on_white = is_on_white && alpha.is_some() && !is_hdr;
        let range = if is_limited { Range::Limited } else { Range::Full };
        let color = Color { primaries, transfer, matrix, range };
        // At least one sample stays.
        let part = |all: u32, before: u32, after: u32| {
            let before = before.min(all - 1);
            let after = after.min(all - 1 - before);
            (before, after, all - before - after)
        };
        let (left, right, width) = part(width, left_out.0, left_out.1);
        let (top, bottom, height) = part(height, left_out.2, left_out.3);
        let mut to = Rendering::new(new_width.min(width), new_height.min(height));
        if override_siting {
            to.source_siting = siting;
        }
        to.hidden = Edges { left, right, top, bottom };
        (to.bits, to.primaries, to.transfer) = (new_bits, new_primaries, new_transfer);
        let (small, opaque) = match &alpha {
            None => (picture.rendered(color, &to).expect("known"), None),
            Some(alpha) if is_on_white => (picture.rendered_on_white(alpha, color, &to).expect("known"), None),
            Some(alpha) => {
                let (small, opaque) = picture.rendered_with_alpha(alpha, color, &to).expect("known");
                let format = opaque.format();
                prop_assert_eq!((format.layout, format.luma_bits), (Layout::Gray, new_bits));
                prop_assert_eq!(format.color.range, Range::Full);
                (small, Some(rows(&opaque)))
            }
        };
        let (planes, small) = (rows(&picture), rows(&small));
        let alpha = alpha.map(|alpha| {
            let most = 2_f64.powi(alpha.format().luma_bits.into()) - 1.0;
            let part = |row: &Vec<u16>| row.iter().map(|&sample| f64::from(sample) / most).collect();
            rows(&alpha)[0].iter().map(part).collect::<Vec<Vec<f64>>>()
        });
        let model = Model { planes: &planes, alpha: alpha.as_deref(), is_on_white, format: &format, color, to: &to };
        for (y, x) in (0..to.height as usize).flat_map(|y| (0..to.width as usize).map(move |x| (y, x))) {
            let most = 2_f64.powi(new_bits.into()) - 1.0;
            let (lights, seen) = model.light_of(x, y);
            if let Some(opaque) = &opaque {
                let sample = f64::from(opaque[0][y][x]);
                prop_assert!((sample - seen * most).abs() < 0.51, "{sample} is not {}", seen * most);
            }
            for (plane, light) in small.iter().zip(lights) {
                let expected = Model::value(new_transfer, light) * most;
                let sample = f64::from(plane[y][x]);
                // Half a step of rounding, and what the numbers of 32 bits are off by. Light comes from a table of 4096
                // steps, which leaves it wrong by up to 0.7 millionths, and new primaries make a few times that of it.
                // That shows as more where bright colors cancel each other out and the curve is steep.
                // PQ has a large power, which makes the rounding of 32 bits larger.
                let near = if new_transfer == 16 { 4.0 } else { 1.5 };
                let is_near = (sample - expected).abs() < near;
                let is_dark = (Model::light(new_transfer, sample / most) - light).abs() < 4e-6;
                let is_exact = new_bits > 12 || (sample - expected).abs() < 0.6;
                prop_assert!(is_near && is_exact || is_dark, "{sample} is not {expected}");
            }
        }
    }
}
