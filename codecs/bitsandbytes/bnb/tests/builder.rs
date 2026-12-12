//! `#[derive(bnb::Builder)]`: required-by-default builder semantics, on plain structs and
//! packed bitfields marked with `#[builder]`. Codec-only (no binrw needed).

mod macro_ {

    use bnb::{BitEnum, BuilderError, bitfield, u4};

    /// A builder may check a raw value before the packed setter masks it.
    #[bitfield(u8)]
    #[builder(validate_widths)]
    #[derive(Clone, Copy, Debug)]
    struct Narrow {
        /// Narrow integer with an explicit slot.
        #[bits(3)]
        value3: u8,

        /// Required sibling takes precedence over width validation.
        #[bits(5)]
        rest: u8,
    }

    #[test]
    fn checked_widths_run_after_resolution_before_masking() {
        assert_eq!(
            Narrow::builder().value3(8).build().unwrap_err(),
            BuilderError::missing_field("rest")
        );
        let build = |v| Narrow::builder().value3(v).rest(0).build();
        assert_eq!(build(7).unwrap().value3(), 7);
        assert_eq!(
            build(8).unwrap_err(),
            BuilderError::invalid("value3 exceeds its bit width")
        );
        assert_eq!(Narrow::new().with_value3(8).value3(), 0);
    }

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

    /// Packed state with required and defaultable setters. The bitfield macro consumes the builder marker.
    #[bitfield(u16, bits = msb)]
    #[builder]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    #[builder]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    #[derive(bnb::Builder, Debug, PartialEq, Eq)]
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

    /// A consumer supplies its own finish for this decode-only wire type.
    #[bnb::bin(big, read_only)]
    #[builder(custom_build)]
    #[derive(Debug, PartialEq)]
    struct ReadHeader {
        /// Required byte from the input.
        tag: u8,
    }

    impl ReadHeaderBuilder {
        fn finish(self) -> Result<ReadHeader, BuilderError> {
            self.assemble()
        }
    }

    /// Packed fields keep their defaults and public builder derives under private assembly.
    #[bitfield(u8, bits = msb)]
    #[builder(custom_build, derive(Debug, Clone, Copy))]
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Nibbles {
        /// Required high half.
        high: u4,

        /// Low half defaults to zero.
        #[builder(default)]
        low: u4,
    }

    #[test]
    fn private_assembly_works_for_read_only_headers_and_packed_fields() {
        assert_eq!(
            ReadHeader::builder().finish(),
            Err(BuilderError::missing_field("tag"))
        );
        assert_eq!(
            ReadHeader::builder().tag(9).finish().unwrap(),
            ReadHeader::decode_exact(&[9]).unwrap()
        );

        let builder = Nibbles::builder().high(u4::new(3));
        assert_eq!(builder.assemble().unwrap().to_be_bytes(), [0x30]);
        assert_eq!(
            builder.low(u4::new(5)).assemble().unwrap().to_be_bytes(),
            [0x35]
        );
    }

    /// The initial state owns a value that the transition must transfer.
    struct Start(String);

    impl Default for Start {
        fn default() -> Self {
            Self(String::from("channel:"))
        }
    }

    /// A finished state intentionally has no `Default` or `Clone` implementation.
    struct Named(String);

    /// Wire header whose field setters are available before and after naming.
    #[bnb::bin(big)]
    #[builder(state = Start)]
    #[derive(Debug, PartialEq)]
    struct StatefulHeader {
        /// Required wire field supplied either side of a state transition.
        #[builder(private, setter = "raw_tag")]
        tag: u16,

        /// Optional wire field that exercises the default and repeated setters.
        #[builder(default)]
        count: u8,
    }

    impl<S> StatefulHeaderBuilder<S> {
        fn tag(self, value: u16) -> Self {
            self.raw_tag(value)
        }
    }

    impl StatefulHeaderBuilder<Start> {
        fn named(self, label: &str) -> StatefulHeaderBuilder<Named> {
            self.map_state(|mut start| {
                start.0.push_str(label);
                Named(start.0)
            })
        }
    }

    impl StatefulHeaderBuilder<Named> {
        fn finish(self) -> Result<(StatefulHeader, String), BuilderError> {
            let (header, Named(label)) = self.assemble()?;
            Ok((header, label))
        }
    }

