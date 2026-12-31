//! Encoded samples consumed through the public decoder and header APIs.

use media_h264::{Decoder, EncodeError, Encoder, Kind, Sets, Setup, SizeLen, SliceKind, Units};
use media_picture::{Color, Edges, Format, Frame, Layout, Picture, Range, Siting};

fn format(width: u32, height: u32) -> Format {
    let mut f = Format::new(width, height, Layout::Yuv420, 8);
    f.color = Color {
        primaries: 1,
        transfer: 1,
        matrix: 1,
        range: Range::Full,
    };
    f.siting = Siting::Center;
    f
}

fn sets(encoder: &Encoder) -> (Sets, SizeLen) {
    let setup = Setup::new(encoder.setup()).unwrap();
    assert_eq!(setup.sets.len(), 2);
    assert_eq!(setup.sets[0].kind, Kind::SequenceSet);
    assert_eq!(setup.sets[1].kind, Kind::PictureSet);
    let mut sets = Sets::new();
    for unit in setup.sets {
        sets.add(&unit).unwrap();
    }
    (sets, setup.size_len)
}

fn ramp(f: Format, edges: Edges) -> Picture {
    let mut frame = Frame::<u8>::new(f, edges, 4 << 20).unwrap();
    for plane in 0..3 {
        let (dx, dy) = f.layout.step(plane);
        let left = (edges.left / dx) as usize;
        let top = (edges.top / dy) as usize;
        for (y, row) in frame.stored_mut(plane).rows_mut().skip(top).enumerate() {
            for (x, value) in row.iter_mut().skip(left).enumerate() {
                *value = (20 + 19 * plane + 2 * x + y).to_le_bytes()[0];
            }
        }
    }
    frame.into()
}

#[test]
fn uhd_stays_at_level_52_when_only_the_byte_target_is_tight() {
    let f = format(3840, 2160);
    for rate in [50, 60] {
        let encoder = Encoder::new(f, (rate, 1), 26).unwrap().key_interval(60);
        assert_eq!(sets(&encoder).0.sequences().next().unwrap().level, 52);
    }
    let faster = Encoder::new(f, (65, 1), 26).unwrap();
    assert!(sets(&faster).0.sequences().next().unwrap().level >= 60);
}

#[test]
fn signalled_crop_color_rate_and_buffering() {
    for siting in [
        Siting::Unspecified,
        Siting::Left,
        Siting::TopLeft,
        Siting::Center,
        Siting::Top,
        Siting::BottomLeft,
        Siting::Bottom,
    ] {
        let mut f = format(1918, 1078);
        f.siting = siting;
        let encoder = Encoder::new(f, (60_000, 2_002), 26).unwrap();
        let (sets, _) = sets(&encoder);
        let sequence = sets.sequences().next().unwrap();
        assert_eq!(sequence.profile, 66);
        assert_eq!(sequence.constraints & 0x40, 0x40);
        assert_eq!(
            sequence.hidden,
            Edges {
                bottom: 10,
                right: 2,
                ..Edges::default()
            }
        );
        if siting == Siting::Unspecified {
            f.siting = Siting::Left;
        }
        assert_eq!(sequence.format(), f);
        let vui = sequence.usability.as_ref().unwrap();
        let time = vui.timing.unwrap();
        assert!(time.is_fixed);
        assert_eq!((time.scale, time.units), (60_000, 1001));
        let buffer = vui.buffering.unwrap();
        assert_eq!((buffer.reordered, buffer.held), (0, 1));
    }
}

#[test]
fn each_sample_is_an_independent_picture_even_with_padded_input() {
    for (w, h) in [(2, 2), (14, 8), (16, 16), (18, 20), (32, 32), (62, 46)] {
        let f = format(w, h);
        let mut encoder = Encoder::new(f, (25, 1), 22).unwrap();
        let (mut config, width) = sets(&encoder);
        let mut decoder = Decoder::new(config.clone(), 4 << 20);
        let mut sample = vec![255; 400];
        let edges = Edges {
            left: 4,
            top: 2,
            right: 3,
            bottom: 7,
        };
        let input = ramp(f, edges);
        for time in 0..3 {
            assert_eq!(encoder.encode(&input, &mut sample).unwrap(), Kind::IdrSlice);
            assert_eq!(
                u32::from_be_bytes(*sample.first_chunk().unwrap()) as usize,
                sample.len() - 4
            );
            let mut units = Units::sized(&sample, width);
            let unit = units.next().unwrap().unwrap();
            assert!(units.next().is_none());
            let slice = config.slice(&unit).unwrap();
            assert_eq!(slice.kind, SliceKind::I);
            assert_eq!(slice.idr, Some(time % 2));
            decoder.push(&unit, Some(time.into())).unwrap();
        }
        decoder.finish();
        for time in 0..3 {
            let shown = decoder.next_picture().unwrap();
            assert_eq!(shown.time, Some(time));
            assert!(!shown.is_damaged);
            assert_eq!(shown.picture.format(), &f);
            let (Picture::Eight(original), Picture::Eight(rebuilt)) = (&input, shown.picture)
            else {
                panic!()
            };
            for i in 0..3 {
                for (a, b) in original.plane(i).rows().zip(rebuilt.plane(i).rows()) {
                    for (&x, &y) in a.iter().zip(b) {
                        assert!(
                            x.abs_diff(y) < 14,
                            "{w}x{h} plane {i} input {x} reconstructed {y}"
                        );
                    }
                }
            }
        }
        assert!(decoder.next_picture().is_none());
    }
}

