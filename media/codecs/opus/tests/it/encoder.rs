//! Packets, predictor state and delay at the public encoder boundary.

use media_opus::{Bandwidth, Block, Decoder, EncodeError, Encoder, Mode, Packet, RATE};

fn tone(frequency: f32, count: u16) -> Vec<f32> {
    let step = std::f32::consts::TAU * frequency / 48000.0;
    (0..count)
        .map(|i| (step * f32::from(i)).sin() * 0.6)
        .collect()
}

#[test]
fn encoder_and_decoder_end_on_the_same_range() {
    let left = tone(351.0, 960);
    let right = tone(1327.0, 960);
    let zero = [0.0; 960];
    for stereo in [false, true] {
        for bits in [
            24_000, 48_000, 48_400, 64_000, 96_000, 127_600, 128_000, 192_000, 256_000, 510_000,
        ] {
            if stereo && bits < 48_000 {
                continue;
            }
            let mut encoder = if stereo {
                Encoder::stereo()
            } else {
                Encoder::mono()
            }
            .bitrate(bits)
            .unwrap();
            assert_eq!(encoder.final_range(), 0);
            assert_eq!(encoder.packet_bytes(), (bits / 400) as usize);
            let head = encoder.head();
            assert_eq!(head.channels(), 1 + u8::from(stereo));
            assert_eq!((head.input_rate, head.skip), (RATE, 120));
            let mut decoder = Decoder::new(&head);
            let mut block = Block::new();
            let mut data = vec![42];
            for (n, channels) in [
                [&zero[..], &zero[..]],
                [&left, &right],
                [&zero, &left],
                [&right, &zero],
                [&zero, &zero],
            ]
            .into_iter()
            .enumerate()
            {
                let start = data.len();
                encoder
                    .encode(channels.into_iter().take(head.channels().into()), &mut data)
                    .unwrap();
                assert_eq!(data[0], 42);
                let bytes = &data[start..];
                let packet = Packet::read(bytes).unwrap();
                assert_eq!(packet.is_stereo(), stereo);
                assert_eq!(packet.mode(), Mode::Celt);
                assert_eq!(packet.bandwidth(), Bandwidth::Full);
                assert_eq!(packet.samples(), 960);
                assert_eq!(packet.frames().len(), 1);
                assert_eq!(bytes.len(), encoder.packet_bytes());
                decoder.decode(bytes, &mut block).unwrap();
                assert_eq!(
                    decoder.final_range(),
                    encoder.final_range(),
                    "{stereo} {bits} {n}"
                );
                assert_eq!(
                    (block.len(), block.damaged(), block.concealed()),
                    (960, 0, 0)
                );
                assert!(block.channels().flatten().all(|x| x.is_finite()));
                if n == 0 {
                    assert!(block.channels().flatten().all(|&x| x == 0.0));
                }
            }
        }
    }
}

#[test]
fn no_sample_is_lost_at_the_end() {
    for length in [
        0, 1, 119, 120, 839, 840, 841, 959, 960, 961, 1799, 1800, 1801, 1919, 1920,
    ] {
        let mut encoder = Encoder::mono().bitrate(192_000).unwrap();
        let mut input = vec![0.0; length];
        if let Some(last) = input.last_mut() {
            *last = 0.8;
        }
        let size = encoder.packet_bytes();
        let head = encoder.head();
        let mut output = Vec::new();
        let mut blocks = input.chunks_exact(encoder.block_size());
        for block in &mut blocks {
            encoder.encode([block], &mut output).unwrap();
        }
        let padding = encoder.finish([blocks.remainder()], &mut output).unwrap();
        assert_eq!(output.len(), size * (length + 120).div_ceil(960));
        let mut decoder = Decoder::new(&head);
        let mut block = Block::new();
        let mut samples = Vec::new();
        for packet in output.chunks_exact(size) {
            decoder.decode(packet, &mut block).unwrap();
            assert_eq!(block.damaged(), 0);
            samples.extend_from_slice(block.channel(0));
        }
        let played = &samples[head.skip.into()..samples.len() - usize::from(padding)];
        assert_eq!(played.len(), length);
        if let Some(&last) = played.last() {
            assert!(last > 0.3, "length {length}, last {last}");
        }
    }
}

#[test]
fn input_errors_leave_the_stream_and_bytes_alone() {
    for bits in [0, 23999, 24_001, 50001, 510_400, u32::MAX] {
        assert_eq!(
            Encoder::mono().bitrate(bits).unwrap_err(),
            EncodeError::Bitrate
        );
    }
    assert_eq!(
        Encoder::stereo().bitrate(32_000).unwrap_err(),
        EncodeError::Bitrate
    );
    let mut enc = Encoder::stereo();
    let sound = tone(431.0, 960);
    let both = [&sound[..]; 2];
    let mut data = Vec::new();
    enc.encode(both, &mut data).unwrap();
    let before = data.clone();
    let mut original = enc.clone();
    assert_eq!(
        enc.encode([&sound[..]], &mut data),
        Err(EncodeError::Channels)
    );
    assert_eq!(
        enc.encode(std::iter::repeat(&sound[..]), &mut data),
        Err(EncodeError::Channels)
    );
    assert_eq!(
        enc.encode([&sound, &sound[..959]], &mut data),
        Err(EncodeError::Length)
    );
    assert_eq!(
        enc.clone().finish(both, &mut data),
        Err(EncodeError::Length)
    );
    assert_eq!(
        enc.clone().finish([&sound[..1], &sound[..0]], &mut data),
        Err(EncodeError::Length)
    );
    for sample in [-1.01, 1.01, f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        let mut bad = sound.clone();
        bad[959] = sample;
        assert_eq!(
            enc.encode([&sound[..], &bad], &mut data),
            Err(EncodeError::Sample)
        );
    }
    assert_eq!(data, before);
    let mut expected = before;
    original.encode(both, &mut expected).unwrap();
    enc.encode(both, &mut data).unwrap();
    assert_eq!(expected, data);
}

