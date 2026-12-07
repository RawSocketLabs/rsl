//! `#[derive(BitsBuilder)]`: required-by-default builder semantics, via the
//! `#[bitfield]` intercept and on a plain struct. Codec-only (no binrw needed).

mod macro_ {

    use bnb::{BitEnum, BitsBuilder, BuilderError, bitfield, u4};

    /// Response code with a named default and a lossless fallback.
    #[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq, Default)]
    #[bit_enum(u4)]
    enum RCode {
        /// Successful response and enum default.
        #[default]
        NoError,

        /// Malformed request.
        FormErr,

        /// Server failure.
        ServFail,

        /// Other four-bit response code.
        #[catch_all]
        Other(u4),
    }

    /// Packed state with required and defaultable setters. The bitfield attribute precedes the
    /// derive so it can handle `BitsBuilder`.
    #[bitfield(u16, bits = msb)]
    #[derive(BitsBuilder, Clone, Copy, Debug, PartialEq, Eq)]
    struct State {
        /// Required operation code.
        opcode: u4,

        /// Flags defaulting to zero when omitted.
        #[builder(default)]
        flags: u8,

        /// Required response code.
        rcode: RCode,
    }

    #[test]
    fn unset_required_field_errors() {
        let err = State::builder().build().unwrap_err();
        assert_eq!(err, BuilderError::missing_field("opcode"));
        assert_eq!(err.to_string(), "required field `opcode` was not set");

        // Set opcode but not rcode -> rcode is now the missing one.
        let err = State::builder().opcode(u4::new(1)).build().unwrap_err();
        assert_eq!(err.field(), Some("rcode"));
    }

    #[test]
    fn builds_with_required_set_and_default_applied() {
        let s = State::builder()
            .opcode(u4::new(2))
            .rcode(RCode::ServFail)
            // flags omitted -> #[builder(default)] -> 0
            .build()
            .unwrap();

        assert_eq!(s.opcode(), u4::new(2));
        assert_eq!(s.rcode(), RCode::ServFail);
        assert_eq!(s.flags(), 0);

        // Identical to the infix path; the builder just adds required-field checks.
        assert_eq!(
            s,
            State::new()
                .with_opcode(u4::new(2))
                .with_rcode(RCode::ServFail)
        );
    }

    /// IPv4 header byte whose builder supplies the explicit default header length of five words.
    #[bitfield(u8, bits = msb)]
    #[derive(BitsBuilder, Clone, Copy, Debug, PartialEq, Eq)]
    struct VersionIhl {
        /// Required version nibble.
        version: u4,

        /// Header length in 32-bit words, defaulting to five.
        #[builder(default = u4::new(5))]
        ihl: u4,
    }

    #[test]
    fn default_expr_is_used_when_unset() {
        let v = VersionIhl::builder().version(u4::new(4)).build().unwrap();
        assert_eq!(v.to_be_bytes(), [0x45]); // version 4, ihl defaulted to 5
        let v = VersionIhl::builder()
            .version(u4::new(6))
            .ihl(u4::new(7))
            .build()
            .unwrap();
        assert_eq!(v.to_be_bytes(), [0x67]);
    }

    /// Ordinary struct exercising the same builder derive as packed fields, with required,
    /// explicit-default and type-default setters.
    #[derive(BitsBuilder, Debug, PartialEq, Eq)]
    struct Config {
        /// Required configuration name.
        name: String,

        /// Port defaulting to 69.
        #[builder(default = 69)]
        port: u16,

        /// Verbose mode, disabled by default.
        #[builder(default)]
        verbose: bool,
    }

    #[test]
    fn plain_struct_builder() {
        let err = Config::builder().build().unwrap_err();
        assert_eq!(err.field(), Some("name"));

        let c = Config::builder().name("svc".to_string()).build().unwrap();
        assert_eq!(
            c,
            Config {
                name: "svc".to_string(),
                port: 69,
                verbose: false
            }
        );

        let c = Config::builder()
            .name("svc".to_string())
            .port(8080)
            .verbose(true)
            .build()
            .unwrap();
        assert_eq!(
            c,
            Config {
                name: "svc".to_string(),
                port: 8080,
                verbose: true
            }
        );
    }

    /// Fields named `default` and `validate` keep their ordinary setters. Only `build` is
    /// reserved on the builder.
    #[derive(BitsBuilder, Debug, PartialEq)]
    struct OrdinaryNames {
        /// Value assigned through the default-named setter.
        default: u8,

        /// Value assigned through the validate-named setter.
        validate: u8,
    }

    #[test]
    fn fields_named_default_and_validate_build() {
        let built = OrdinaryNames::builder()
            .default(1)
            .validate(2)
            .build()
            .unwrap();
        assert_eq!(
            built,
            OrdinaryNames {
                default: 1,
                validate: 2
            }
        );
    }
}
