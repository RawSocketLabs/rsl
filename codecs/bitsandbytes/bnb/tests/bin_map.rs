//! `map`/`try_map`: transform between the wire repr and the
//! field type. `map` is infallible; `try_map` is fallible — a conversion error
//! becomes `ErrorKind::Convert`. The matched inverse is `#[bw(map = …)]`.

mod macro_ {

    use bnb::{ErrorKind, bin, u4};

    /// Signed temperature represented by an unsigned word on the wire.
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    struct Celsius(i16);

    /// Packed reading with a signed temperature mapped from wire bits.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Reading {
        /// Four-bit tag preceding the unaligned temperature.
        tag: u4,

        /// Signed temperature preserving the bits of a 16-bit unsigned wire word at an unaligned
        /// offset.
        #[br(map = |raw: u16| Celsius(i16::from_ne_bytes(raw.to_ne_bytes())))]
        #[bw(map = |c: &Celsius| u16::from_ne_bytes(c.0.to_ne_bytes()))]
        temp: Celsius,
    }

    #[test]
    fn map_transforms_wire_and_back() {
        for t in [0i16, -5, 1000, i16::MIN, i16::MAX] {
            let r = Reading {
                tag: u4::new(0xA),
                temp: Celsius(t),
            };
            assert_eq!(Reading::decode_exact(&r.to_bytes().unwrap()).unwrap(), r);
        }
    }

    /// Quantity validated in the range zero through one hundred by a fallible function-path
    /// mapping.
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    struct Small(u8);

    fn to_small(raw: u8) -> Result<Small, String> {
        if raw <= 100 {
            Ok(Small(raw))
        } else {
            Err(format!("{raw} exceeds 100"))
        }
    }

    /// Frame whose value must pass the checked conversion.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Msg {
        /// Byte preceding the checked value.
        flag: u8,

        /// Value accepted when the wire byte is at most 100.
        #[br(try_map = to_small)]
        #[bw(map = |s: &Small| s.0)]
        value: Small,
    }

    #[test]
    fn try_map_ok_round_trips() {
        let m = Msg {
            flag: 1,
            value: Small(42),
        };
        assert_eq!(Msg::decode_exact(&m.to_bytes().unwrap()).unwrap(), m);
    }

    #[test]
    fn try_map_failure_is_a_convert_error() {
        // flag = 0x00, value wire byte = 200 (> 100) -> the converter errors.
        let err = Msg::decode_exact(&[0x00, 200]).unwrap_err();
        assert!(matches!(err.kind, ErrorKind::Convert(_)));
        assert_eq!(err.field, Some("value"));
        assert_eq!(
            err.at, 8,
            "the error points at the mapped value, not past it"
        );
    }
}
