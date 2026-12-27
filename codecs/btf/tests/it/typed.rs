use btf::{Btf, Error, Field};

use super::*;

#[test]
fn a_plan_outlives_both_inputs_and_preserves_each_byte_order() {
    fn resolve(big: bool) -> Field<i32> {
        // Named embedding, anonymous promotion, typedef and const. The leaf
        // starts at an odd byte and the object has trailing padding.
        #[rustfmt::skip]
        let records = [
            S, STRUCT | 1, 16, F, 2, 8,
            0, STRUCT | 1, 12, 0, 3, 16,
            0, UNION | 1, 8, G, 4, 0,
            INT, 8 << 24, 5,
            0, 10 << 24, 6,
            INT, 1 << 24, 4, (1 << 24) | 32,
        ];
        let bytes = encode(&records, NAMES, big, true);
        let btf = Btf::parse(&bytes).unwrap();
        let parent = btf.unique_struct("S").unwrap().member("f").unwrap();
        let field = parent.member("g").unwrap();
        assert_eq!(field.integer::<u32>(), Err(Error::TypeMismatch(6)));
        field.integer().unwrap()
    }
    let big = resolve(true);
    let little = resolve(false);
    let sample = [0, 1, 2, 0xff, 0xff, 0xff, 0xfe];
    for len in 0..sample.len() {
        assert_eq!(big.read(&sample[..len]), Err(Error::ShortSample(3)));
    }
    assert_eq!(big.read(&sample), Ok(-2));
    assert_eq!(little.read(&sample), Ok(-16_777_217));
    assert_eq!(big.read(&[0; 16]), Ok(0));
}

#[test]
fn integer_storage_and_value_must_both_match() {
    // A width-zero member with the kind flag set may point to an integer
    // with 32 value bits in 8 storage bytes. Neither u32 nor u64 fits.
    for (storage, encoding) in [(8, 32), (4, (2 << 24) | 32), (4, (4 << 24) | 32)] {
        #[rustfmt::skip]
        let bytes = section(&[
            S, STRUCT | FLAG | 1, 8, F, 2, 0,
            INT, 1 << 24, storage, encoding,
        ]);
        let btf = Btf::parse(&bytes).unwrap();
        let field = btf.unique_struct("S").unwrap().member("f").unwrap();
        assert_eq!(field.byte_offset(), Ok(0));
        assert_eq!(field.integer::<u32>(), Err(Error::TypeMismatch(2)));
        assert_eq!(field.integer::<u64>(), Err(Error::TypeMismatch(2)));
    }
}

#[test]
fn same_offset_can_change_from_short_to_enum() {
    // tty_driver.type at byte 56 on 5.11 arm64 and 7.3.8 x86-64.
    #[rustfmt::skip]
    let legacy = section(&[
        S, STRUCT | 1, 64, F, 2, 448,
        INT, 1 << 24, 2, (1 << 24) | 16,
    ]);
    let old = Btf::parse(&legacy).unwrap();
    let short = old.unique_struct("S").unwrap().member("f").unwrap();
    assert_eq!(short.integer::<i16>().unwrap().byte_offset(), 56);
    assert_eq!(short.enum_repr::<i16>(), Err(Error::TypeMismatch(2)));

    #[rustfmt::skip]
    let current = section(&[
        S, STRUCT | 1, 64, F, 2, 448,
        0, 10 << 24, 3,
        E, ENUM | 1, 4, V, 7,
    ]);
    let new = Btf::parse(&current).unwrap();
    let field = new.unique_struct("S").unwrap().member("f").unwrap();
    assert_eq!(field.integer::<i16>(), Err(Error::TypeMismatch(3)));
    assert_eq!(field.integer::<u32>(), Err(Error::TypeMismatch(3)));
    assert_eq!(field.enum_repr::<u16>(), Err(Error::TypeMismatch(3)));
    assert_eq!(field.enum_repr::<i32>(), Err(Error::TypeMismatch(3)));
    let mut sample = [0; 60];
    sample[59] = 1;
    assert_eq!(field.enum_repr::<u32>().unwrap().read(&sample), Ok(1 << 24));
}

#[test]
fn enum_storage_is_independent_of_constant_width() {
    #[rustfmt::skip]
    let records = [
        S, STRUCT | FLAG | 2, 8, F, 2, 8, G, 2, (8 << 24) | 0x18,
        E, ENUM64 | FLAG | 1, 2, V, u32::MAX, u32::MAX,
    ];
    let bytes = encode(&records, NAMES, true, false);
    let btf = Btf::parse(&bytes).unwrap();
    let s = btf.unique_struct("S").unwrap();
    let field = s.member("f").unwrap();
    assert_eq!(field.enum_repr::<i64>(), Err(Error::TypeMismatch(2)));
    let signed = field.enum_repr::<i16>().unwrap();
    assert_eq!(signed.read(&[0, 0xff, 0xfe]), Ok(-2));
    assert_eq!(
        s.member("g").unwrap().enum_repr::<i16>(),
        Err(Error::Bitfield)
    );
}

#[test]
fn every_width_requires_the_right_sign_and_number_of_bytes() {
    macro_rules! check {
        ($unsigned:ty, $signed:ty, $bytes:literal) => {
            for sign in [0, 1] {
                let encoding = (sign << 24) | ($bytes * 8);
                let bytes = section(&[S, STRUCT | 1, 16, F, 2, 0, INT, 1 << 24, $bytes, encoding]);
                let btf = Btf::parse(&bytes).unwrap();
                let field = btf.unique_struct("S").unwrap().member("f").unwrap();
                let sample = [0xff; $bytes];
                if sign == 0 {
                    assert_eq!(field.integer::<$signed>(), Err(Error::TypeMismatch(2)));
                    let value = field.integer::<$unsigned>().unwrap();
                    assert_eq!(value.read(&sample), Ok(<$unsigned>::MAX));
                    assert_eq!(value.read(&sample[1..]), Err(Error::ShortSample(0)));
                } else {
                    assert_eq!(field.integer::<$unsigned>(), Err(Error::TypeMismatch(2)));
                    assert_eq!(field.integer::<$signed>().unwrap().read(&sample), Ok(-1));
                }
                assert_eq!(field.integer::<u32>().is_ok(), sign == 0 && $bytes == 4);
            }
        };
    }
    check!(u8, i8, 1);
    check!(u16, i16, 2);
    check!(u32, i32, 4);
    check!(u64, i64, 8);
    check!(u128, i128, 16);
}
