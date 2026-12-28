use btf::{Btf, Error, Field};
use proptest::prelude::*;

use super::*;

proptest! {
    #[test]
    fn a_mutated_section_is_rejected_or_safe_to_inspect(
        changes in prop::collection::vec((0..256_usize, any::<u8>()), 0..8),
        big in any::<bool>(), extended in any::<bool>(),
    ) {
        let mut data = encode(&[S, STRUCT | 2, 24, F, 2, 0, G, 4, 64, INT, 1 << 24, 4, 32,
            E, ENUM | 1, 4, V, 123, 0, 3 << 24, 0, 5, 2, 2, 0, 2 << 24, 1],
            NAMES, big, extended);
        for (position, byte) in changes {
            let offset = position % data.len();
            data[offset] ^= byte;
        }
        if let Ok(btf) = Btf::parse(&data) {
            for d in btf.definitions() {
                let _ = (d.kind(), btf.identifier_at(d.name_offset()));
                if let Ok(ty) = d.ty() {
                    let _ = (ty.kind(), ty.integer_encoding(), ty.enumeration());
                    if let Some(proto) = ty.prototype() {
                        let _ = (proto.return_id(), proto.parameters().last());
                    }
                }
            }
            let _ = (btf.function_id("S"), btf.typedef_id("S"));
            for section in btf.data_sections() {
                let _ = (btf.identifier_at(section.name_offset()), section.type_offset());
                for variable in section.variables().flatten() {
                    let _ = variable.ty.size_bytes();
                }
            }
            for a in btf.aggregates() {
                let _ = (a.name(), a.member("f"), a.name_offset(), a.type_offset());
                for member in a.members().flatten() {
                    let _ = member.byte_offset();
                    let _ = member.member("f");
                    let ty = member.ty();
                    let _ = (ty.aggregate(), ty.pointee(), ty.size_bytes());
                    if let Ok((element, _)) = ty.array() {
                        let _ = (element.pointee(), element.array(), element.is_integer::<u8>());
                    }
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
