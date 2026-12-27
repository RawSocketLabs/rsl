use btf::{Btf, Error, PointerSize};

use super::*;

const POINTER: u32 = 2 << 24;
const ARRAY: u32 = 3 << 24;
const CONST: u32 = 10 << 24;

#[test]
fn array_index_requires_a_regular_integer_on_each_edge() {
    for encoding in [3, (1 << 16) | 8] {
        // An array behind a pointer is inspected only on demand.
        #[rustfmt::skip]
        let bytes = section(&[
            S, STRUCT | 2, 16, F, 2, 0, G, 3, 64,
            0, POINTER, 3,
            0, ARRAY, 0, 4, 5, 1,
            INT, 1 << 24, 4, 32,
            INT, 1 << 24, 4, encoding,
        ]);
        let btf = Btf::parse(&bytes).unwrap();
        let s = btf.unique_struct("S").unwrap();
        let array = s.member("f").unwrap().ty().pointee().unwrap();
        assert_eq!(array.array().unwrap_err(), Error::InvalidRecord(3));
        assert_eq!(s.member("g").unwrap_err(), Error::InvalidRecord(3));
    }
}

#[test]
fn edges_preserve_the_definition_through_modifiers_in_both_orders() {
    // S.f is an array of two pointers to pointers to a distinct S.
    #[rustfmt::skip]
    let records = [
        S, STRUCT | 1, 16, F, 2, 0,
        0, CONST, 3,
        0, ARRAY, 0, 4, 9, 2,
        INT, 8 << 24, 5,
        0, POINTER, 6,
        0, POINTER, 7,
        0, CONST, 8,
        S, STRUCT | 1, 4, G, 9, 0,
        INT, 1 << 24, 4, 32,
    ];
    for big in [true, false] {
        let bytes = encode(&records, NAMES, big, false);
        let btf = Btf::parse(&bytes)
            .unwrap()
            .with_pointer_size(PointerSize::Bits64);
        assert_eq!(btf.pointer_size(), Some(PointerSize::Bits64));
        let parent = btf.structs_named("S").next().unwrap();
        let ty = parent.member("f").unwrap().ty();
        assert_eq!(ty.pointee().unwrap_err(), Error::TypeMismatch(3));
        let (slot, count) = ty.array().unwrap();
        assert_eq!(count, 2);
        assert!(!slot.is_integer::<u64>());
        let ptr = slot.pointee().unwrap();
        assert!(ptr.aggregate().is_none());
        let st = ptr.pointee().unwrap().aggregate().unwrap();
        assert_eq!(st.id(), 8);
        let number = st.member("g").unwrap().ty();
        assert!(number.is_integer::<u32>());
        assert!(!number.is_integer::<i32>());
        assert_eq!(number.array().unwrap_err(), Error::TypeMismatch(9));
    }
}

#[test]
fn void_is_a_pointer_target_only_and_bad_chains_fail_locally() {
    let invalid = section(&[S, STRUCT | 1, 8, F, 2, 0, 0, CONST, 3, 0, CONST, 0]);
    let source = Btf::parse(&invalid).unwrap();
    assert_eq!(
        source.unique_struct("S").unwrap().member("f").unwrap_err(),
        Error::InvalidReference { id: 3, target: 0 }
    );

    for target in [0, 3] {
        let data = section(&[S, STRUCT | 1, 8, F, 2, 0, 0, POINTER, target, 0, CONST, 0]);
        let btf = Btf::parse(&data).unwrap();
        let void = btf
            .unique_struct("S")
            .unwrap()
            .member("f")
            .unwrap()
            .ty()
            .pointee()
            .unwrap();
        assert!(void.is_void());
        assert!(void.aggregate().is_none());
        assert!(!void.is_integer::<u8>());
        assert_eq!(void.pointee().unwrap_err(), Error::TypeMismatch(0));
        assert_eq!(void.array().unwrap_err(), Error::TypeMismatch(0));
    }

    let data = section(&[S, STRUCT | 1, 8, F, 2, 0, 0, POINTER, 3, 0, CONST, 3]);
    let btf = Btf::parse(&data).unwrap();
    let ptr = btf.unique_struct("S").unwrap().member("f").unwrap().ty();
    assert_eq!(ptr.pointee().unwrap_err(), Error::Cycle(3));
}

#[test]
fn pointer_spans_fit_the_declaring_object_even_after_promotion() {
    // The outer struct has space, but the anonymous child's pointer
    // or array only fits a 32-bit target. A flexible array takes no space.
    for (ty, count, size) in [(3, 1, 4), (4, 2, 8), (4, 0, 0)] {
        #[rustfmt::skip]
        let data = section(&[
            S, STRUCT | 1, 32, 0, 2, 0,
            0, STRUCT | 1, size, F, ty, 0,
            0, POINTER, 1,
            0, ARRAY, 0, 3, 5, count,
            INT, 1 << 24, 4, 32,
        ]);
        let btf = Btf::parse(&data).unwrap();
        assert_eq!(btf.pointer_size(), None);
        assert!(btf.unique_struct("S").unwrap().member("f").is_ok());
        let narrow = btf.with_pointer_size(PointerSize::Bits32);
        assert!(narrow.unique_struct("S").unwrap().member("f").is_ok());
        let wide = narrow.with_pointer_size(PointerSize::Bits64);
        let field = wide.unique_struct("S").unwrap().member("f");
        if count == 0 {
            let (elem, len) = field.unwrap().ty().array().unwrap();
            assert_eq!(len, 0);
            assert_eq!(elem.pointee().unwrap().aggregate().unwrap().id(), 1);
        } else {
            assert_eq!(field.unwrap_err(), Error::InvalidRecord(2));
        }
    }
}
