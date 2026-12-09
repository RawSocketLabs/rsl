//! `validate` (the dual-use answer to binrw `pre_assert`):
//! a construction-soundness check run by `build()`. It is a free function
//! `fn(&Self) -> Result<(), impl Display>` (not a method, so it isn't mistaken for
//! protocol-context validity). A failure is `BuilderError::Invalid`. Crucially the
//! **parser stays permissive** — `decode` never runs it, so a non-conformant value
//! on the wire still parses (the dual-use rule).

mod macro_ {

    use bnb::{BuilderError, bin, u4};

    /// Two-byte header whose builder validates the length field.
    #[bin(validate = check_header)]
    #[builder]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Header {
        /// Leading version nibble.
        version: u4,

        /// Flag bits in the remainder of the first byte.
        flags: u4,

        /// Length checked by the builder, which requires a nonzero value.
        length: u8,
    }

    fn check_header(h: &Header) -> Result<(), String> {
        if h.length == 0 {
            Err("length must be non-zero".to_string())
        } else {
            Ok(())
        }
    }

    #[test]
    fn validate_passes_for_a_sound_value() {
        let h = Header::builder()
            .version(u4::new(1))
            .flags(u4::new(0))
            .length(8)
            .build()
            .unwrap();
        assert_eq!(Header::decode_exact(&h.to_bytes().unwrap()).unwrap(), h);
    }

    #[test]
    fn explicit_builder_marker_preserves_the_codec_validator() {
        let err = Header::builder()
            .version(u4::new(1))
            .flags(u4::new(0))
            .length(0)
            .build()
            .unwrap_err();
        assert!(matches!(err, BuilderError::Invalid(_)));
    }

    #[test]
    fn parser_stays_permissive() {
        // A length-0 header (which `build()` would reject) is constructed via a struct
        // literal and decodes fine — the parser never validates.
        let unsound = Header {
            version: u4::new(1),
            flags: u4::new(0),
            length: 0,
        };
        let bytes = unsound.to_bytes().unwrap();
        assert_eq!(Header::decode_exact(&bytes).unwrap(), unsound);
    }

    #[test]
    fn validate_and_is_valid_recheck_on_demand() {
        // `build()` validates once; `validate()`/`is_valid()` re-check the *current* value, so a
        // mutation that breaks the invariant before sending is caught (no stale "valid" flag).
        let mut h = Header::builder()
            .version(u4::new(1))
            .flags(u4::new(0))
            .length(8)
            .build()
            .unwrap();
        assert!(h.is_valid());
        assert!(h.validate().is_ok());

        h.length = 0; // mutated into an unsound state after construction
        assert!(!h.is_valid());
        assert_eq!(
            h.validate().unwrap_err().to_string(),
            "length must be non-zero"
        );
    }
}
