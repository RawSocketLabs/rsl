//! Tests of frames: what of them is shown, and which there can't be.

mod model;
mod profile;
mod render;

use std::sync::Arc;

use media_picture::{Color, Edges, Error, Format, Frame, Layout, Picture, Range, Sample};
use proptest::prelude::*;

/// Enough for any frame here.
const MOST: u64 = 1 << 24;

/// All layouts, and how many samples of brightness one of color stands for in each direction.
const LAYOUTS: [(Layout, usize, (u32, u32)); 7] = [
    (Layout::Gray, 1, (1, 1)),
    (Layout::Yuv420, 3, (2, 2)),
    (Layout::Yuv422, 3, (2, 1)),
    (Layout::Yuv440, 3, (1, 2)),
    (Layout::Yuv411, 3, (4, 1)),
    (Layout::Yuv444, 3, (1, 1)),
    (Layout::Rgb, 3, (1, 1)),
];

/// Writes to every stored sample where it is, and looks for the shown ones.
fn check<S: Sample>(format: Format, hidden: Edges, steps: (u32, u32), planes: usize) {
    let mut frame = Frame::<S>::new(format, hidden, MOST).expect("a good format");
    let at = |plane: usize, x: usize, y: usize| {
        S::from(u8::try_from((plane * 83 + x * 7 + y * 31) % 251).expect("small"))
    };
    for plane in 0..planes {
        let mut stored = frame.stored_mut(plane);
        assert!(
            stored
                .rows_mut()
                .flatten()
                .all(|&mut sample| sample == S::default())
        );
        // Both ways to write are used, each for one type.
        if S::BITS == 8 {
            for (y, row) in stored.rows_mut().enumerate() {
                for (x, sample) in row.iter_mut().enumerate() {
                    *sample = at(plane, x, y);
                }
            }
        } else {
            let stride = stored.stride();
            for (index, sample) in stored.into_samples().iter_mut().enumerate() {
                *sample = at(plane, index % stride, index / stride);
            }
        }
    }
    let all = (
        hidden.left + format.width + hidden.right,
        hidden.top + format.height + hidden.bottom,
    );
    for plane in 0..planes {
        let (across, down) = if plane == 0 { (1, 1) } else { steps };
        let stored = frame.stored(plane);
        assert_eq!(stored.width(), all.0.div_ceil(across) as usize);
        assert_eq!(stored.height(), all.1.div_ceil(down) as usize);
        assert_eq!(stored.rows().len(), stored.height());
        assert_eq!(stored.samples().len(), stored.width() * stored.height());

        let shown = frame.plane(plane);
        let (left, top) = (
            (hidden.left / across) as usize,
            (hidden.top / down) as usize,
        );
        assert_eq!(shown.width(), format.width.div_ceil(across) as usize);
        assert_eq!(shown.height(), format.height.div_ceil(down) as usize);
        assert_eq!(shown.rows().len(), shown.height());
        for (y, row) in shown.rows().enumerate() {
            let expected: Vec<S> = (0..shown.width())
                .map(|x| at(plane, left + x, top + y))
                .collect();
            assert_eq!(row, expected);
            assert_eq!(shown.row(y), expected);
            assert_eq!(shown.samples()[y * shown.stride()], expected[0]);
        }
        assert_eq!(shown.row(shown.height()), []);
    }
    assert_eq!(frame.plane(planes).rows().len(), 0);
    assert_eq!(frame.stored(planes).samples(), []);
    assert_eq!(frame.stored_mut(planes).rows_mut().len(), 0);
}

proptest! {
    #[test]
    fn what_is_shown_is_inside_what_is_stored(
        (width, height) in (1_u32..40, 1_u32..40),
        (left, right, top, bottom) in (0_u32..5, 0_u32..9, 0_u32..5, 0_u32..9),
        which in 0..LAYOUTS.len(),
    ) {
        let (layout, planes, steps) = LAYOUTS[which];
        let hidden = Edges { left: left * steps.0, right, top: top * steps.1, bottom };
        check::<u8>(Format::new(width, height, layout, 8), hidden, steps, planes);
        check::<u16>(Format::new(width, height, layout, 10), hidden, steps, planes);
    }
}

