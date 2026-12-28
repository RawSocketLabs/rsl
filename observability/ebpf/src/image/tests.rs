use super::*;
use object::write::{Object, Symbol, SymbolSection};
use object::{BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolScope};

fn object(architecture: Architecture, endian: Endianness, extra: (&str, u64, u64)) -> Vec<u8> {
    let mut file = Object::new(BinaryFormat::Elf, architecture, endian);
    let ro = file.add_section(Vec::new(), b".rodata".to_vec(), SectionKind::ReadOnlyData);
    file.append_section_data(ro, &[0; 16], 8);
    for (name, value, size) in [("A", 0, 8), extra] {
        file.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value,
            size,
            kind: SymbolKind::Data,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(ro),
            flags: SymbolFlags::None,
        });
    }
    file.write().unwrap()
}

fn bpf(extra: (&str, u64, u64)) -> Vec<u8> {
    object(Architecture::Bpf, Endianness::default(), extra)
}

#[test]
fn binding_keeps_the_checked_bytes_without_the_symbol_index() {
    let bytes = bpf(("B", 8, 8));
    let mut globals = Globals::default();
    globals.set("A", 1u64).unwrap();
    let prepared = Image::parse(&bytes).unwrap().bind(&globals).unwrap();
    assert!(std::ptr::eq(prepared.bytes, bytes.as_slice()));
    assert!(matches!(prepared.initial[".rodata"], Cow::Owned(_)));
    let unpatched = Image::parse(&bytes)
        .unwrap()
        .bind(&Globals::default())
        .unwrap();
    assert!(matches!(unpatched.initial[".rodata"], Cow::Borrowed(_)));
    assert_eq!(unpatched.initial_value(".rodata").unwrap(), [0; 16]);

    let wrong = bpf(("B", 4, 8));
    assert!(matches!(
        Image::parse(&wrong).unwrap().bind(&globals),
        Err(Error::Overlap(..))
    ));
}

#[cfg(feature = "btf")]
#[test]
fn distinguish_absent_invalid_duplicate_and_wrong_endian_type_sections() {
    fn with_btf(endian: Endianness, sections: &[&[u8]]) -> Vec<u8> {
        let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, endian);
        for data in sections {
            let id = file.add_section(Vec::new(), b".BTF".to_vec(), SectionKind::ReadOnlyData);
            file.append_section_data(id, data, 4);
        }
        file.write().unwrap()
    }

    // One pointer to void and the mandatory empty string.
    let words = [24u32, 0, 12, 12, 1, 0, 2 << 24, 0];
    let mut little = vec![0x9f, 0xeb, 1, 0];
    let mut big = vec![0xeb, 0x9f, 1, 0];
    little.extend(words.into_iter().flat_map(u32::to_le_bytes).chain([0]));
    big.extend(words.into_iter().flat_map(u32::to_be_bytes).chain([0]));
    assert!(
        Image::parse(&bpf(("B", 8, 8)))
            .unwrap()
            .btf()
            .unwrap()
            .is_none()
    );
    for (order, raw, other) in [
        (Endianness::Little, &little[..], &big[..]),
        (Endianness::Big, &big[..], &little[..]),
    ] {
        let valid = with_btf(order, &[raw]);
        let btf = Image::parse(&valid).unwrap().btf().unwrap().unwrap();
        assert_eq!(btf.type_count(), 1);
        let invalid = with_btf(order, &[&raw[..10]]);
        assert!(matches!(
            Image::parse(&invalid).unwrap().btf(),
            Err(Error::Btf(_))
        ));
        let duplicate = with_btf(order, &[raw, raw]);
        assert!(matches!(
            Image::parse(&duplicate).unwrap().btf(),
            Err(Error::DuplicateBtf)
        ));
        let mixed = with_btf(order, &[other]);
        assert!(matches!(
            Image::parse(&mixed).unwrap().btf(),
            Err(Error::BtfByteOrder)
        ));
    }
}

#[test]
fn adjacent_names_are_valid_but_overlapping_bindings_are_rejected() {
    let mut globals = Globals::default();
    globals.extend([("B", 2u64), ("A", 1)]).unwrap();
    Image::parse(&bpf(("B", 8, 8)))
        .unwrap()
        .validate(&globals)
        .unwrap();
    assert!(matches!(
        Image::parse(&bpf(("B", 4, 8))).unwrap().validate(&globals),
        Err(Error::Overlap(a,b)) if a == "A" && b == "B"
    ));
    for name in ["A", "B"] {
        let mut single = Globals::default();
        single.set(name, 1u64).unwrap();
        assert!(matches!(
            Image::parse(&bpf(("B", 4, 8))).unwrap().validate(&single),
            Err(Error::Overlap(bound, alias)) if bound == name && alias != name
        ));
        Image::parse(&bpf(("B", 8, 8)))
            .unwrap()
            .validate(&single)
            .unwrap();
    }
    let bytes = bpf(("A", 8, 8));
    let image = Image::parse(&bytes).unwrap();
    assert_eq!(image.globals().count(), 0);
    assert!(matches!(image.validate(&globals), Err(Error::Ambiguous(name)) if name == "A"));
}

#[test]
fn reject_overflow_or_truncation_before_any_load() {
    for value in [9, u64::MAX] {
        assert!(
            matches!(Image::parse(&bpf(("B", value, 8))), Err(Error::Bounds(name)) if name == "B")
        );
    }
    let bytes = bpf(("B", 8, 8));
    assert!(Image::parse(&bytes[..bytes.len() / 2]).is_err());
    assert!(matches!(
        Image::parse(&object(
            Architecture::X86_64,
            Endianness::Little,
            ("B", 8, 8)
        )),
        Err(Error::Format)
    ));
}

#[test]
fn foreign_byte_order_is_inspectable_but_cannot_bind_native_words() {
    let endian = if cfg!(target_endian = "little") {
        Endianness::Big
    } else {
        Endianness::Little
    };
    let bytes = object(Architecture::Bpf, endian, ("B", 8, 8));
    let image = Image::parse(&bytes).unwrap();
    assert_eq!(image.globals().count(), 2);
    let mut globals = Globals::default();
    globals.set("A", 1u64).unwrap();
    assert!(matches!(image.validate(&globals), Err(Error::ByteOrder)));
}

#[test]
fn null_section_and_section_names_must_be_authoritative() {
    // The ELF64 header stores the section table at 40 and the string
    // table index at 62. Native order matches this fixture.
    let mut bytes = bpf(("B", 8, 8));
    let offset = usize::try_from(u64::from_ne_bytes(bytes[40..48].try_into().unwrap())).unwrap();
    let strings = usize::from(u16::from_ne_bytes(bytes[62..64].try_into().unwrap()));
    bytes[offset..offset + 4].copy_from_slice(&1u32.to_ne_bytes());
    assert!(Image::parse(&bytes).is_err());
    bytes[offset..offset + 4].fill(0);
    let kind = offset + 64 * strings + 4;
    bytes[kind..kind + 4].copy_from_slice(&object::elf::SHT_PROGBITS.to_ne_bytes());
    assert!(Image::parse(&bytes).is_err());
}
