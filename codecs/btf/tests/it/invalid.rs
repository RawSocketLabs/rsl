use btf::{Btf, Error, Kind};

use super::*;

#[test]
fn every_truncated_prefix_fails() {
    for big in [false, true] {
        for extended in [false, true] {
            let bytes = encode(&INTEGER, NAMES, big, extended);
            for end in 0..bytes.len() {
                assert!(Btf::parse(&bytes[..end]).is_err(), "accepted {end} bytes");
            }
        }
    }
}

#[test]
fn invalid_headers_layouts_and_strings() {
    let data = encode(&INTEGER, NAMES, false, true);
    for (at, value) in [
        (0, 0),
        (2, 2),
        (3, 1),
        (4, 28),
        (8, 4),
        (12, 255),
        (16, 12),
        (16, 97),
        (20, 0),
        (24, 0),
        (24, 17),
        (28, 79),
        (48 + 4, 7),
        (48 + 6, 1),
        (128, 1),
        (data.len() - 1, 1),
    ] {
        let mut changed = data.clone();
        changed[at] = value;
        assert!(Btf::parse(&changed).is_err(), "accepted change at {at}");
    }
    let mut data = data;
    data[8..12].fill(0xff);
    assert_eq!(Btf::parse(&data).unwrap_err(), Error::InvalidHeader);
    let mut trailing = simple(8);
    trailing.push(0);
    assert_eq!(Btf::parse(&trailing).unwrap_err(), Error::InvalidHeader);
    assert_eq!(Btf::parse(&section(&[])).unwrap_err(), Error::InvalidHeader);
}

#[test]
fn section_order_follows_offsets_without_gaps() {
    let mut data = encode(&INTEGER, NAMES, false, true);
    data[32..128].rotate_left(16);
    data[8..12].copy_from_slice(&80_u32.to_le_bytes());
    data[24..28].fill(0);
    assert_eq!(Btf::parse(&data).unwrap().type_count(), 1);
}

#[test]
fn malformed_records_report_source_id() {
    for record in [
        &[S, STRUCT][..],
        &[S, STRUCT | 0xff_ffff, 4],
        &[S, STRUCT | 1, 4, F, 1],
        &[S, STRUCT | 1, 4, F, 1, 33],
        &[S, FLAG | STRUCT | 1, 4, F, 1, (8 << 24) | 0x19],
        &[S, STRUCT | 1, 4, 99, 1, 0],
        &[99, STRUCT, 4],
        &[INT, 1 << 24, 4, 33],
        &[INT, 1 << 24, 4, 0x1000_0020],
        &[0, (2 << 24) | 1, 0],
        &[0, FLAG | (2 << 24), 0],
        &[0, (12 << 24) | 3, 1],
        &[E, ENUM | 1, 4, 999, 2],
    ] {
        assert_eq!(
            Btf::parse(&section(record)).unwrap_err(),
            Error::InvalidRecord(1)
        );
    }
    for kind in [0_u8, 20, 127] {
        let data = section(&[S, STRUCT, 0, 0, u32::from(kind) << 24, 0]);
        assert_eq!(
            Btf::parse(&data).unwrap_err(),
            Error::UnsupportedKind { id: 2, kind }
        );
    }
    for target in [0, 3, u32::MAX] {
        let data = section(&[S, STRUCT, 0, S, STRUCT | 1, 4, F, target, 0]);
        assert_eq!(
            Btf::parse(&data).unwrap_err(),
            Error::InvalidReference { id: 2, target }
        );
    }
}