#[test]
fn stereo_tones_keep_their_level_phase_and_channel() {
    let input = [tone(340.0, 5700), tone(3200.0, 5700)];
    let mut encoder = Encoder::stereo();
    let head = encoder.head();
    let size = encoder.packet_bytes();
    let mut data = Vec::new();
    for at in (0..4800).step_by(960) {
        encoder
            .encode(input.each_ref().map(|c| &c[at..at + 960]), &mut data)
            .unwrap();
    }
    let trim = encoder
        .finish(input.each_ref().map(|c| &c[4800..]), &mut data)
        .unwrap();
    let mut decoder = Decoder::new(&head);
    let mut block = Block::new();
    let mut output = [Vec::new(), Vec::new()];
    for packet in data.chunks_exact(size) {
        decoder.decode(packet, &mut block).unwrap();
        for (out, samples) in output.iter_mut().zip(block.channels()) {
            out.extend_from_slice(samples);
        }
    }
    for (want, got) in input.iter().zip(output) {
        let played = &got[head.skip.into()..got.len() - usize::from(trim)];
        assert_eq!(played.len(), want.len());
        let error: f32 = want.iter().zip(played).map(|(x, y)| (x - y).powi(2)).sum();
        let energy: f32 = want.iter().map(|v| v * v).sum();
        assert!(error < energy * 0.001, "relative error {}", error / energy);
    }
}

#[test]
fn attacks_stay_local_when_the_other_channel_is_steady() {
    let mut encoder = Encoder::stereo();
    let head = encoder.head();
    let size = encoder.packet_bytes();
    let tone = tone(460.0, 9600);
    let mut clicks = vec![0.0; tone.len()];
    let positions = [777, 1920, 3663, 5771, 7536, 9460];
    for index in positions {
        clicks[index] = 0.85;
    }
    let mut packets = Vec::new();
    let mut decoder = Decoder::new(&head);
    let mut block = Block::new();
    let mut left = Vec::new();
    let mut right = Vec::new();
    for (hit, sound) in clicks
        .as_chunks::<960>()
        .0
        .iter()
        .zip(tone.as_chunks::<960>().0)
    {
        encoder
            .encode([&hit[..], &sound[..]], &mut packets)
            .unwrap();
        decoder
            .decode(&packets[packets.len() - size..], &mut block)
            .unwrap();
        assert_eq!(decoder.final_range(), encoder.final_range());
        assert_eq!(block.damaged(), 0);
        left.extend_from_slice(block.channel(0));
        right.extend_from_slice(block.channel(1));
    }
    for index in positions {
        let at = index + usize::from(head.skip);
        let early = &left[at - 600..at - 240];
        let energy: f32 = early.iter().map(|x| x * x).sum();
        assert!(energy < 0.03, "energy {energy} before {at}");
        assert!(left[at] > 0.4, "peak {} at {at}", left[at]);
    }
    let error: f32 = tone
        .iter()
        .zip(&right[head.skip.into()..])
        .map(|(x, y)| (x - y).powi(2))
        .sum();
    assert!(error < 1.0, "steady channel error {error}");
}

#[test]
fn a_quiet_click_does_not_switch_both_channels_to_short_blocks() {
    let steady = tone(9600.0, 2880);
    for quiet in [0, 1] {
        for height in [1.0 / 32768.0, 1e-15] {
            let mut encoder = Encoder::stereo().bitrate(48_000).unwrap();
            let mut decoder = Decoder::new(&encoder.head());
            let mut block = Block::new();
            let mut packet = Vec::new();
            let mut click = [0.0; 2880];
            click[2697] = height;
            for at in [0, 960, 1920] {
                let mut channels = [&steady[at..at + 960]; 2];
                channels[quiet] = &click[at..at + 960];
                packet.clear();
                encoder.encode(channels, &mut packet).unwrap();
                decoder.decode(&packet, &mut block).unwrap();
                assert_eq!(encoder.final_range(), decoder.final_range());
            }

            // Check just the block with the click, compensating for the overlap.
            let want = &steady[1800..2760];
            let got = block.channel(1 - quiet);
            let error: f32 = want.iter().zip(got).map(|(x, y)| (x - y).powi(2)).sum();
            let energy: f32 = want.iter().map(|v| v * v).sum();
            assert!(error < energy * 0.004, "relative error {}", error / energy);
        }
    }
}
