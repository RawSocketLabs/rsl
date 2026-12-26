use btf::{Btf, EnumValue, Error};

use super::*;

#[test]
fn headers_byte_orders_and_anonymous_paths() {
    #[rustfmt::skip]
    let records = [
        S, STRUCT | 3, 24, 0, 2, 32, G, 6, 128, 15, 5, 0,
        0, 10 << 24, 3,
        0, UNION | 1, 12, 0, 4, 0,
        0, STRUCT | 1, 12, F, 5, 64,
        INT, 1 << 24, 4, 32,
        0, 2 << 24, 1,
    ];
    for big in [false, true] {
        for extended in [false, true] {
            let data = encode(&records, NAMES, big, extended);
            let btf = Btf::parse(&data).unwrap();
            assert_eq!(btf.type_count(), 6);
            let s = btf.unique_struct("S").unwrap();
            assert_eq!(s.id(), 1);
            assert_eq!(s.size_bytes(), 24);
            assert_eq!(s.name(), b"S");
            assert_eq!(
                s.name().as_ptr(),
                data[data.len() - NAMES.len() + 1..].as_ptr()
            );
            assert_eq!(s.members().len(), 3);
            let anon = s.members().next().unwrap().unwrap();
            assert_eq!(anon.name(), b"");
            assert_eq!(anon.type_id(), 2);
            let field = s.member("f").unwrap();
            assert_eq!(field.name(), b"f");
            assert_eq!(field.type_id(), 5);
            assert_eq!(field.bit_offset(), 96);
            assert_eq!(field.byte_offset(), Ok(12));
            assert_eq!(s.member("g").unwrap().byte_offset(), Ok(16));
            assert_eq!(s.member("missing"), Err(Error::Missing));
            assert_eq!(btf.aggregates().filter(|a| a.is_union()).count(), 1);
            assert_eq!(
                btf.aggregates()
                    .nth(2)
                    .unwrap()
                    .member("f")
                    .unwrap()
                    .bit_offset(),
                64
            );
        }
    }
}

#[test]
fn same_id_in_two_sources_and_repeated_names_in_one_source() {
    let (a, b) = (simple(0), simple(32));
    let (left, right) = (Btf::parse(&a).unwrap(), Btf::parse(&b).unwrap());
    let (s, t) = (
        left.unique_struct("S").unwrap(),
        right.unique_struct("S").unwrap(),
    );
    assert_eq!(s.id(), t.id());
    assert_eq!(s.member("f").unwrap().byte_offset(), Ok(0));
    assert_eq!(t.member("f").unwrap().byte_offset(), Ok(4));

    #[rustfmt::skip]
    let data = section(&[
        S, STRUCT, 0, S, UNION, 0, S, 7 << 24, 0,
        S, STRUCT | 1, 4, F, 5, 0,
        INT, 1 << 24, 4, 32,
    ]);
    let btf = Btf::parse(&data).unwrap();
    assert_eq!(btf.unique_struct("S").unwrap_err(), Error::Ambiguous);
    let mut candidates = btf.structs_named("S");
    assert_eq!(candidates.next().unwrap().id(), 1);
    let last = candidates.next().unwrap();
    assert_eq!(last.id(), 4);
    assert_eq!(last.member("f").unwrap().byte_offset(), Ok(0));
    assert!(candidates.next().is_none());
    for name in ["", "s", "S\0f", "Sf", "f"] {
        assert_eq!(btf.unique_struct(name).unwrap_err(), Error::Missing);
    }
}

#[test]
fn promotion_counts_paths_even_when_the_child_and_position_are_identical() {
    #[rustfmt::skip]
    let data = section(&[
        S, UNION | 2, 4, 0, 2, 0, 0, 2, 0,
        0, STRUCT | 1, 4, F, 3, 0,
        INT, 1 << 24, 4, 32,
    ]);
    let btf = Btf::parse(&data).unwrap();
    let union = btf.aggregates().next().unwrap();
    assert_eq!(union.member("f"), Err(Error::Ambiguous));
    assert_eq!(union.member("g"), Err(Error::Missing));
}

