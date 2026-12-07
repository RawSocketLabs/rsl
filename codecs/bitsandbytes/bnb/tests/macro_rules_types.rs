//! A type that reaches the macros through a `macro_rules!` `$t:ty` fragment arrives wrapped
//! in an invisible group. The macros read a field's type by its shape (a bare `bool`/`u8`,
//! a `Vec<_>`, an `Option<_>`, a `[u8; N]`), so they must look through that group.

mod macro_ {
    use bnb::{BitEnum, bin, bitfield, bitflags, u7};

    macro_rules! packed {
        ($name:ident, $flag:ty, $num:ty) => {
            /// Packed word composed from forwarded boolean and integer types.
            #[bitfield(u16)]
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            struct $name {
                /// Leading flag supplied as a type fragment.
                on: $flag,

                /// Byte supplied as a type fragment.
                value: $num,

                /// Seven trailing bits completing the word.
                rest: u7,
            }
        };
    }
    packed!(Packed, bool, u8);

    macro_rules! flag_set {
        ($name:ident, $flag:ty) => {
            /// Two flags whose boolean type arrives through a macro argument.
            #[bitflags(u8)]
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            struct $name {
                /// First bit in the generated flag mask.
                first: $flag,

                /// Second bit in the generated flag mask.
                second: $flag,
            }
        };
    }
    flag_set!(Flags, bool);

    macro_rules! code {
        ($name:ident, $width:ty) => {
            /// Open discriminant whose raw type is forwarded by the outer macro.
            #[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
            #[bit_enum($width)]
            enum $name {
                /// Named zero code.
                Zero,

                /// Named one code.
                One,

                /// Any remaining value of the supplied backing type.
                #[catch_all]
                Other($width),
            }
        };
    }
    code!(Code, u8);

    macro_rules! message {
        ($name:ident, $array:ty, $list:ty, $optional:ty) => {
            /// Message whose array, vector and optional payload types are forwarded.
            #[bin(big)]
            #[derive(Debug, PartialEq)]
            struct $name {
                /// Two-byte fixed prefix.
                head: $array,

                /// Number of following vector elements.
                n: u8,

                /// Counted bytes in a forwarded vector type.
                #[br(count = n)]
                items: $list,

                /// Byte present when the count exceeds one.
                #[br(if(n > 1))]
                extra: $optional,
            }
        };
    }
    message!(Message, [u8; 2], Vec<u8>, Option<u8>);

    /// Context-sized child produced for the macro-generated parent message.
    #[bin(big, ctx(n: u8))]
    #[derive(Debug, PartialEq)]
    struct Run {
        /// Exactly the number of bytes supplied by the parent context.
        #[br(count = n)]
        data: Vec<u8>,
    }

    macro_rules! parent {
        ($name:ident, $child:ty) => {
            /// Message forwarding a child type that requires a decoding context.
            #[bin(big)]
            #[derive(Debug, PartialEq)]
            struct $name {
                /// Byte width passed to each child.
                n: u8,

                /// One child decoded with the shared width.
                #[br(ctx { n })]
                one: $child,

                /// Two more children using that same width.
                #[br(count = 2, ctx { n })]
                many: Vec<$child>,
            }
        };
    }
    parent!(Parent, Run);

    #[test]
    fn a_ctx_child_names_its_context_struct_through_a_type_fragment() {
        let bytes = [1, 9, 8, 7];
        let parent = Parent::decode_exact(&bytes).unwrap();
        let run = |byte| Run { data: vec![byte] };
        assert_eq!(
            parent,
            Parent {
                n: 1,
                one: run(9),
                many: vec![run(8), run(7)],
            }
        );
        assert_eq!(parent.to_bytes().unwrap(), bytes);
    }

    #[test]
    fn a_bitfield_recognises_primitives_passed_as_type_fragments() {
        let packed = Packed::new().with_on(true).with_value(0xAB);
        assert!(packed.on());
        assert_eq!(packed.value(), 0xAB);
        // on(1) | value(1010_1011) | rest(000_0000), msb-first.
        assert_eq!(packed.to_raw(), 0xD580);
    }

    #[test]
    fn bitflags_and_bit_enum_recognise_type_fragments() {
        assert_eq!((Flags::FIRST | Flags::SECOND).bits(), 0b11);
        // A primitive width gets the `From` conversions.
        assert_eq!(Code::from(1u8), Code::One);
        assert_eq!(u8::from(Code::Other(9)), 9);
    }

    #[test]
    fn a_message_recognises_field_shapes_passed_as_type_fragments() {
        let bytes = [0xAA, 0xBB, 2, 1, 2, 9];
        let message = Message::decode_exact(&bytes).unwrap();
        assert_eq!(
            message,
            Message {
                head: [0xAA, 0xBB],
                n: 2,
                items: vec![1, 2],
                extra: Some(9),
            }
        );
        assert_eq!(message.to_bytes().unwrap(), bytes);
    }
}
