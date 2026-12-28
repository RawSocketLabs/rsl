//! A second section that continues the IDs and strings of a first one.

use std::num::NonZeroU32;

use super::*;
use btf::{Btf, Error, PointerSize};

/// Names of the second section. The first byte belongs to a name, as in
/// the sections of Linux modules.
const OWN: &[u8] = b"M\0m\0";

fn base() -> Vec<u8> {
    let mut records = INTEGER.to_vec();
    records.extend([S, STRUCT | 1, 4, F, 1, 0]);
    section(&records)
}

/// `struct M { struct S f; int m; }`, where `S` is type 2 of the base.
fn module(big: bool) -> Vec<u8> {
    let first = word(NAMES.len());
    encode(
        &[first, STRUCT | 2, 8, F, 2, 0, first + 2, 1, 32],
        OWN,
        big,
        false,
    )
}

#[test]
fn a_module_names_and_embeds_types_of_its_base() {
    let (base, bytes) = (base(), module(false));
    let base = Btf::parse(&base)
        .unwrap()
        .with_pointer_size(PointerSize::Bits64);
    let btf = Btf::parse_split(&bytes, &base).unwrap();
    assert_eq!(btf.pointer_size(), Some(PointerSize::Bits64));
    assert_eq!(btf.type_count(), 1);
    assert!(btf.base().is_some());

    let own = btf.unique_struct("M").unwrap();
    assert_eq!((own.id(), own.name(), own.type_offset()), (3, &b"M"[..], 0));
    assert_eq!(own.member("m").unwrap().byte_offset(), Ok(4));
    let inner = own.member("f").unwrap().ty().aggregate().unwrap();
    assert_eq!((inner.id(), inner.name()), (2, &b"S"[..]));
    assert_eq!(inner.member("f").unwrap().byte_offset(), Ok(0));

    // Lookups by name stay in one section, IDs reach both.
    assert_eq!(btf.unique_struct("S").err(), Some(Error::Missing));
    assert_eq!(btf.aggregates().count(), 1);
    assert_eq!(btf.string_at(S), Some(&b"S"[..]));
    let end = word(NAMES.len() + OWN.len());
    assert_eq!(btf.string_at(end - 2), Some(&b"m"[..]));
    assert_eq!(btf.string_at(end), None);
}

#[test]
fn a_module_without_its_base_is_refused() {
    let (first, bytes) = (base(), module(false));
    assert!(Btf::parse(&bytes).is_err());
    let parsed = Btf::parse(&first).unwrap();
    let split = Btf::parse_split(&bytes, &parsed).unwrap();
    let nested = Btf::parse_split(&bytes, &split);
    assert_eq!(nested.err(), Some(Error::UnsupportedHeader));
    let other = module(true);
    let mixed = Btf::parse_split(&other, &parsed);
    assert_eq!(mixed.err(), Some(Error::UnsupportedHeader));

    // Type 4 is past the end of both sections together.
    let past = encode(&[0, STRUCT | 1, 4, F, 4, 0], OWN, false, false);
    assert_eq!(
        Btf::parse_split(&past, &parsed).err(),
        Some(Error::InvalidReference { id: 3, target: 4 })
    );
    let name = word(NAMES.len() + OWN.len());
    let past = encode(&[name, STRUCT, 0], OWN, false, false);
    assert_eq!(
        Btf::parse_split(&past, &parsed).err(),
        Some(Error::InvalidRecord(3))
    );
}

#[test]
fn an_object_number_is_kept_for_the_loader() {
    let bytes = base();
    let btf = Btf::parse(&bytes).unwrap();
    assert_eq!(btf.object_id(), None);
    let id = NonZeroU32::new(7).unwrap();
    assert_eq!(btf.with_object_id(id).object_id(), Some(id));
}