#[test]
fn explicit_and_legacy_widths_survive_alignment_and_modifiers() {
    #[rustfmt::skip]
    let records = [
        S, STRUCT | FLAG | 2, 8, F, 2, (4 << 24) | 8, G, 2, (7 << 24) | 0x0d,
        INT, 1 << 24, 4, 32,
        15, STRUCT | 2, 12, F, 4, 8, G, 2, 33,
        0, 8 << 24, 5,
        0, 18 << 24, 6,
        INT, 1 << 24, 4, (8 << 16) | 3,
    ];
    for big in [true, false] {
        let data = encode(&records, NAMES, big, false);
        let btf = Btf::parse(&data).unwrap();
        for (owner, name, offset, width) in
            [("S", "f", 8, 4), ("S", "g", 13, 7), ("other", "f", 16, 3)]
        {
            let field = btf.unique_struct(owner).unwrap().member(name).unwrap();
            assert_eq!(field.bit_offset(), offset);
            assert_eq!(field.bitfield_size(), Some(width));
            assert_eq!(field.byte_offset(), Err(Error::Bitfield));
        }
        let other = btf.unique_struct("other").unwrap();
        assert_eq!(other.member("f").unwrap().type_id(), 4);
        assert_eq!(
            other.member("g").unwrap().byte_offset(),
            Err(Error::Unaligned)
        );
    }
}

#[test]
fn ordinary_offsets_use_all_32_bits() {
    let data = section(&[
        S,
        STRUCT | 1,
        u32::MAX,
        F,
        2,
        0xffff_fff8,
        INT,
        1 << 24,
        4,
        32,
    ]);
    let btf = Btf::parse(&data).unwrap();
    let f = btf.unique_struct("S").unwrap().member("f").unwrap();
    assert_eq!(f.bitfield_size(), None);
    assert_eq!(f.byte_offset(), Ok(0x1fff_ffff));
}

#[test]
fn enum_encodings_both_orders() {
    use EnumValue::{Signed, Unsigned};
    for big in [true, false] {
        for (kind, expected) in [
            (ENUM, Unsigned(0xffff_fffd)),
            (FLAG | ENUM, Signed(-3)),
            (ENUM64, Unsigned(0xffff_ffff_ffff_fffd)),
            (FLAG | ENUM64, Signed(-3)),
        ] {
            let mut records = vec![E, kind | 1, 4, V, 0xffff_fffd];
            if kind & !FLAG == ENUM64 {
                records[2] = 8;
                records.push(u32::MAX);
            }
            let data = encode(&records, NAMES, big, true);
            let btf = Btf::parse(&data).unwrap();
            let e = btf.unique_enum("E").unwrap();
            assert_eq!(e.id(), 1);
            assert_eq!(e.size_bytes(), records[2]);
            assert_eq!(e.is_signed(), kind & FLAG != 0);
            assert_eq!(e.name(), b"E");
            assert_eq!(e.value("V"), Ok(expected));
            assert_eq!(e.value(""), Err(Error::Missing));
            assert_eq!(
                e.values().collect::<Vec<_>>(),
                [(b"V".as_slice(), expected)]
            );
        }
    }
    let data = section(&[E, ENUM | 2, 4, V, 1, V, 2, E, ENUM64, 8]);
    let btf = Btf::parse(&data).unwrap();
    assert_eq!(btf.unique_enum("E").unwrap_err(), Error::Ambiguous);
    assert_eq!(
        btf.enums().next().unwrap().value("V"),
        Err(Error::Ambiguous)
    );
}

#[test]
fn counts_use_24_bits_and_leave_the_next_record_intact() {
    let mut records = vec![E, ENUM | 65_536, 4];
    for i in 0..65_536 {
        records.extend([V, i]);
    }
    records.extend([S, STRUCT, 12]);
    let data = section(&records);
    let btf = Btf::parse(&data).unwrap();
    assert_eq!(btf.unique_enum("E").unwrap().values().len(), 65_536);
    assert_eq!(btf.unique_struct("S").unwrap().id(), 2);
}

#[test]
fn skip_unqueried_kinds_without_losing_record_boundaries() {
    #[rustfmt::skip]
    let data = section(&[
        INT, 1 << 24, 4, 32,
        0, 2 << 24, 0,
        0, 3 << 24, 0, 1, 1, 4,
        G, 7 << 24, 0,
        G, 8 << 24, 1,
        0, 9 << 24, 5,
        0, 10 << 24, 6,
        0, 11 << 24, 2,
        F, (12 << 24) | 2, 10,
        0, (13 << 24) | 2, 1, G, 2, 0, 0,
        G, 14 << 24, 1, 1,
        V, (15 << 24) | 1, 4, 11, 0, 4,
        F, 16 << 24, 8,
        F, 17 << 24, 11, u32::MAX,
        F, 18 << 24, 2,
        S, STRUCT, 16,
    ]);
    let btf = Btf::parse(&data).unwrap();
    assert_eq!(btf.unique_struct("S").unwrap().id(), 16);
}
