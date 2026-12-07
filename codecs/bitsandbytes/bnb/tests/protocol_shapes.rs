//! Real-world validation: reproduce the exact bit/byte layouts the workspace's
//! protocol crates implement today with `bitbybit` / `modular-bitfield(-msb)`,
//! and prove `bits` produces the same wire bytes. These are the production
//! use-cases the crate must cover.

mod integration {

    use bnb::{BitEnum, bitfield, u3, u4, u5};

    // ---------------------------------------------------------------------------
    // DNS message header `State` (application/dns/src/message/{op,state}.rs).
    //
    // A 16-bit, big-endian, MSB-first field collapsing opcode/flags/rcode:
    //
    //   bit 15 .............. bit 0
    //   | opcode(5) | flags(7) | rcode(4) |
    //
    // `OpCode` is itself a 5-bit bitfield (response bit + 4-bit Op); `RCode` is a
    // 4-bit catch-all enum.
    // ---------------------------------------------------------------------------

    /// Every four-bit operation is represented to exercise exhaustive decoding.
    #[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq, Default)]
    #[bit_enum(u4)]
    enum Op {
        /// Standard query.
        #[default]
        Query = 0,

        /// Inverse query.
        Inverse = 1,

        /// Server status request.
        Status = 2,

        /// Dynamic update.
        Update = 5,

        /// Placeholder preserving operation code 3.
        R3 = 3,

        /// Placeholder preserving operation code 4.
        R4 = 4,

        /// Placeholder preserving operation code 6.
        R6 = 6,

        /// Placeholder preserving operation code 7.
        R7 = 7,

        /// Placeholder preserving operation code 8.
        R8 = 8,

        /// Placeholder preserving operation code 9.
        R9 = 9,

        /// Placeholder preserving operation code 10.
        R10 = 10,

        /// Placeholder preserving operation code 11.
        R11 = 11,

        /// Placeholder preserving operation code 12.
        R12 = 12,

        /// Placeholder preserving operation code 13.
        R13 = 13,

        /// Placeholder preserving operation code 14.
        R14 = 14,

        /// Placeholder preserving operation code 15.
        R15 = 15,
    }

    /// Five-bit field with the response indicator above the four-bit operation.
    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct OpCode {
        /// Set for a response and clear for a query.
        response: bool,

        /// Operation encoded in the low four bits.
        op: Op,
    }

    /// Seven packed bits for reply flags and the reserved portion of the header.
    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Flags {
        /// Reply is authoritative.
        authoritative: bool,

        /// Message was truncated.
        truncated: bool,

        /// Requester asks for recursion.
        recursion_desired: bool,

        /// Responder offers recursion.
        recursion_available: bool,

        /// Three bits kept for the reserved portion.
        reserved: u3,
    }

    /// Four-bit response code with a catch-all for unnamed values. Its named variants number
    /// consecutively from zero, so no explicit discriminants or enum representation are needed.
    #[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
    #[bit_enum(u4)]
    enum RCode {
        /// Successful response.
        NoError,

        /// Malformed request.
        FormErr,

        /// Server failure.
        ServFail,

        /// Nonexistent domain.
        NxDomain,

        /// Unrecognized four-bit response code.
        #[catch_all]
        Other(u4),
    }

    /// Sixteen-bit header assembled from three nested logical fields.
    #[bitfield(u16, bits = msb, bytes = big)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct State {
        /// Five-bit request or response indicator and operation.
        opcode: OpCode,

        /// Seven-bit flags and reserved field.
        flags: Flags,

