use btf::{Btf, EnumValue, Error, IntegerEncoding, Kind};

use super::*;

#[test]
fn declarations_and_resolved_layouts_have_distinct_ids_and_names() {
    #[rustfmt::skip]
    let records = [
        S, 8 << 24, 2,
        0, 10 << 24, 3,
        0, STRUCT | 1, 4, F, 4, 0,
        INT, 1 << 24, 4, (1 << 24) | (2 << 16) | 6,
        E, ENUM64 | FLAG | 1, 8, V, u32::MAX, u32::MAX,
        S, 7 << 24, 0,
        S, (7 << 24) | FLAG, 0,
        G, 8 << 24, 0,
    ];
    for big in [true, false] {
        let bytes = encode(&records, NAMES, big, true);
        let btf = Btf::parse(&bytes).unwrap();
        assert_eq!(btf.is_little_endian(), !big);
        assert_eq!(
            btf.definitions()
                .map(btf::Definition::kind)
                .collect::<Vec<_>>(),
            [
                Kind::Typedef,
                Kind::Const,
                Kind::Struct,
                Kind::Integer,
                Kind::Enum,
                Kind::ForwardStruct,
                Kind::ForwardUnion,
                Kind::Typedef,
            ]
        );
        let alias = btf.definition_by_id(1).unwrap();
        assert_eq!((alias.id(), alias.name_offset()), (1, S));
        let ty = alias.ty().unwrap();
        assert_eq!((ty.id(), ty.definition().unwrap().name_offset()), (3, 0));
        assert_eq!(ty.kind(), Kind::Struct);
        assert_eq!(ty.integer_encoding(), None);
        assert!(ty.enumeration().is_none() && ty.prototype().is_none());
        let integer = btf.type_by_id(4).unwrap();
        assert_eq!(
            integer.integer_encoding(),
            Some(IntegerEncoding {
                signed: true,
                offset: 2,
                bits: 6
            })
        );
        let variant = btf
            .type_by_id(5)
            .unwrap()
            .enumeration()
            .unwrap()
            .values()
            .next()
            .unwrap();
        assert_eq!(
            (variant.name_offset(), variant.value()),
            (V, EnumValue::Signed(-1))
        );
        for id in [0, 8] {
            let void = btf.type_by_id(id).unwrap();
            assert_eq!(void.kind(), Kind::Void);
            assert!(void.definition().is_none());
        }
        assert_eq!(btf.definition_by_id(0).unwrap_err(), Error::Missing);
        for id in [9, u32::MAX] {
            assert_eq!(btf.definition_by_id(id).unwrap_err(), Error::Missing);
            assert_eq!(btf.type_by_id(id).unwrap_err(), Error::Missing);
        }
    }
}

#[test]
fn each_prototype_exposes_only_its_parameters() {
    #[rustfmt::skip]
    let raw = section(&[
        INT, 1 << 24, 4, 32,
        0, 13 << 24, 0,
        0, (13 << 24) | 2, 1, G, 1, 0, 0,
        0, 2 << 24, 3,
    ]);
    let btf = Btf::parse(&raw).unwrap();
    let empty = btf.type_by_id(2).unwrap().prototype().unwrap();
    assert_eq!((empty.return_id(), empty.parameters().len()), (0, 0));
    let pointer = btf.type_by_id(4).unwrap();
    let proto = pointer.pointee().unwrap().prototype().unwrap();
    assert_eq!(proto.return_id(), 1);
    assert_eq!(proto.parameters().len(), 2);
    assert!(proto.parameters().eq(btf.parameters()));
    let last = proto.parameters().last().unwrap();
    assert_eq!((last.type_id, last.name_offset), (0, 0));
}

#[test]
fn a_function_exposes_its_signature() {
    #[rustfmt::skip]
    let raw = section(&[
        INT, 1 << 24, 4, 32,
        0, (13 << 24) | 1, 1, G, 1,
        S, 12 << 24, 2,
        S, 12 << 24, 1,
    ]);
    let btf = Btf::parse(&raw).unwrap();
    let signature = |id| btf.definition_by_id(id).unwrap().signature();
    let found = signature(3).unwrap();
    assert_eq!((found.return_id(), found.parameters().len()), (1, 1));

    // A prototype is no function, and a broken function has no prototype.
    assert!([1, 2, 4].iter().all(|&id| signature(id).is_none()));
}

#[test]
fn type_resolution_rejects_a_cycle_but_inspection_can_still_name_it() {
    let raw = section(&[S, 8 << 24, 2, 0, 18 << 24, 1]);
    let btf = Btf::parse(&raw).unwrap();
    let d = btf.definition_by_id(1).unwrap();
    assert_eq!(btf.identifier_at(d.name_offset()), Ok(&b"S"[..]));
    assert_eq!(d.ty().unwrap_err(), Error::Cycle(1));
    assert_eq!(btf.type_by_id(2).unwrap_err(), Error::Cycle(2));
}
