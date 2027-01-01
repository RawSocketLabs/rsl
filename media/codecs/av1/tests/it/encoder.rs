//! Encode from visible samples and decode each random access point independently.

use media_av1::{Decoder, EncodeError, Encoder, FrameKind, Header, Headers, Kind, Setup, Units};
use media_picture::{Color, Edges, Format, Frame, Layout, Picture, Range, Siting};

fn picture(format: Format, edges: Edges, seed: u32) -> Picture {
    let mut frame = Frame::<u8>::new(format, edges, 16 << 20).expect("frame");
    let mut random = seed;
    for p in 0..3 {
        for (y, row) in frame.stored_mut(p).rows_mut().enumerate() {
            for (x, value) in row.iter_mut().enumerate() {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *value = match seed {
                    0 => 128,
                    1 => [0, 255, 47][p],
                    2 => (x * 13 + y * 3 + 19 * p).to_le_bytes()[0],
                    3 => {
                        if (x + y + p).is_multiple_of(2) {
                            0
                        } else {
                            255
                        }
                    }
                    _ => random.to_be_bytes()[0],
                };
            }
        }
    }
    Picture::from(frame)
}

#[track_caller]
fn check(format: Format, edges: Edges) {
    let mut encoder = Encoder::lossless(format).expect("encoder");
    let mut sample = Vec::new();
    for seed in 0..=4 {
        let original = picture(format, edges, seed);
        let kind = encoder.encode(&original, &mut sample).expect("encoded");
        assert_eq!(kind, FrameKind::Key);
        let setup = Setup::new(encoder.setup()).expect("setup");
        assert_eq!((setup.bits, setup.profile, setup.level), (8, 0, 31));
        assert_eq!(setup.subsampling, (true, true));
        let position = match format.siting {
            Siting::Unspecified => 0,
            Siting::Left => 1,
            Siting::TopLeft => 2,
            _ => panic!("unexpected siting"),
        };
        assert_eq!(setup.chroma_sample_position, position);
        assert!(sample.starts_with(&encoder.setup()[4..]));

        let mut headers = Headers::new();
        for unit in setup.units {
            headers.read(&unit.expect("header")).expect("configuration");
        }
        let mut signalled = format;
        if signalled.color.range == Range::Unspecified {
            signalled.color.range = Range::Limited;
        }
        assert_eq!(headers.sequence().expect("sequence").format(), signalled);

        let mut decoder = Decoder::new(128 << 20);
        let mut kinds = Vec::new();
        for unit in Units::new(&sample) {
            let unit = unit.expect("unit");
            kinds.push(unit.kind);
            decoder
                .push(&unit, Some(91))
                .unwrap_or_else(|e| panic!("{format:?}, {seed}: {e:?}"));
        }
        assert_eq!(kinds, [Kind::Sequence, Kind::Frame]);
        let shown = decoder.next_picture().expect("shown");
        assert!(!shown.is_damaged, "{format:?}, {seed}");
        assert_eq!(shown.time, Some(91));
        assert!(decoder.next_picture().is_none());
        let (Picture::Eight(expected), Picture::Eight(actual)) = (&original, shown.picture) else {
            panic!("expected eight bits");
        };
        assert_eq!(actual.format(), &signalled);
        for p in 0..3 {
            let rows = expected.plane(p).rows().zip(actual.plane(p).rows());
            for (y, (wanted, got)) in rows.enumerate() {
                assert_eq!(
                    got, wanted,
                    "{format:?}, pattern {seed}, plane {p}, row {y}"
                );
            }
        }
    }
}

#[test]
fn lossless_keyframes_keep_each_visible_sample() {
    for (width, height) in [
        (1, 1),
        (4, 3),
        (7, 8),
        (8, 8),
        (8, 16),
        (16, 8),
        (24, 17),
        (32, 32),
        (64, 64),
        (65, 67),
        (63, 130),
        (130, 63),
        (320, 181),
        (4033, 65),
    ] {
        check(
            Format::new(width, height, Layout::Yuv420, 8),
            Edges::default(),
        );
    }
}

