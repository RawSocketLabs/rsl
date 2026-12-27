use btf::{Btf, Error, Field};
use proptest::prelude::*;

use super::*;

proptest! {
    #[test]
    fn a_mutated_section_is_rejected_or_safe_to_inspect(
        changes in prop::collection::vec((0..256_usize, any::<u8>()), 0..8),
        big in any::<bool>(), extended in any::<bool>(),
    ) {
        let mut data = encode(&[S, STRUCT | 1, 8, F, 2, 0, INT, 1 << 24, 4, 32,
            E, ENUM | 1, 4, V, 123], NAMES, big, extended);
        for (position, byte) in changes {
            let offset = position % data.len();
            data[offset] ^= byte;
        }
        if let Ok(btf) = Btf::parse(&data) {
            for a in btf.aggregates() {
                let _ = (a.name(), a.member("f"));
                for member in a.members().flatten() {
                    let _ = member.byte_offset();
                    let _ = member.member("f");
                    if let Ok(field) = member.integer::<u32>() {
                        let _ = field.read(&data);
                    }
                }
            }
            for e in btf.enums() {
                let _ = (e.name(), e.value("V"), e.values().last());
            }
        }
    }

    #[test]
    fn a_byte_projection_never_rounds_a_bit_position(
        bits in 0..=128_u32, width in 0..=32_u32, big in any::<bool>(),
    ) {
        let data = encode(&[S, STRUCT | FLAG | 1, 20, F, 2, bits | (width << 24),
            INT, 1 << 24, 4, 32], NAMES, big, true);
        let btf = Btf::parse(&data).unwrap();
        let member = btf.unique_struct("S").unwrap().member("f").unwrap();
        prop_assert_eq!(member.bit_offset(), u64::from(bits));
        let result = if width != 0 {
            Err(Error::Bitfield)
        } else if bits % 8 != 0 {
            Err(Error::Unaligned)
        } else {
            Ok(bits / 8)
        };
        prop_assert_eq!(member.byte_offset(), result);
        prop_assert_eq!(member.integer::<u32>().map(Field::byte_offset), result);
    }
}
