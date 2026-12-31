//! Independent codes for all the prefix lengths in section 6.3.4.

use std::vec;
use std::vec::Vec;

use super::{Boolean, remap};
use crate::defaults::INITIAL;

/// Choose zero as the final value and work backwards through each interval subdivision.
/// This produces just enough bits to read the given decisions, with zeros up to the byte boundary.
fn encode(decisions: &[(u8, bool)]) -> Vec<u8> {
    let mut steps = Vec::new();
    let mut range = 128_u16;
    for &(p, one) in decisions {
        let split = (range - 1) * u16::from(p) / 256 + 1;
        range = if one { range - split } else { split };
        let mut count = 0;
        while range < 128 {
            range *= 2;
            count += 1;
        }
        steps.push((if one { split } else { 0 }, count));
    }
    let mut tail = Vec::new();
    let mut value = 0_u16;
    for (offset, count) in steps.into_iter().rev() {
        for _ in 0..count {
            tail.push(u8::from(value & 1 != 0));
            value /= 2;
        }
        value += offset;
    }
    let mut bytes = vec![u8::try_from(value).unwrap()];
    tail.reverse();
    tail.resize(tail.len().next_multiple_of(8), 0);
    for chunk in tail.as_chunks::<8>().0 {
        bytes.push(chunk.iter().fold(0, |byte, &bit| byte * 2 + bit));
    }
    bytes
}

fn literal(into: &mut Vec<(u8, bool)>, value: u16, width: u8) {
    for n in (0..width).rev() {
        into.push((128, value & (1 << n) != 0));
    }
}

#[test]
fn every_delta_is_read_with_the_specified_length() {
    let mut bits = Vec::new();
    for v in 0..255 {
        let (code, length) = match v {
            0..=15 => (v, 5),
            16..=31 => (0b10_0000 + v - 16, 6),
            32..=63 => (0b1100_0000 + v - 32, 8),
            64..=128 => (0b11_1000_0000 + v - 64, 10),
            _ => (0b111_0000_0000 + 130 + v - 129, 11),
        };
        literal(&mut bits, code, length);
    }
    let data = encode(&bits);
    let mut b = Boolean::new(&data).unwrap();
    for v in 0..255 {
        assert_eq!(b.change(), Ok(v));
    }
    b.finish().unwrap();
}

#[test]
fn updates_reach_every_other_probability_and_never_zero() {
    for p in 1..=255 {
        let mut seen = [false; 256];
        for delta in 0..254 {
            let next = remap(p, delta);
            assert!(!seen[usize::from(next)]);
            seen[usize::from(next)] = true;
        }
        assert!(!seen[0]);
        assert!(!seen[usize::from(p)]);
        assert_eq!(remap(p, 254), remap(p, 253));
    }
}

#[test]
fn updates_are_relative_except_for_motion() {
    let mut bits = vec![(252, false), (252, true)];
    literal(&mut bits, 0, 5);
    bits.extend([(252, false), (252, true)]);
    literal(&mut bits, 127, 7);
    bits.extend([(252, true)]);
    literal(&mut bits, 0, 7);
    let data = encode(&bits);
    let mut b = Boolean::new(&data).unwrap();
    let mut tables = INITIAL;
    b.update(&mut tables.skip).unwrap();
    b.replace(&mut tables.sign).unwrap();
    b.finish().unwrap();
    assert_eq!(tables.skip, [192, 124, 64]);
    assert_eq!(tables.sign, [255, 1]);
}