        /// Four-bit response result.
        rcode: RCode,
    }

    #[test]
    fn dns_state_bit_positions_match_the_wire() {
        // opcode.op = Status(2), no response; rcode = ServFail(2); flags = 0.
        let state = State::new()
            .with_opcode(OpCode::new().with_op(Op::Status))
            .with_rcode(RCode::ServFail);

        // opcode occupies bits 11..=15, so op=2 lands at 2 << 11 = 0x1000;
        // rcode occupies bits 0..=3, so 2. Total 0x1002.
        assert_eq!(state.to_raw(), 0x1002);
        assert_eq!(state.to_be_bytes(), [0x10, 0x02]);

        // Getters round-trip through the nested types.
        assert_eq!(state.opcode().op(), Op::Status);
        assert!(!state.opcode().response());
        assert_eq!(state.rcode(), RCode::ServFail);
    }

    #[test]
    fn dns_state_nested_flags_land_in_the_right_bits() {
        // AA (authoritative) is DNS header bit 10; in our layout flags occupy bits
        // 4..=10, and authoritative is the high bit of the 7-bit flags field (bit 6
        // of flags) -> state bit 4 + 6 = 10.
        let state = State::new().with_flags(Flags::new().with_authoritative(true));
        assert_eq!(state.to_raw(), 1 << 10);
        assert!(state.flags().authoritative());

        let state = State::new().with_flags(Flags::new().with_recursion_desired(true));
        // recursion_desired is the 3rd flag bit (bit 4 of flags) -> state bit 4+4=8.
        assert_eq!(state.to_raw(), 1 << 8);
    }

    #[test]
    fn dns_rcode_catch_all_preserves_unknown_values() {
        // 0xF is not a named RCode; it must round-trip through the catch-all.
        let state = State::from_raw(0x000F);
        assert_eq!(state.rcode(), RCode::Other(u4::new(0xF)));
        // And re-encoding yields the same bits.
        assert_eq!(
            state.with_rcode(RCode::Other(u4::new(0xF))).to_raw(),
            0x000F
        );
    }

    #[test]
    fn dns_op_is_exhaustive_and_round_trips_all_16() {
        for v in 0u128..16 {
            let op = <Op as bnb::Bits>::from_bits(v);
            assert_eq!(<Op as bnb::Bits>::into_bits(op), v, "op {v}");
        }
    }

    // ---------------------------------------------------------------------------
    // SMB `SecurityMode` (application/smb/.../security_mode.rs): little-endian.
    // A single byte here, but we also exercise a multi-byte little-endian field to
    // prove byte order is honored.
    // ---------------------------------------------------------------------------

    /// Negotiated SMB security flags packed LSB-first into one byte.
    #[bitfield(u8, bits = lsb)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct SecurityMode {
        /// Use user-level security.
        user_mode: bool,

        /// Passwords use encrypted form.
        encrypt_passwords: bool,

        /// Peer supports message signing.
        signing_enabled: bool,

        /// Peer requires message signing.
        signing_required: bool,

        /// Remaining four bits of the mode byte.
        reserved: u4,
    }

    /// Four capability indicators within a 32-bit capability word.
    #[bitfield(u32, bits = lsb, bytes = little)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Capabilities {
        /// Peer advertises raw mode.
        raw_mode: bool,

        /// Peer advertises multiplexed mode.
        mpx_mode: bool,

        /// Peer supports Unicode strings.
        unicode: bool,

        /// Peer supports large files.
        large_files: bool,

        /// Other 28 capability bits.
        rest: bnb::u28,
    }

    #[test]
    fn smb_security_mode_lsb_first() {
        let mode = SecurityMode::new()
            .with_user_mode(true)
            .with_signing_required(true);
        // LSB-first: user_mode = bit 0, signing_required = bit 3.
        assert_eq!(mode.to_raw(), 0b0000_1001);
        assert!(mode.user_mode());
        assert!(mode.signing_required());
        assert!(!mode.signing_enabled());
    }

    #[test]
    fn smb_capabilities_little_endian_bytes() {
        let caps = Capabilities::new().with_unicode(true); // bit 2
        assert_eq!(caps.to_raw(), 0x0000_0004);
        // Little-endian: the low byte (0x04) comes first.
        assert_eq!(caps.to_le_bytes(), [0x04, 0x00, 0x00, 0x00]);
        assert_eq!(caps.to_be_bytes(), [0x00, 0x00, 0x00, 0x04]);
    }

    /// Explicit absolute bit ranges reproducing the automatically packed layout for comparison.
    #[bitfield(u16, bytes = big)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct ManualState {
        /// Operation and response bit in bits 11 through 15.
        #[bits(11..=15)]
        opcode: u5,

        /// Flags in bits 4 through 10.
        #[bits(4..=10)]
        flags: bnb::u7,

        /// Response code in bits zero through three.
        #[bits(0..=3)]
        rcode: u4,
    }

    #[test]
    fn manual_ranges_give_absolute_offsets() {
        let s = ManualState::new()
            .with_opcode(u5::new(2))
            .with_rcode(u4::new(2));
        assert_eq!(s.to_raw(), 0x1002); // identical to the auto-laid-out DNS State
        assert_eq!(s.opcode(), u5::new(2));
    }

    #[test]
    fn bitfield_seam_exposes_layout_metadata() {
        use bnb::{BitOrder, Bitfield, ByteOrder};

        assert_eq!(<State as Bitfield>::WIDTH, 16);
        assert_eq!(<State as Bitfield>::BYTE_ORDER, ByteOrder::Big);
        assert_eq!(<State as Bitfield>::BIT_ORDER, BitOrder::Msb);
        assert_eq!(<SecurityMode as Bitfield>::BIT_ORDER, BitOrder::Lsb);
        assert_eq!(<Capabilities as Bitfield>::BYTE_ORDER, ByteOrder::Little);

        // to_raw / from_raw are the codec seam a future stream codec builds on.
        let s = State::from_raw(0x1002);
        assert_eq!(Bitfield::to_raw(s), 0x1002u16);
        assert_eq!(<State as Bitfield>::from_raw(0x1002), s);
    }

    #[test]
    fn nested_bitfield_implements_bits_for_composition() {
        // A bitfield nests because it implements `Bits` at its declared width.
        assert_eq!(<OpCode as bnb::Bits>::BITS, 5);
        assert_eq!(<Flags as bnb::Bits>::BITS, 7);
        let op = OpCode::new().with_response(true).with_op(Op::Update);
        // response is the high bit of the 5-bit field (bit 4); op=5 in the low 4.
        assert_eq!(op.to_raw(), 0b1_0101);
        assert_eq!(bnb::Bits::into_bits(op), 0b1_0101);
    }
}