#[test]
fn a_rejected_picture_changes_neither_the_output_nor_the_next_id() {
    let f = format(18, 20);
    let input = ramp(f, Edges::default());
    let mut encoder = Encoder::new(f, (24, 1), 26).unwrap();
    let mut control = Encoder::new(f, (24, 1), 26).unwrap();
    let mut sample = vec![1, 2, 3];
    let mut changed = f;
    changed.color.range = Range::Limited;
    let bad = ramp(changed, Edges::default());
    assert_eq!(encoder.encode(&bad, &mut sample), Err(EncodeError::Changed));
    assert_eq!(sample, [1, 2, 3]);
    let bad = Picture::from(Frame::<u16>::new(f, Edges::default(), 1 << 20).unwrap());
    assert_eq!(encoder.encode(&bad, &mut sample), Err(EncodeError::Format));
    assert_eq!(sample, [1, 2, 3]);
    encoder.encode(&input, &mut sample).unwrap();
    let mut other = Vec::new();
    control.encode(&input, &mut other).unwrap();
    assert_eq!(sample, other);
}

#[test]
fn skipped_pictures_and_forced_keyframes_have_the_expected_spacing() {
    let f = format(80, 64);
    let mut input = Frame::<u8>::new(f, Edges::default(), 1 << 20).unwrap();
    for i in 0..3 {
        for row in input.stored_mut(i).rows_mut() {
            row.fill(128);
        }
    }
    let input = Picture::from(input);
    let bad = ramp(format(80, 62), Edges::default());
    let mut encoder = Encoder::new(f, (24, 1), 25).unwrap().key_interval(4);
    let (mut config, width) = sets(&encoder);
    let mut decoder = Decoder::new(config.clone(), 1 << 20);
    let mut sample = Vec::new();
    let mut first_size = 0;
    for (index, n) in [0, 1, 2, 0, 1, 2, 3, 0, 1].into_iter().enumerate() {
        if index == 3 {
            encoder.request_keyframe();
            assert_eq!(encoder.encode(&bad, &mut sample), Err(EncodeError::Changed));
        }
        let kind = encoder.encode(&input, &mut sample).unwrap();
        let unit = Units::sized(&sample, width).next().unwrap().unwrap();
        let slice = config.slice(&unit).unwrap();
        assert_eq!(kind, unit.kind);
        assert_eq!(slice.frame_num, n);
        if n == 0 {
            first_size = sample.len();
            assert_eq!(kind, Kind::IdrSlice);
            assert_eq!(slice.kind, SliceKind::I);
        } else {
            assert_eq!(kind, Kind::Slice);
            assert_eq!(slice.kind, SliceKind::P);
            assert!(sample.len() < first_size);
            assert!(
                unit.bytes.len() <= 6,
                "expected one skip run for all 20 macroblocks"
            );
        }
        decoder.push(&unit, None).unwrap();
        let shown = decoder.next_picture().unwrap();
        assert!(!shown.is_damaged);
        let Picture::Eight(frame) = shown.picture else {
            panic!()
        };
        for i in 0..3 {
            assert!(frame.plane(i).rows().flatten().all(|&v| v == 128));
        }
    }
    let mut encoder = encoder.key_interval(0);
    for _ in 0..3 {
        assert_eq!(encoder.encode(&input, &mut sample).unwrap(), Kind::IdrSlice);
    }
}

#[test]
fn a_checkerboard_after_a_solid_picture_fits_the_level() {
    let f = Format::new(132, 152, Layout::Yuv420, 8);
    let mut encoder = Encoder::new(f, (25, 1), 41).unwrap().key_interval(60);
    let (sets, width) = sets(&encoder);
    let mut decoder = Decoder::new(sets, 1 << 20);
    let mut sample = Vec::new();
    for frame in 0..2 {
        let mut input = Frame::<u8>::new(f, Edges::default(), 1 << 20).unwrap();
        for (plane, color) in [16, 128, 235].into_iter().enumerate() {
            for (y, row) in input.stored_mut(plane).rows_mut().enumerate() {
                for (x, v) in row.iter_mut().enumerate() {
                    *v = if frame == 0 {
                        color
                    } else if (x + y) % 2 == 0 {
                        0
                    } else {
                        255
                    };
                }
            }
        }
        encoder.encode(&input.into(), &mut sample).unwrap();
        let unit = Units::sized(&sample, width).next().unwrap().unwrap();
        decoder.push(&unit, None).unwrap();
        assert!(!decoder.next_picture().unwrap().is_damaged);
    }
}