#[test]
fn a_shared_picture_must_be_released_before_reusing_its_first_plane() {
    let edges = Edges {
        left: 2,
        top: 2,
        right: 1,
        bottom: 1,
    };
    let mut format = Format::new(3, 5, Layout::Yuv420, 8);
    format.color = Color {
        range: Range::Limited,
        ..Color::UNKNOWN
    };
    format.siting = media_picture::Siting::TopLeft;
    let mut frame = Frame::<u8>::new(format, edges, MOST).unwrap();
    let samples = frame.stored_mut(0).into_samples();
    samples[14..17].copy_from_slice(&[0, 16, 255]);
    let original = samples.as_ptr();
    let picture = Picture::from(frame);
    assert_eq!(picture.sample_bytes(), 6 * 8 + 2 * 3 * 4);
    let copy = picture.clone();
    let picture = picture.try_into_alpha().unwrap_err();
    assert_eq!(picture.format(), &format);
    drop(copy);
    let alpha = picture.try_into_alpha().unwrap();
    let mut gray = Format::new(3, 5, Layout::Gray, 8);
    gray.color.range = Range::Full;
    assert_eq!(alpha.format(), &gray);
    assert_eq!(alpha.sample_bytes(), 6 * 8);
    let Picture::Eight(alpha) = alpha else {
        panic!("8 bits")
    };
    assert_eq!(alpha.stored(0).samples().as_ptr(), original);
    assert_eq!(alpha.plane(0).row(0), [0, 16, 255]);
    assert_eq!(alpha.stored(1).samples(), []);
}

#[test]
fn an_alpha_plane_keeps_the_storage_width_and_the_active_bit_depth() {
    let format = Format::new(3, 3, Layout::Yuv444, 12);
    let mut frame = Frame::<u16>::new(format, Edges::default(), MOST).unwrap();
    frame.stored_mut(0).into_samples()[4] = 4095;
    let frame = Arc::new(frame);
    let weak = Arc::downgrade(&frame);
    let picture = Picture::from(frame);
    assert_eq!(picture.sample_bytes(), 54);
    let picture = picture.try_into_alpha().unwrap_err();
    drop(weak);
    let alpha = picture.try_into_alpha().unwrap();
    assert_eq!(alpha.sample_bytes(), 18);
    assert_eq!(alpha.format().luma_bits, 12);
    let Picture::Sixteen(alpha) = alpha else {
        panic!("12 bits")
    };
    assert_eq!(alpha.plane(0).row(1), [0, 4095, 0]);
}

#[test]
fn frames_that_can_not_be() {
    let none = Edges::default();
    let format = |width, height| Format::new(width, height, Layout::Yuv420, 8);
    let new = |format, hidden| Frame::<u8>::new(format, hidden, MOST).map(|_| ());
    assert_eq!(new(format(0, 1), none), Err(Error::Empty));
    assert_eq!(new(format(1, 0), none), Err(Error::Empty));
    for (left, top) in [(1, 0), (0, 1)] {
        let hidden = Edges { left, top, ..none };
        assert_eq!(new(format(4, 4), hidden), Err(Error::Edges));
        let gray = Format::new(4, 4, Layout::Gray, 8);
        assert_eq!(new(gray, hidden), Ok(()));
    }

    // Each kind of plane has bits of its own, and those of color only count if there are such planes.
    for (layout, ..) in LAYOUTS {
        let has_chroma = !matches!(layout, Layout::Gray | Layout::Rgb);
        let mut deep = Format::new(4, 4, layout, 8);
        deep.chroma_bits = 9;
        assert_eq!(new(deep, none).is_ok(), !has_chroma, "{layout:?}");
        assert!(Frame::<u16>::new(deep, none, MOST).is_ok());
        deep.luma_bits = 10;
        assert_eq!(new(deep, none), Err(Error::Bits(10)));
        assert_eq!(
            [0, 1, 2].map(|plane| deep.bits(plane)),
            if has_chroma { [10, 9, 9] } else { [10; 3] }
        );
        deep.luma_bits = 0;
        assert_eq!(new(deep, none), Err(Error::Bits(0)));
    }
    let too_deep = Format::new(1, 1, Layout::Rgb, 17);
    let result = Frame::<u16>::new(too_deep, none, MOST);
    assert_eq!(result.map(|_| ()), Err(Error::Bits(17)));
}

