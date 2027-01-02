use super::{Decoder, Error, Modes, Vec};

/// Packs Vorbis fields least-significant bit first.
fn pack(fields: &[(u32, usize)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut at = 0;
    for &(value, width) in fields {
        for bit in 0..width {
            if at % 8 == 0 {
                bytes.push(0);
            }
            bytes[at / 8] |= (((value >> bit) & 1) as u8) << (at % 8);
            at += 1;
        }
    }
    bytes
}

/// Makes a stereo setup with one scalar classbook and one unit-valued vector book.
fn setup(couplings: u32, scalar_stage: bool) -> Vec<u8> {
    let mut fields = alloc::vec![(1, 8)]; // Two codebooks.
    for lookup in [0, 2] {
        fields.extend([
            (0x56_43_42, 24),
            (1, 16),
            (1, 24), // One dimension and entry.
            (0, 1),
            (0, 1),
            (0, 5),
            (lookup, 4),
        ]);
        if lookup != 0 {
            fields.extend([(788 << 21 | 1, 32), (0, 32), (0, 4), (0, 1), (0, 1)]);
        }
    }
    fields.extend([
        (0, 6),
        (0, 16), // Time transform.
        (0, 6),
        (1, 16),
        (0, 5),
        (0, 2),
        (12, 4), // Floor 1 with two endpoints.
        (0, 6),
        (2, 16),
        (0, 24),
        (u32::from(!scalar_stage), 24),
        (0, 24),
        (0, 6),
        (0, 8),
        (1, 3),
        (0, 1),
        (u32::from(!scalar_stage), 8),
        (0, 6),
        (0, 16),
        (0, 1),
        (1, 1),
        (couplings - 1, 8), // Mapping.
    ]);
    fields.extend((0..couplings).flat_map(|_| [(0, 1), (1, 1)]));
    fields.extend([(0, 2), (0, 8), (0, 8), (0, 8), (1, 6)]);
    for long in [0, 1] {
        fields.extend([(long, 1), (0, 16), (0, 16), (0, 8)]);
    }
    fields.push((1, 1));
    [b"\x05vorbis".as_slice(), &pack(&fields)].concat()
}

#[test]
fn rejects_scalar_stage_even_if_residue_has_no_partitions() {
    let packet = setup(1, true);
    assert!(Modes::read(&packet, 2).is_some());
    assert!(matches!(
        Decoder::new(&packet, 2, 64, 8192),
        Err(Error::Setup)
    ));
}

#[test]
fn maximum_coupling_silence_primes_and_preserves_block_lengths() {
    let mut decoder = Decoder::new(&setup(256, false), 2, 64, 8192).unwrap();
    assert_eq!(decoder.decode(&[0x0e]).unwrap(), Vec::<Vec<f64>>::new());
    for (packet, samples) in [(0x0e, 4096), (0, 2064), (0x0a, 2064)] {
        assert_eq!(
            decoder.decode(&[packet]).unwrap(),
            alloc::vec![alloc::vec![0.0; samples]; 2]
        );
    }
}

#[test]
fn truncated_second_floor_preserves_overlap_and_resumes_after_silence() {
    let setup = setup(256, false);
    let mut truncated = Decoder::new(&setup, 2, 64, 8192).unwrap();
    let mut silent = Decoder::new(&setup, 2, 64, 8192).unwrap();
    let active = pack(&[(0, 2), (1, 1), (255, 8), (255, 8), (0, 1), (0, 2)]);
    for decoder in [&mut truncated, &mut silent] {
        assert_eq!(decoder.decode(&active).unwrap(), Vec::<Vec<f64>>::new());
    }
    let missing_second = pack(&[(0x0a, 4), (1, 1), (255, 8), (255, 8), (1, 1)]);
    let tail = truncated.decode(&missing_second).unwrap();
    assert_eq!(tail, silent.decode(&[0x0a]).unwrap());
    assert_eq!(tail[0].len(), 2064);
    assert!(tail[0][..32].iter().any(|&sample| sample != 0.0));
    assert!(
        tail[0][32..]
            .iter()
            .chain(&tail[1])
            .all(|&sample| sample == 0.0)
    );
    let resumed = truncated.decode(&active).unwrap();
    assert_eq!(resumed, silent.decode(&active).unwrap());
    assert!(resumed[0].iter().any(|&sample| sample != 0.0));
}

#[test]
fn active_angle_recovers_the_magnitude_with_an_absent_floor() {
    let setup = setup(1, false);
    let mut decoder = Decoder::new(&setup, 2, 64, 8192).unwrap();
    let mut reference = Decoder::new(&setup, 2, 64, 8192).unwrap();
    let angle = pack(&[(0, 2), (0, 1), (1, 1), (255, 8), (255, 8), (0, 2)]);
    let magnitude = pack(&[(0, 2), (1, 1), (255, 8), (255, 8), (0, 1), (0, 2)]);
    decoder.decode(&[0]).unwrap();
    reference.decode(&[0]).unwrap();
    let output = decoder.decode(&angle).unwrap();
    assert!(output[0].iter().all(|&sample| sample == 0.0));
    assert!(output[1].iter().any(|&sample| sample != 0.0));
    assert_eq!(output[1], reference.decode(&magnitude).unwrap()[0]);
}