#[test]
fn variable_times_come_only_from_the_caller_but_constrain_the_level() {
    let f = format(160, 128);
    let mut encoder = Encoder::variable(f, (1000, 20), 26)
        .unwrap()
        .key_interval(60);
    let (config, width) = sets(&encoder);
    let sequence = config.sequences().next().unwrap();
    let vui = sequence.usability.as_ref().unwrap();
    assert_eq!(vui.timing, None);
    assert_eq!(vui.buffering.unwrap().reordered, 0);
    let fixed = Encoder::new(f, (50, 1), 26).unwrap();
    let slower = Encoder::variable(f, (15, 1), 26).unwrap();
    assert_eq!(
        sequence.level,
        sets(&fixed).0.sequences().next().unwrap().level
    );
    assert!(sequence.level > sets(&slower).0.sequences().next().unwrap().level);

    let mut decoder = Decoder::new(config, 1 << 20);
    let mut sample = Vec::new();
    let mut at = 0;
    for duration in [40, 20, 60, 20] {
        encoder
            .encode(&ramp(f, Edges::default()), &mut sample)
            .unwrap();
        let unit = Units::sized(&sample, width).next().unwrap().unwrap();
        decoder.push(&unit, Some(at)).unwrap();
        let shown = decoder.next_picture().unwrap();
        assert_eq!(shown.time, Some(at));
        assert!(!shown.is_damaged);
        at += duration;
    }
    for rate in [(0, 1), (1, 0)] {
        assert_eq!(
            Encoder::variable(f, rate, 26).err(),
            Some(EncodeError::Rate)
        );
    }
    assert_eq!(
        Encoder::variable(f, (301, 1), 26).err(),
        Some(EncodeError::Level)
    );
    assert!(Encoder::variable(f, (u32::MAX, u32::MAX - 2), 26).is_ok());
}

#[test]
fn reducing_the_tick_duration_can_make_a_large_rate_fit() {
    for (n, d) in [(3_000_000_001, 100_000_000), (u32::MAX, u32::MAX - 1)] {
        let encoder = Encoder::new(format(16, 16), (n, d), 26).unwrap();
        let (sets, _) = sets(&encoder);
        let timing = sets
            .sequences()
            .next()
            .unwrap()
            .usability
            .as_ref()
            .unwrap()
            .timing
            .unwrap();
        assert_eq!((timing.scale, timing.units), (n, d / 2));
    }
}

#[test]
fn parameter_sets_fit_in_the_first_access_unit() {
    let f = Format::new(48, 48, Layout::Yuv420, 8);
    let mut encoder = Encoder::new(f, (3, 1), 19).unwrap();
    let setup = Setup::new(encoder.setup()).unwrap();
    let sets = setup
        .sets
        .iter()
        .map(|unit| unit.bytes.len())
        .sum::<usize>();
    assert_eq!(encoder.setup()[3], 10);
    assert_eq!(encoder.setup().len(), sets + 11);
    let mut sample = Vec::new();
    let mut seed = 1_u32;
    for _ in 0..8 {
        let mut input = Frame::<u8>::new(f, Edges::default(), 1 << 20).unwrap();
        for i in 0..3 {
            for v in input.stored_mut(i).rows_mut().flatten() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *v = seed.to_be_bytes()[0];
            }
        }
        let picture = Picture::from(input);
        encoder.encode(&picture, &mut sample).unwrap();
        assert!(sets + sample.len() - 4 <= 384 * 9 / 2);
    }
}

#[test]
fn refuses_unrepresentable_inputs_before_allocating() {
    let f = format(16, 16);
    for size in [
        format(0, 4),
        format(2, 1),
        format(127, 6),
        Format::new(16, 16, Layout::Yuv422, 8),
        Format::new(8, 8, Layout::Yuv420, 10),
    ] {
        assert_eq!(
            Encoder::new(size, (25, 1), 26).err(),
            Some(EncodeError::Format)
        );
    }
    for rate in [(0, 1), (1, 0), (u32::MAX, u32::MAX - 2)] {
        assert_eq!(Encoder::new(f, rate, 26).err(), Some(EncodeError::Rate));
    }
    assert_eq!(
        Encoder::new(f, (301, 1), 26).err(),
        Some(EncodeError::Level)
    );
    assert_eq!(
        Encoder::new(format(u32::MAX - 1, u32::MAX - 1), (1, 1), 26).err(),
        Some(EncodeError::Level)
    );
    assert_eq!(
        Encoder::new(f, (30, 1), 52).err(),
        Some(EncodeError::Quantizer)
    );
    let mut bad = f;
    bad.color.matrix = 0;
    assert_eq!(
        Encoder::new(bad, (30, 1), 26).err(),
        Some(EncodeError::Color)
    );
    for transfer in [0, 3, 16, 18, 19] {
        let mut bad = f;
        bad.color.transfer = transfer;
        assert_eq!(
            Encoder::new(bad, (30, 1), 26).err(),
            Some(EncodeError::Color)
        );
    }
}