#[test]
fn the_limit_counts_all_that_is_stored() {
    // 3 by 3 with 2 by 2 for each color, and with two more rows 3 by 5 with 2 by 3.
    let format = Format::new(3, 3, Layout::Yuv420, 8);
    let rows = Edges {
        bottom: 2,
        ..Edges::default()
    };
    for (hidden, count) in [(Edges::default(), 9 + 2 * 4), (rows, 15 + 2 * 6)] {
        assert!(Frame::<u8>::new(format, hidden, count).is_ok());
        assert!(Frame::<u16>::new(format, hidden, 2 * count).is_ok());
        let less = Frame::<u8>::new(format, hidden, count - 1);
        assert_eq!(less.map(|_| ()), Err(Error::TooLarge(count - 1)));
        let less = Frame::<u16>::new(format, hidden, 2 * count - 1);
        assert_eq!(less.map(|_| ()), Err(Error::TooLarge(2 * count - 1)));
    }
}

#[test]
fn sizes_that_no_computer_has() {
    let most = u32::MAX;
    let all = Edges {
        left: most - 1,
        right: most,
        top: most - 1,
        bottom: most,
    };
    for layout in [Layout::Gray, Layout::Yuv420, Layout::Rgb] {
        let format = Format::new(most, most, layout, 16);
        let result = Frame::<u16>::new(format, all, u64::MAX);
        assert_eq!(result.map(|_| ()), Err(Error::TooLarge(u64::MAX)));
    }
    // Fewer bytes than the limit, and more than there are addresses.
    let format = Format::new(most, 1 << 30, Layout::Gray, 16);
    let result = Frame::<u16>::new(format, Edges::default(), u64::MAX);
    assert_eq!(result.map(|_| ()), Err(Error::Memory));
}

#[test]
fn a_picture_is_a_frame_of_either_type() {
    let format = Format::new(2, 2, Layout::Gray, 8);
    let eight = Frame::<u8>::new(format, Edges::default(), MOST).expect("a good format");
    let sixteen = Frame::<u16>::new(format, Edges::default(), MOST).expect("a good format");
    let shared = Arc::new(eight);
    let picture = Picture::from(Arc::clone(&shared));
    assert!(matches!(&picture, Picture::Eight(frame) if Arc::ptr_eq(frame, &shared)));
    assert_eq!(picture.format(), &format);
    assert!(matches!(sixteen.into(), Picture::Sixteen(_)));
}

#[test]
fn what_is_known_of_a_color_comes_first() {
    let container = Color {
        matrix: 9,
        ..Color::UNKNOWN
    };
    let stream = Color {
        primaries: 5,
        transfer: 2,
        matrix: 6,
        range: Range::Limited,
    };
    let both = Color {
        primaries: 5,
        transfer: 2,
        matrix: 9,
        range: Range::Limited,
    };
    assert_eq!(container.or(stream), both);
    assert_eq!(Color::SRGB.or(stream), Color::SRGB);
    assert_eq!(Color::default().or(stream), stream);
}

/// All others are reserved, not of light that screens show, or not supported yet.
#[test]
fn numbers_that_can_be_rendered() {
    const PRIMARIES: [u8; 11] = [1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 22];
    const TRANSFERS: [u8; 13] = [1, 4, 5, 6, 7, 8, 11, 12, 13, 14, 15, 16, 18];

    let of = |number| Color {
        primaries: number,
        transfer: number,
        matrix: number,
        range: Range::Full,
    };
    for number in 0..=u8::MAX {
        let known = of(number).renderable();
        let expected = |numbers: &[u8]| {
            if numbers.contains(&number) {
                number
            } else {
                Color::UNSPECIFIED
            }
        };
        assert_eq!(known.primaries, expected(&PRIMARIES), "{number}");
        assert_eq!(known.transfer, expected(&TRANSFERS), "{number}");
        assert_eq!(known.matrix, expected(&[0, 1, 4, 5, 6, 7, 9]), "{number}");
        assert_eq!(known.range, Range::Full);
    }
}
