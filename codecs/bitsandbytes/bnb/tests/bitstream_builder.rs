//! Builder composition: a codec struct derives
//! `BitsBuilder` alongside `BitDecode`/`BitEncode` — required-by-default
//! construction that round-trips through the codec. (`#[bin]` folds the builder in;
//! with the bare derives it composes as a separate derive.)

mod macro_ {

    use bnb::{BitDecode, BitEncode, BitsBuilder, BuilderError, u4, u12};

    /// Twenty-bit stream header constructed through generated builder setters.
    #[derive(BitDecode, BitEncode, BitsBuilder, Debug, PartialEq, Eq, Clone, Copy)]
    struct Header {
        /// Required four-bit version.
        version: u4,

        /// Optional flags defaulting to zero.
        #[builder(default)]
        flags: u4,

        /// Required twelve-bit payload length.
        payload_len: u12,
    }

    #[test]
    fn builds_with_defaults_and_round_trips() {
        let h = Header::builder()
            .version(u4::new(4))
            .payload_len(u12::new(100))
            // flags omitted -> #[builder(default)] -> 0
            .build()
            .unwrap();
        assert_eq!(
            h,
            Header {
                version: u4::new(4),
                flags: u4::new(0),
                payload_len: u12::new(100),
            }
        );

        // The built value round-trips through the codec.
        let bytes = h.to_bytes().unwrap();
        assert_eq!(Header::decode_exact(&bytes).unwrap(), h);
    }

    #[test]
    fn required_fields_are_enforced() {
        // version + payload_len are required (no `#[builder(default)]`).
        let err = Header::builder().version(u4::new(4)).build().unwrap_err();
        assert_eq!(err, BuilderError::MissingField("payload_len"));
    }
}