    #[test]
    fn field_setters_preserve_state_and_transitions_preserve_fields() {
        let (header, label) = StatefulHeader::builder()
            .tag(0x1234)
            .count(1)
            .named("local")
            .count(2)
            .finish()
            .unwrap();
        assert_eq!(header.to_bytes().unwrap(), [0x12, 0x34, 2]);
        assert_eq!(label, "channel:local");

        let initial = StatefulHeaderBuilder::default();
        assert_eq!(
            initial.named("missing tag").finish().unwrap_err(),
            BuilderError::missing_field("tag")
        );
    }

    /// A caller's type can have the same name as a generated state parameter candidate.
    #[derive(Default)]
    struct __BnbState(u8);

    /// Uses the caller's state type as both the initial state and a stored field type.
    #[derive(bnb::Builder)]
    #[builder(state = __BnbState)]
    struct CallerState {
        /// Payload retains its declared type even when the builder transitions to another state.
        payload: __BnbState,
    }

    #[test]
    fn state_parameter_does_not_shadow_consumer_types() {
        let (packet, state) = CallerState::builder()
            .map_state(|initial| u16::from(initial.0) + 7)
            .payload(__BnbState(42))
            .assemble()
            .unwrap();
        assert_eq!(packet.payload.0, 42);
        assert_eq!(state, 7_u16);
    }

    /// A field named by a consumer convention remains an ordinary bnb setter.
    #[derive(bnb::Builder, Debug)]
    #[builder(error = BuilderError)]
    struct Setting {
        /// Whether the application preserves its input.
        build_as_specified: bool,
    }

    impl Setting {
        fn validate(&self) -> Result<(), BuilderError> {
            self.build_as_specified
                .then_some(())
                .ok_or_else(|| BuilderError::invalid("input must be preserved"))
        }
    }

    #[test]
    fn typed_builder_reserves_only_its_own_methods() {
        assert!(
            Setting::builder()
                .build_as_specified(true)
                .build()
                .unwrap()
                .build_as_specified
        );
        assert!(
            Setting::builder()
                .build_as_specified(false)
                .build()
                .is_err()
        );
    }

    /// Setter names may differ from storage, including a field named after the finish.
    #[derive(bnb::Builder, Debug, PartialEq)]
    struct Job {
        /// The required number still appears as `build` in errors.
        #[builder(setter = "number")]
        build: u16,

        /// The domain supplies a setter taking a borrowed label.
        #[builder(skip_setter)]
        label: String,
    }

    impl JobBuilder {
        fn label(mut self, value: &str) -> Self {
            self.label = Some(value.to_owned());
            self
        }
    }

    #[test]
    fn custom_setters_preserve_required_storage_and_error_names() {
        assert_eq!(
            Job::builder().build(),
            Err(BuilderError::missing_field("build"))
        );
        assert_eq!(
            Job::builder().number(7).build(),
            Err(BuilderError::missing_field("label"))
        );
        let job = Job::builder().number(7).label("nightly").build().unwrap();
        assert_eq!(
            job,
            Job {
                build: 7,
                label: "nightly".to_owned()
            }
        );
    }

    /// Changing setter names leaves the packed accessors intact.
    #[bitfield(u8, bits = msb)]
    #[builder]
    #[derive(Clone, Copy)]
    struct Version {
        /// Permit a raw Rust identifier as a setter name.
        #[builder(setter = "r#type")]
        major: u4,

        /// No builder setter, but the ordinary bitfield accessors still exist.
        #[builder(skip_setter, default = u4::new(1))]
        minor: u4,
    }

    #[test]
    fn setter_customization_preserves_packed_defaults_and_accessors() {
        let version = Version::builder().r#type(u4::new(4)).build().unwrap();
        assert_eq!(version.to_be_bytes(), [0x41]);
        assert_eq!(version.with_minor(u4::new(5)).to_be_bytes(), [0x45]);
    }

    /// Fields named `default` and `validate` keep their ordinary setters. Only `build` is
    /// reserved on the builder.
    #[derive(bnb::Builder, Debug, PartialEq)]
    struct OrdinaryNames {
        /// Value assigned through the default-named setter.
        default: u8,

        /// Value assigned through the validate-named setter.
        validate: u8,

        /// The private assembly name is available as a setter on ordinary builders.
        assemble: u8,
    }

    #[test]
    fn fields_named_default_and_validate_build() {
        let built = OrdinaryNames::builder()
            .default(1)
            .validate(2)
            .assemble(3)
            .build()
            .unwrap();
        assert_eq!(
            built,
            OrdinaryNames {
                default: 1,
                validate: 2,
                assemble: 3,
            }
        );
    }
}