#[test]
fn carries_the_color_and_ignores_hidden_samples() {
    let mut format = Format::new(65, 67, Layout::Yuv420, 8);
    format.color = Color {
        primaries: 1,
        transfer: 1,
        matrix: 1,
        range: Range::Full,
    };
    for siting in [Siting::TopLeft, Siting::Left] {
        format.siting = siting;
        check(
            format,
            Edges {
                left: 2,
                top: 4,
                right: 3,
                bottom: 1,
            },
        );
    }
}

#[test]
fn rejects_bad_formats_before_changing_the_sample() {
    let size = |w, h| Format::new(w, h, Layout::Yuv420, 8);
    for (w, h) in [(4096, 2304), (2304, 4096)] {
        assert!(Encoder::lossless(size(w, h)).is_ok());
    }
    for (w, h) in [(4097, 2304), (4096, 2305), (1, u32::MAX), (u32::MAX, 1)] {
        assert!(matches!(
            Encoder::lossless(size(w, h)),
            Err(EncodeError::Size)
        ));
    }
    let format = size(16, 16);
    let mut deep = format;
    deep.chroma_bits = 10;
    for other in [
        size(0, 16),
        size(16, 0),
        Format::new(16, 16, Layout::Yuv444, 8),
        deep,
    ] {
        assert!(matches!(Encoder::lossless(other), Err(EncodeError::Format)));
    }
    let mut rgb = format;
    rgb.color = Color::SRGB;
    let mut centered = format;
    centered.siting = Siting::Center;
    for other in [rgb, centered] {
        assert!(matches!(Encoder::lossless(other), Err(EncodeError::Color)));
    }
    let mut encoder = Encoder::lossless(format).expect("encoder");
    let wrong = picture(size(17, 16), Edges::default(), 1);
    let mut bytes = vec![1, 2, 3];
    assert_eq!(
        encoder.encode(&wrong, &mut bytes),
        Err(EncodeError::Changed)
    );
    assert_eq!(bytes, [1, 2, 3]);
    let wide = Picture::from(Frame::<u16>::new(format, Edges::default(), 1024).expect("wide"));
    assert_eq!(encoder.encode(&wide, &mut bytes), Err(EncodeError::Format));
    assert_eq!(bytes, [1, 2, 3]);
    let input = picture(format, Edges::default(), 2);
    encoder.encode(&input, &mut bytes).expect("retry");
    let mut other = Vec::new();
    Encoder::lossless(format)
        .expect("new encoder")
        .encode(&input, &mut other)
        .expect("encode");
    assert_eq!(other, bytes);
}

#[test]
fn width_limit_starts_a_second_independent_tile() {
    for (width, starts) in [
        (4032, &[0, 1008][..]),
        (4033, &[0, 512, 1010]),
        (4096, &[0, 512, 1024]),
    ] {
        let format = Format::new(width, 9, Layout::Yuv420, 8);
        let mut encoder = Encoder::lossless(format).expect("encoder");
        let mut sample = Vec::new();
        encoder
            .encode(&picture(format, Edges::default(), 2), &mut sample)
            .expect("encode");
        let mut headers = Headers::new();
        let mut frames = 0;
        for unit in Units::new(&sample) {
            if let Some(Header::New(frame)) = headers.read(&unit.expect("unit")).expect("header") {
                assert_eq!(frame.tiles.columns, starts);
                assert_eq!(frame.tiles.rows, [0, 4]);
                assert_eq!(frame.tiles.count(), if width <= 4032 { 1 } else { 2 });
                frames += 1;
            }
        }
        assert_eq!(frames, 1);
    }
}