#[test]
fn legal_pointers_do_not_promote_and_invalid_members_fail_locally() {
    let fields = [
        (vec![0, 2 << 24, 1], Error::Missing),
        (vec![0, 8 << 24, 2], Error::Cycle(2)),
        (
            vec![0, 10 << 24, 0],
            Error::InvalidReference { id: 2, target: 0 },
        ),
        (vec![0, UNION, 8], Error::InvalidRecord(1)),
    ];
    for (extra, error) in fields {
        let mut records = vec![S, STRUCT | 1, 4, 0, 2, 0];
        records.extend(extra);
        let data = section(&records);
        let btf = Btf::parse(&data).unwrap();
        assert_eq!(
            btf.unique_struct("S").unwrap().member("f").unwrap_err(),
            error
        );
    }
    for (width, bits) in [(33, 32), (4, 3)] {
        let data = section(&[
            S,
            FLAG | STRUCT | 1,
            8,
            F,
            2,
            width << 24,
            INT,
            1 << 24,
            4,
            bits,
        ]);
        let btf = Btf::parse(&data).unwrap();
        let s = btf.unique_struct("S").unwrap();
        assert_eq!(s.member("f").unwrap_err(), Error::InvalidRecord(1));
        assert_eq!(
            s.members().next().unwrap().unwrap_err(),
            Error::InvalidRecord(1)
        );
    }
}

#[test]
fn a_hit_does_not_hide_a_cycle_or_an_exhausted_budget() {
    let prefix = [S, STRUCT | 2, 4, F, 2, 0, 0, 3, 0, INT, 1 << 24, 4, 32];
    let check = |extra: &[u32], error| {
        let data = section(&[&prefix[..], extra].concat());
        let btf = Btf::parse(&data).unwrap();
        assert_eq!(
            btf.unique_struct("S").unwrap().member("f").unwrap_err(),
            error
        );
    };
    check(&[0, STRUCT | 1, 4, 0, 1, 0], Error::Cycle(1));
    let mut deep = vec![];
    for id in 3..36 {
        deep.extend([0, STRUCT | 1, 4, 0, id + 1, 0]);
    }
    deep.extend([0, STRUCT, 4]);
    check(&deep, Error::LimitExceeded);
    let mut diamond = vec![];
    for id in 3..23 {
        diamond.extend([0, UNION | 2, 4, 0, id + 1, 0, 0, id + 1, 0]);
    }
    diamond.extend([0, STRUCT, 4]);
    check(&diamond, Error::LimitExceeded);
}

#[test]
fn input_and_index_limits() {
    let too_large = vec![0; 32 * 1024 * 1024 + 1];
    assert_eq!(Btf::parse(&too_large).unwrap_err(), Error::LimitExceeded);
    let data = section(&[0, 2 << 24, 0].repeat(1 << 20));
    assert_eq!(Btf::parse(&data).unwrap_err(), Error::LimitExceeded);
}

#[test]
fn incomplete_types_are_not_embedded_objects() {
    for (kind, offset) in [(7, 0), (13, 0), (2, 32)] {
        let data = section(&[S, STRUCT | 1, 4, F, 2, offset, 0, kind << 24, 0]);
        let btf = Btf::parse(&data).unwrap();
        let s = btf.unique_struct("S").unwrap();
        assert_eq!(s.member("f").unwrap_err(), Error::InvalidRecord(1));
    }
}

#[test]
fn explicit_bitfield_requires_a_regular_value_width() {
    for (bytes, bits) in [(3, 24), (4, 16)] {
        let data = section(&[
            S,
            FLAG | STRUCT | 1,
            8,
            F,
            2,
            1 << 24,
            INT,
            1 << 24,
            bytes,
            bits,
        ]);
        let btf = Btf::parse(&data).unwrap();
        let field = btf.unique_struct("S").unwrap().member("f");
        if bits == 16 {
            assert_eq!(field.unwrap().bitfield_size(), Some(1));
        } else {
            assert_eq!(field.unwrap_err(), Error::InvalidRecord(1));
        }
    }
}

#[test]
fn member_positions_follow_declaration_order_and_unions_start_at_zero() {
    for members in [
        &[S, UNION | 1, 8, F, 2, 32][..],
        &[S, STRUCT | 2, 8, F, 2, 32, G, 2, 0],
    ] {
        let data = section(&[members, &INTEGER].concat());
        assert_eq!(Btf::parse(&data).unwrap_err(), Error::InvalidRecord(1));
    }
}

