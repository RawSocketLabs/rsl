//! Hand-encoded BTF v1 records. The IDs in each fixture follow declaration order.

use super::*;
use btf::{Btf, Error, PointerSize};

const PTR: u32 = 2 << 24;
const ARRAY: u32 = 3 << 24;
const TYPEDEF: u32 = 8 << 24;
const FUNC: u32 = 12 << 24;
const PROTO: u32 = 13 << 24;
const VAR: u32 = 14 << 24;
const DATASEC: u32 = 15 << 24;

#[test]
fn data_records_expose_table_relative_locations_in_file_order() {
    let raw = section(&[
        S,
        DATASEC,
        0,
        F,
        VAR,
        4,
        1,
        G,
        DATASEC | 1,
        4,
        2,
        0,
        4,
        S,
        STRUCT,
        4,
    ]);
    let btf = Btf::parse(&raw).unwrap();
    assert_eq!(btf.string_at(0), Some(&b""[..]));
    assert_eq!(btf.string_at(INT + 1), Some(&b"nt"[..]));
    assert_eq!(btf.string_at(word(NAMES.len())), None);
    assert_eq!(btf.string_at(u32::MAX), None);
    let sections = btf
        .data_sections()
        .map(|s| {
            (
                btf.identifier_at(s.name_offset()).unwrap(),
                s.type_offset(),
                s.variables().len(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(sections, [(&b"S"[..], 0, 0), (&b"g"[..], 28, 1)]);
}

#[test]
fn aggregate_names_are_separate_from_their_type_table_locations() {
    let records = [INT, 1 << 24, 4, 32, S, STRUCT | 1, 4, F, 1, 0, 0, UNION, 0];
    for big in [false, true] {
        let raw = encode(&records, NAMES, big, true);
        let btf = Btf::parse(&raw).unwrap();
        let mut definitions = btf.aggregates();
        let named = definitions.next().unwrap();
        assert_eq!((named.name_offset(), named.type_offset()), (S, 16));
        assert_eq!(btf.identifier_at(named.name_offset()), Ok(named.name()));
        let anonymous = definitions.next().unwrap();
        assert_eq!((anonymous.name_offset(), anonymous.type_offset()), (0, 40));
        assert_eq!(anonymous.name(), b"");
    }
}

#[test]
fn kind_and_identity_survive_name_collisions_and_forward_references() {
    #[rustfmt::skip]
    let records = [
        F, FUNC | 1, 2,
        0, PROTO, 0,
        F, TYPEDEF, 4,
        0, PTR, 2,
        F, STRUCT, 0,
        G, FUNC, 2,
        G, FUNC, 2,
        F, FUNC | 2, 2,
        S, FUNC | 2, 2,
    ];
    for big in [false, true] {
        let raw = encode(&records, NAMES, big, false);
        let btf = Btf::parse(&raw).unwrap();
        assert_eq!(btf.function_id("f"), Ok(1));
        assert_eq!(btf.function_id("S"), Err(Error::Missing));
        assert_eq!(btf.typedef_id("f"), Ok(3));
        assert_eq!(btf.function_id("g"), Err(Error::Ambiguous));
        assert_eq!(btf.typedef_id("g"), Err(Error::Missing));
        assert_eq!(btf.function_id("f\0tail"), Err(Error::Missing));
        assert_eq!(btf.function_id(&"x".repeat(513)), Err(Error::LimitExceeded));
    }
    let raw = section(&[F, FUNC, 2, S, STRUCT, 0]);
    assert_eq!(
        Btf::parse(&raw).unwrap().function_id("f"),
        Err(Error::InvalidRecord(1))
    );
}

#[test]
fn variables_preserve_unrelocated_sizes_and_the_exact_anonymous_type() {
    #[rustfmt::skip]
    let records = [
        S, DATASEC | 2, 0, 2, 0, 8, 3, 0, 4,
        F, VAR, 4, 1,
        G, VAR, 6, 0,
        S, TYPEDEF, 5,
        0, STRUCT | 1, 8, G, 7, 0,
        INT, 1 << 24, 4, 32,
        0, PTR, 8,
        0, ARRAY, 0, 6, 6, 27,
    ];
    for big in [false, true] {
        let raw = encode(&records, NAMES, big, true);
        let btf = Btf::parse(&raw)
            .unwrap()
            .with_pointer_size(PointerSize::Bits64);
        let mut vars = btf.variables_in("S").unwrap();
        assert_eq!(vars.len(), 2);
        let f = vars.next().unwrap().unwrap();
        assert_eq!((f.name_offset, f.offset, f.size), (F, 0, 8));
        assert_eq!(f.ty.id(), 5);
        let member = f.ty.aggregate().unwrap().member("g").unwrap();
        let array = member.ty().pointee().unwrap();
        assert_eq!(array.array().unwrap().1, 27);
        assert_eq!(array.size_bytes(), Ok(108));
        let g = vars.next().unwrap().unwrap();
        assert_eq!((g.name_offset, g.offset, g.size), (G, 0, 4));
        assert!(g.ty.is_integer::<u32>());
        assert!(matches!(btf.variables_in("f"), Err(Error::Missing)));
    }
}

#[test]
fn variable_iteration_never_requires_an_unbounded_name_lookup() {
    let mut names = NAMES.to_vec();
    let long = word(names.len());
    names.extend([b'X'; 513]);
    names.push(0);
    #[rustfmt::skip]
    let bytes = encode(&[
        S, DATASEC | 2, 8, 2, 0, 4, 2, 4, 4,
        long, VAR, 3, 1,
        INT, 1 << 24, 4, 32,
    ], &names, false, false);
    let btf = Btf::parse(&bytes).unwrap();
    for var in btf.variables_in("S").unwrap() {
        let var = var.unwrap();
        assert_eq!(var.ty.size_bytes(), Ok(4));
        assert_eq!(
            btf.identifier_at(var.name_offset),
            Err(Error::LimitExceeded)
        );
    }
    assert_eq!(btf.identifier_at(0), Err(Error::Missing));
    assert_eq!(btf.identifier_at(u32::MAX), Err(Error::Missing));
    assert_eq!(btf.identifier_at(long + 1).unwrap().len(), 512);
    assert_eq!(btf.string_at(long).unwrap().len(), 513);
}

#[test]
fn a_bad_declaration_does_not_hide_an_independent_one() {
    #[rustfmt::skip]
    let raw = section(&[
        S, DATASEC | 3, 24, 2, 0, 8, 3, 8, 8, 4, 16, 8,
        F, STRUCT, 8,
        F, VAR, 5, 1,
        G, VAR, 2, 1,
        INT, TYPEDEF, 5,
    ]);
    let btf = Btf::parse(&raw).unwrap();
    let mut vars = btf.variables_in("S").unwrap();
    assert_eq!(vars.next().unwrap().unwrap_err(), Error::TypeMismatch(2));
    assert_eq!(vars.next().unwrap().unwrap_err(), Error::Cycle(5));
    let ok = vars.next().unwrap().unwrap();
    assert_eq!((ok.ty.size_bytes(), ok.offset), (Ok(8), 16));

    let bytes = section(&[S, DATASEC, 0, S, DATASEC, 0]);
    assert!(matches!(
        Btf::parse(&bytes).unwrap().variables_in("S"),
        Err(Error::Ambiguous)
    ));
}

#[test]
fn exact_pointer_sizes_require_an_abi_even_inside_arrays() {
    #[rustfmt::skip]
    let bytes = section(&[
        S, STRUCT | 1, 16, F, 2, 0,
        0, ARRAY, 0, 3, 4, 2,
        0, PTR, 0,
        INT, 1 << 24, 4, 32,
    ]);
    for width in [None, Some(PointerSize::Bits32), Some(PointerSize::Bits64)] {
        let mut btf = Btf::parse(&bytes).unwrap();
        if let Some(width) = width {
            btf = btf.with_pointer_size(width);
        }
        let array = btf.unique_struct("S").unwrap().member("f").unwrap().ty();
        let pointer = array.array().unwrap().0;
        let expected = match width {
            None => Err(Error::UnknownPointerSize),
            Some(PointerSize::Bits32) => Ok(4),
            Some(PointerSize::Bits64) => Ok(8),
        };
        assert_eq!(pointer.size_bytes(), expected);
        assert_eq!(array.size_bytes(), expected.map(|n| n * 2));
        assert_eq!(
            pointer.pointee().unwrap().size_bytes(),
            Err(Error::TypeMismatch(0))
        );
    }
}

#[test]
fn function_parameters_keep_unnamed_arguments_and_the_variadic_marker() {
    #[rustfmt::skip]
    let records = [
        F, FUNC, 2,
        0, PROTO | 3, 0, 0, 3, G, 3, 0, 0,
        0, PTR, 0,
        0, PROTO | 1, 0, 0, 3,
    ];
    for big in [false, true] {
        let raw = encode(&records, NAMES, big, false);
        let btf = Btf::parse(&raw).unwrap();
        let params = btf
            .parameters()
            .map(|p| {
                (
                    p.prototype,
                    p.index,
                    p.type_offset,
                    p.name_offset,
                    p.type_id,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            params,
            [
                (2, 0, 24, 0, 3),
                (2, 1, 32, G, 3),
                (2, 2, 40, 0, 0),
                (4, 0, 72, 0, 3)
            ]
        );
    }
}

#[test]
fn function_ids_matches_single_lookups_and_preserves_errors() {
    #[rustfmt::skip]
    let raw = section(&[
        F, FUNC, 5,
        G, FUNC, 5,
        S, FUNC | 2, 5, // extern, excluded
        INT, FUNC, 6,   // non-prototype target
        0, PROTO, 0,
        INT, 1 << 24, 4, 32,
    ]);
    let btf = Btf::parse(&raw).unwrap();
    assert_eq!(btf.function_ids(&[]).unwrap(), Vec::<u32>::new());
    assert_eq!(btf.function_ids(&["f"]).unwrap(), vec![1]);
    assert_eq!(btf.function_ids(&["g", "f", "g"]).unwrap(), vec![2, 1, 2]);
    assert_eq!(btf.function_ids(&["f", "S"]), Err(Error::Missing));
    assert_eq!(
        btf.function_ids(&["f", "int"]),
        Err(Error::InvalidRecord(4))
    );
    assert_eq!(btf.function_ids(&["f", ""]), Err(Error::Missing));

    let dup = section(&[F, FUNC, 3, F, FUNC, 3, 0, PROTO, 0]);
    let dup = Btf::parse(&dup).unwrap();
    assert_eq!(dup.function_ids(&["f", "f"]), Err(Error::Ambiguous));
}
