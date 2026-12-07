//! `#[bin]` foundation: one attribute macro folds the
//! codec and the required-by-default builder (generated directly, not by lowering
//! to the derives). Field directives (`#[br]`/`#[bw]`) are covered by the other
//! `bin_*.rs` files.

mod macro_ {

    use bnb::{BuilderError, bin, u4, u12};

    /// Bit-packed frame with a defaultable flag field.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    struct Frame {
        /// Leading version nibble.
        version: u4,

        /// Flag nibble defaulted by the generated builder.
        #[builder(default)]
        flags: u4,

        /// Twelve-bit payload length.
        payload_len: u12,
    }

    #[test]
    fn folds_codec_and_builder() {
        let f = Frame::builder()
            .version(u4::new(4))
            .payload_len(u12::new(100))
            .build()
            .unwrap();
        assert_eq!(f.flags, u4::new(0), "builder default");

        let bytes = f.to_bytes().unwrap();
        assert_eq!(Frame::decode_exact(&bytes).unwrap(), f);
    }

    #[test]
    fn enforces_required_fields() {
        let err = Frame::builder().version(u4::new(4)).build().unwrap_err();
        assert_eq!(err, BuilderError::MissingField("payload_len"));
    }

    /// Two fields packed least-significant bit first.
    #[bin(bits = lsb)]
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    struct LsbWord {
        /// First four bits in LSB-first order.
        a: u4,

        /// Following twelve bits.
        b: u12,
    }

    #[test]
    fn bit_order_option_lowers() {
        let v = LsbWord {
            a: u4::new(0xA),
            b: u12::new(0),
        };
        // LSB-first packs the first field into the low bits.
        assert_eq!(v.to_bytes().unwrap()[0] & 0x0F, 0xA);
    }

    /// Decode-only version of a packed sixteen-bit frame.
    #[bin(read_only)]
    #[derive(Debug, PartialEq, Eq)]
    struct ReadOnly {
        /// Leading nibble of the decoded message.
        a: u4,

        /// Remaining twelve bits of the decoded message.
        b: u12,
    }

    #[test]
    fn read_only_decodes_only() {
        let r = ReadOnly::peek(&[0xAB, 0xCD]).unwrap();
        assert_eq!(
            r,
            ReadOnly {
                a: u4::new(0xA),
                b: u12::new(0xBCD)
            }
        );
        // No `to_bytes`/builder is generated for a read_only type (enforced at compile
        // time — only Decode is derived).
    }

    /// Single-case union accepting `no_builder` as a no-op, so wrapper macros may apply the
    /// option uniformly.
    #[bin(big, no_builder)]
    #[derive(Debug, PartialEq, Eq)]
    enum NoBuilderEnum {
        /// Single byte following discriminator 1.
        #[bin(magic = 1u8)]
        Only(u8),
    }

    /// Wire representation of the no-builder mapped value.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq)]
    struct NoBuilderWire {
        /// Integer transferred by the mapping closures.
        a: u16,
    }

    /// Logical value converted through the sixteen-bit wire representation.
    #[bin(
        no_builder,
        map = |w: NoBuilderWire| NoBuilderMapped(w.a),
        bw_map = |m: &NoBuilderMapped| NoBuilderWire { a: m.0 }
    )]
    #[derive(Debug, PartialEq, Eq)]
    struct NoBuilderMapped(u16);

    /// Unsigned LEB128 integer with no generated builder.
    #[bin(no_builder, codec = bnb::codecs::leb128)]
    #[derive(Debug, PartialEq, Eq)]
    struct NoBuilderCodec(u64);

    #[test]
    fn no_builder_is_a_no_op_on_items_without_a_builder() {
        let only = NoBuilderEnum::Only(2);
        assert_eq!(only.to_bytes().unwrap(), [1, 2]);
        assert_eq!(NoBuilderEnum::decode_exact(&[1, 2]).unwrap(), only);

        let mapped = NoBuilderMapped(5);
        assert_eq!(mapped.to_bytes().unwrap(), [0, 5]);
        assert_eq!(NoBuilderMapped::decode_exact(&[0, 5]).unwrap(), mapped);

        let codec = NoBuilderCodec(128);
        assert_eq!(codec.to_bytes().unwrap(), [0x80, 1]);
        assert_eq!(NoBuilderCodec::decode_exact(&[0x80, 1]).unwrap(), codec);
    }

    /// Message using `r` and `w` as ordinary field names. Count expressions must still resolve
    /// those names after the codec introduces its reader and writer.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq)]
    struct Rw {
        /// Byte count referenced by the tail directive.
        r: u8,

        /// Second stored byte before the tail.
        w: u8,

        /// Bytes read according to the first field.
        #[br(count = r as usize)]
        tail: Vec<u8>,
    }

    #[test]
    fn fields_named_r_and_w_roundtrip() {
        let v = Rw::builder().r(3).w(7).tail(vec![1, 2, 3]).build().unwrap();
        let bytes = v.to_bytes().unwrap();
        assert_eq!(bytes, vec![3, 7, 1, 2, 3]);
        assert_eq!(Rw::decode_exact(&bytes).unwrap(), v);
    }
}
