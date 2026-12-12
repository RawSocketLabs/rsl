//! `ctx` ("Layer 1"): thread context from a parent into a
//! child's parse/serialize. A `#[bin(ctx(...))]` type gets `decode_with`
//! and a generated `…Ctx` struct. Only writes that use context require
//! `encode_with`. Decode-only context keeps a plain `BitEncode` impl. A
//! `#[br(ctx { … })]` field passes the context in.

mod macro_ {

    use bnb::{ErrorKind, bin, u4};

    /// The parent supplies only a read-side count, named like a sink method.
    #[bin(big, ctx(bit_pos: u8))]
    struct Header {
        /// Bytes preceding the framed payload.
        #[br(count = bit_pos)]
        head: Vec<u8>,

        /// The generated length calculation asks the sink for its position.
        #[brw(count_prefix = u8)]
        data: Vec<u8>,
    }

    /// A selector that shares a name with the generated list writer.
    #[bin(big, ctx(write_list: u8), tag = write_list)]
    enum Message {
        /// A byte-framed list.
        #[bin(tag = 1)]
        Body {
            /// Bytes following the length.
            #[brw(size_prefix = u8)]
            data: Vec<u8>,
        },
    }

    #[test]
    fn generated_helpers_do_not_turn_decode_context_into_encode_context() {
        let header = Header::decode_with_exact(&[7, 1, 4], HeaderCtx::new(1)).unwrap();
        assert_eq!(header.to_bytes().unwrap(), [7, 1, 4]);
        let msg = Message::decode_with_exact(&[1, 4], MessageCtx::new(1)).unwrap();
        assert_eq!(msg.to_bytes().unwrap(), [1, 4]);
    }

    /// Child payload whose parent supplies its byte count.
    #[bin(ctx(n: u8))]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Value {
        /// Four flag bits preceding the byte sequence.
        flag: u4,

        /// Data selected by the length in the parent context.
        #[br(count = n)]
        data: Vec<u8>,
    }

    /// Frame forwarding its decoded length to a nested value.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Tlv {
        /// Byte count forwarded to the child.
        n: u8,

        /// Nested payload receiving its length from the stored parent field, including during
        /// encoding.
        #[br(ctx { n })]
        value: Value,
    }

    #[test]
    fn ctx_threads_a_field_into_a_child() {
        let t = Tlv {
            n: 3,
            value: Value {
                flag: u4::new(0x5),
                data: vec![0x11, 0x22, 0x33],
            },
        };
        let bytes = t.to_bytes().unwrap();
        assert_eq!(Tlv::decode_exact(&bytes).unwrap(), t);
    }

    #[test]
    fn decode_with_exact_rejects_a_trailing_byte() {
        // `Value` with n = 1 is 4 + 8 bits: two bytes, the low nibble of the second unused.
        let ctx = ValueCtx { n: 1 };
        let v = Value::decode_with_exact(&[0x51, 0x10], ctx.clone()).unwrap();
        assert_eq!(v.data, [0x11]);
        assert_eq!(
            Value::decode_with_exact(&[0x51, 0x10, 0xFF], ctx)
                .unwrap_err()
                .kind,
            ErrorKind::TrailingBytes { remaining: 1 }
        );
    }

    /// Sequence element whose byte count comes from the version context shared by the parent’s
    /// collection.
    #[bin(ctx(version: u8))]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Item {
        /// Four-bit element discriminator.
        kind: u4,

        /// Element bytes whose count is taken from the version context.
        #[br(count = version)]
        data: Vec<u8>,
    }

    /// Counted sequence whose elements share the container version.
    #[bin(ctx(version: u8))]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Container {
        /// Four-bit prefix before the element count.
        flags: u4,

        /// Number of elements in the sequence.
        n: u16,

        /// Elements sharing the parent’s external version parameter. Encoding forwards the
        /// parameter directly.
        #[br(count = n, ctx { version })]
        items: Vec<Item>,
    }

    #[test]
    fn ctx_threads_into_a_count_loop() {
        let c = Container {
            flags: u4::new(0xF),
            n: 2,
            items: vec![
                Item {
                    kind: u4::new(1),
                    data: vec![0xA, 0xB],
                },
                Item {
                    kind: u4::new(2),
                    data: vec![0xC, 0xD],
                },
            ],
        };
        let ctx = ContainerCtx { version: 2 };
        let bytes = c.to_bytes_with(ctx.clone()).unwrap();
        assert_eq!(Container::decode_with_exact(&bytes, ctx).unwrap(), c);
    }
}