#[test]
fn key_interval_and_requests_count_only_successful_pictures() {
    let format = Format::new(97, 71, Layout::Yuv420, 8);
    let hidden = Edges {
        left: 2,
        top: 2,
        right: 5,
        bottom: 1,
    };
    let input = picture(format, hidden, 4);
    let wrong = picture(Format::new(97, 70, Layout::Yuv420, 8), hidden, 1);
    for quantizer in [0, 66, 172] {
        let mut encoder = Encoder::new(format, quantizer)
            .expect("encoder")
            .key_interval(3);
        let mut sample = Vec::new();
        let mut start = Vec::new();
        let mut decoder = Decoder::new(64 << 20);
        let kinds = [
            FrameKind::Key,
            FrameKind::Inter,
            FrameKind::Inter,
            FrameKind::Key,
            FrameKind::Inter,
            FrameKind::Key,
            FrameKind::Inter,
        ];
        for (n, expected) in (0_i64..).zip(kinds) {
            if n == 5 {
                encoder.request_keyframe();
            }
            let previous = sample.clone();
            assert_eq!(
                encoder.encode(&wrong, &mut sample),
                Err(EncodeError::Changed)
            );
            assert_eq!(sample, previous);
            let kind = encoder.encode(&input, &mut sample).expect("encode");
            assert_eq!(kind, expected);
            if kind == FrameKind::Key {
                decoder = Decoder::new(64 << 20);
                if start.is_empty() {
                    start.clone_from(&sample);
                }
                assert_eq!(sample, start);
                assert!(sample.starts_with(&encoder.setup()[4..]));
            } else {
                assert_eq!(Units::new(&sample).count(), 1);
                assert!(sample.len() < start.len());
            }
            for unit in Units::new(&sample) {
                decoder.push(&unit.expect("unit"), Some(n)).expect("decode");
            }
            let shown = decoder.next_picture().expect("picture");
            assert!(!shown.is_damaged);
            assert_eq!(shown.time, Some(n));
            assert!(decoder.next_picture().is_none());
            if quantizer == 0 {
                let (Picture::Eight(a), Picture::Eight(b)) = (&input, &shown.picture) else {
                    unreachable!()
                };
                for p in 0..3 {
                    assert!(a.plane(p).rows().eq(b.plane(p).rows()));
                }
            }
        }
        encoder = encoder.key_interval(0);
        for _ in 0..2 {
            assert_eq!(encoder.encode(&input, &mut sample), Ok(FrameKind::Key));
            assert_eq!(sample, start);
        }
    }
}

#[test]
fn lossless_pan_copies_texture_between_superblocks() {
    let format = Format::new(177, 131, Layout::Yuv420, 8);
    let Picture::Eight(texture) = picture(format, Edges::default(), 144) else {
        unreachable!()
    };
    let mut encoder = Encoder::lossless(format).expect("encoder").key_interval(10);
    let mut sample = Vec::new();
    let mut key_size = 0;
    let mut decoder = Decoder::new(64 << 20);
    for (n, (dx, dy)) in [(0, 0), (16, 2), (6, 8), (1, 1), (4, 0)]
        .into_iter()
        .enumerate()
    {
        let mut moved = Frame::<u8>::new(format, Edges::default(), 65536).expect("frame");
        for p in 0..3 {
            let shift = usize::from(p != 0);
            let plane = texture.plane(p);
            for (y, row) in moved.stored_mut(p).rows_mut().enumerate() {
                let from = plane.row((y + (dy >> shift)) % plane.height());
                row.copy_from_slice(from);
                row.rotate_left(dx >> shift);
            }
        }
        let input = Picture::from(moved);
        let kind = encoder.encode(&input, &mut sample).expect("encode");
        if n == 0 {
            key_size = sample.len();
            assert_eq!(kind, FrameKind::Key);
        } else {
            assert_eq!(kind, FrameKind::Inter);

            // With even displacements all three planes move by whole samples.
            if n <= 2 {
                assert!(
                    sample.len() * 3 < key_size,
                    "pan {n} took {} bytes",
                    sample.len()
                );
            }
        }
        for unit in Units::new(&sample) {
            decoder.push(&unit.expect("unit"), None).expect("decode");
        }
        let shown = decoder.next_picture().expect("picture");
        let (Picture::Eight(a), Picture::Eight(b)) = (input, shown.picture) else {
            unreachable!()
        };
        assert!(!shown.is_damaged);
        for p in 0..3 {
            assert!(
                a.plane(p).rows().eq(b.plane(p).rows()),
                "pan {n}, plane {p}"
            );
        }
    }
}