#[test]
fn check_nested_and_flexible_array_extents_without_following_pointers() {
    for (bytes, count, position, fits) in [
        (1, 2, 0, false),
        (16, 2, 0, true),
        (15, 2, 0, false),
        (4, 0, 32, true),
        (1, u32::MAX, 0, false),
    ] {
        #[rustfmt::skip]
        let data = section(&[
            S, STRUCT | 1, bytes, F, 2, position,
            0, 3 << 24, 0, 3, 5, count,
            0, 10 << 24, 4,
            0, 3 << 24, 0, 5, 5, 2,
            INT, 1 << 24, 4, 32,
        ]);
        let btf = Btf::parse(&data).unwrap();
        let result = btf.unique_struct("S").unwrap().member("f");
        if fits {
            assert_eq!(result.unwrap().byte_offset(), Ok(position / 8));
        } else {
            assert!(matches!(result, Err(Error::InvalidRecord(_))));
        }
    }
    let cycle = section(&[
        S,
        STRUCT | 1,
        8,
        F,
        2,
        0,
        0,
        3 << 24,
        0,
        2,
        3,
        1,
        INT,
        1 << 24,
        4,
        32,
    ]);
    let btf = Btf::parse(&cycle).unwrap();
    assert_eq!(
        btf.unique_struct("S").unwrap().member("f").unwrap_err(),
        Error::Cycle(2)
    );
}

/// An input with a record of kind 21, whose layout table ends with `later`.
fn with_later(record: &[u32], later: &[[u8; 4]]) -> Vec<u8> {
    let records = [&INTEGER, record, &[S, STRUCT | 1, 4, F, 1, 0]].concat();
    let mut data = encode(&records, NAMES, false, true);
    let table = 32 + records.len() * 4 + 80;
    data.splice(table..table, later.concat());
    let more = word(later.len()) * 4;
    for (at, before) in [(16, word(records.len()) * 4 + 80), (28, 80)] {
        data[at..at + 4].copy_from_slice(&(before + more).to_le_bytes());
    }
    data
}

#[test]
fn the_place_of_an_empty_layout_table_does_not_matter() {
    let plain = encode(&INTEGER, NAMES, false, false);
    for place in [0, 1, word(plain.len()), u32::MAX] {
        let mut data = plain.clone();
        data[4..8].copy_from_slice(&32u32.to_le_bytes());
        let table = [place.to_le_bytes(), [0; 4]].concat();
        data.splice(24..24, table);
        assert_eq!(Btf::parse(&data).unwrap().type_count(), 1, "{place}");
    }
}

#[test]
fn the_layout_table_carries_the_reader_over_later_kinds() {
    let record = [0, FLAG | (21 << 24) | 2, 77, 1, 0xffff_ffff, 3];
    let shapes = [[8, 8, 0, 0], [4, 4, 1, 0]];
    let data = with_later(&record, &shapes);
    let btf = Btf::parse(&data).unwrap();
    assert_eq!(btf.type_count(), 3);
    let other = btf.definition_by_id(2).unwrap();
    assert_eq!(other.kind(), Kind::Other(21));
    assert_eq!(
        other.ty().unwrap().size_bytes(),
        Err(Error::TypeMismatch(2))
    );
    let s = btf.unique_struct("S").unwrap();
    assert_eq!((s.id(), s.member("f").unwrap().byte_offset()), (3, Ok(0)));

    let error =
        |record: &[u32], shapes: &[[u8; 4]]| Btf::parse(&with_later(record, shapes)).unwrap_err();
    let unknown = Error::UnsupportedKind { id: 2, kind: 21 };
    assert_eq!(error(&record, &[]), unknown);
    assert_eq!(error(&record, &shapes[..1]), unknown);
    assert_eq!(error(&record, &[[0; 4]; 109]), Error::UnsupportedHeader);

    // The name must exist, and the next record starts at a whole word.
    let invalid = Error::InvalidRecord(2);
    assert_eq!(error(&[999, 21 << 24, 0, 0], &shapes), invalid);
    assert_eq!(error(&record, &[shapes[0], [3, 4, 0, 0]]), invalid);
    assert_eq!(error(&record, &[shapes[0], [255, 255, 0, 0]]), invalid);
    let last = [0, (21 << 24) | 0xff_ffff, 0];
    assert_eq!(error(&last, &shapes), invalid);
}
