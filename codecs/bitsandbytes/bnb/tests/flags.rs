//! `#[bitflags]` behavior: flag consts, set algebra, per-flag accessors,
//! iteration, dual-use retain, and composition (nesting in a `#[bitfield]`).
//! Codec-only, so it runs with and without the binrw feature.

mod macro_ {

    use bnb::{bitfield, bitflags, u4};

    /// Two names intentionally refer to the same wire bit.
    #[bitflags(u8)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Aliases {
        /// Current spelling.
        #[flag(2)]
        current: bool,

        /// Earlier spelling.
        #[flag(2)]
        legacy: bool,
    }

    #[test]
    fn flag_aliases_iterate_per_name_but_share_one_bit() {
        let flags = Aliases::CURRENT;
        assert!(flags.legacy());
        assert_eq!(flags.bits(), 4);
        assert_eq!(
            flags.iter().collect::<Vec<_>>(),
            [Aliases::CURRENT, Aliases::LEGACY]
        );
        assert!(!flags.with_legacy(false).current());
    }

    /// Eight TCP control bits used to exercise flag-set algebra.
    #[bitflags(u8)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    struct TcpFlags {
        /// Sender has finished sending data.
        fin: bool,

        /// Synchronize sequence numbers.
        syn: bool,

        /// Reset the connection.
        rst: bool,

        /// Push buffered data to the receiver.
        psh: bool,

        /// Acknowledgment field is significant.
        ack: bool,

        /// Urgent pointer is significant.
        urg: bool,

        /// ECN echo flag.
        ece: bool,

        /// Congestion window reduced flag.
        cwr: bool,
    }

    impl TcpFlags {
        // A combination const, built with the generated const helpers.
        const HANDSHAKE: Self = Self::SYN.union(Self::ACK);
    }

    #[test]
    fn flag_consts_and_all_empty() {
        assert_eq!(TcpFlags::FIN.bits(), 0b0000_0001);
        assert_eq!(TcpFlags::SYN.bits(), 0b0000_0010);
        assert_eq!(TcpFlags::ACK.bits(), 0b0001_0000);
        assert_eq!(TcpFlags::CWR.bits(), 0b1000_0000);
        assert_eq!(TcpFlags::all().bits(), 0xFF);
        assert_eq!(TcpFlags::empty().bits(), 0);
        assert!(TcpFlags::empty().is_empty());
    }

    #[test]
    fn set_algebra_via_operators() {
        let f = TcpFlags::SYN | TcpFlags::ACK;
        assert_eq!(f.bits(), 0b0001_0010);
        assert!(f.contains(TcpFlags::SYN));
        assert!(f.contains(TcpFlags::HANDSHAKE));
        assert!(!f.contains(TcpFlags::FIN));
        assert!(f.intersects(TcpFlags::ACK));
        assert_eq!((f & TcpFlags::SYN), TcpFlags::SYN);
        assert_eq!((f - TcpFlags::SYN), TcpFlags::ACK);
        assert_eq!((f ^ TcpFlags::SYN), TcpFlags::ACK);
        assert_eq!(!TcpFlags::empty(), TcpFlags::all());
    }

    #[test]
    fn assign_operators_and_mutators() {
        let mut f = TcpFlags::empty();
        f |= TcpFlags::SYN;
        f.insert(TcpFlags::ACK);
        assert!(f.contains(TcpFlags::HANDSHAKE));
        f -= TcpFlags::SYN;
        assert!(!f.syn() && f.ack());
        f.toggle(TcpFlags::FIN);
        assert!(f.fin());
    }

    #[test]
    fn per_flag_accessors() {
        let mut f = TcpFlags::empty();
        assert!(!f.syn());
        f.set_syn(true);
        assert!(f.syn());
        let g = f.with_ack(true);
        assert!(g.ack() && g.syn());
        f.set_syn(false);
        assert!(!f.syn());
    }

    #[test]
    fn iter_yields_set_single_bit_flags_in_order() {
        let f = TcpFlags::SYN | TcpFlags::ACK | TcpFlags::FIN;
        let set: Vec<_> = f.iter().collect();
        // declaration order: fin (0), syn (1), ack (4).
        assert_eq!(set, vec![TcpFlags::FIN, TcpFlags::SYN, TcpFlags::ACK]);
        assert_eq!(TcpFlags::empty().iter().count(), 0);
    }

    /// Sparse flag set used to check that retaining unknown bits preserves the gap and
    /// unassigned high bits.
    #[bitflags(u8)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Few {
        /// First implicitly positioned flag.
        a: bool,

        /// Second implicitly positioned flag.
        b: bool,

        /// Flag pinned to bit three, leaving bit two and bits four through seven unnamed.
        #[flag(3)]
        c: bool,
    }

    #[test]
    fn from_bits_retains_unknown_but_truncate_drops_them() {
        assert_eq!(Few::all().bits(), 0b0000_1011); // a|b|c
        // 0xFF has undefined bits set: retain keeps them, truncate drops them.
        assert_eq!(Few::from_bits(0xFF).bits(), 0xFF);
        assert_eq!(Few::from_bits_truncate(0xFF).bits(), 0b0000_1011);
        assert_eq!(Few::C.bits(), 0b0000_1000);
    }

    /// Eight-bit flag set embedded as a Bits field between two nibbles.
    #[bitfield(u16, bits = msb)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Frame {
        /// Four-bit discriminator preceding the flags.
        kind: u4,

        /// Complete eight-bit flag set.
        flags: TcpFlags,

        /// Four reserved bits following the flags.
        rsvd: u4,
    }

    #[test]
    fn flags_nest_in_a_bitfield() {
        let frame = Frame::new()
            .with_kind(u4::new(0xA))
            .with_flags(TcpFlags::SYN | TcpFlags::ACK);
        // kind in bits 12..=15, flags in 4..=11, rsvd in 0..=3.
        assert_eq!(frame.flags(), TcpFlags::SYN | TcpFlags::ACK);
        assert_eq!(
            frame.to_raw(),
            (0xA << 12) | u16::from((TcpFlags::SYN | TcpFlags::ACK).bits()) << 4
        );
        assert!(frame.flags().ack());
    }

    // Every backing width packs and round-trips — exercises the macro's per-backing byte
    // arithmetic (the `u8` cases above only cover the 1-byte path).
    /// Flag set checking both ends of a 16-bit backing integer.
    #[bitflags(u16)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct W16 {
        /// Implicit flag at bit zero.
        a: bool,

        /// Explicit flag at bit 15.
        #[flag(15)]
        top: bool,
    }

    /// Flag set checking both ends of a 32-bit backing integer.
    #[bitflags(u32)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct W32 {
        /// Implicit flag at bit zero.
        a: bool,

        /// Explicit flag at bit 31.
        #[flag(31)]
        top: bool,
    }

    /// Flag set checking both ends of a 64-bit backing integer.
    #[bitflags(u64)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct W64 {
        /// Implicit flag at bit zero.
        a: bool,

        /// Explicit flag at bit 63.
        #[flag(63)]
        top: bool,
    }

    /// Flag set checking both ends of a 128-bit backing integer.
    #[bitflags(u128)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct W128 {
        /// Implicit flag at bit zero.
        a: bool,

        /// Explicit flag at bit 127.
        #[flag(127)]
        top: bool,
    }

    #[test]
    fn every_backing_width_places_its_top_bit() {
        assert_eq!(W16::TOP.bits(), 1u16 << 15);
        assert_eq!(W32::TOP.bits(), 1u32 << 31);
        assert_eq!(W64::TOP.bits(), 1u64 << 63);
        assert_eq!(W128::TOP.bits(), 1u128 << 127);
        // The set operators and accessors work the same at every width.
        let f = W32::A | W32::TOP;
        assert!(f.a() && f.top());
        assert_eq!((f - W32::A), W32::TOP);
    }

    /// Flags with Rust keyword names. Generated constants drop the raw prefix and uppercase the
    /// name, while accessors retain the identifier.
    #[bitflags(u8)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct RawNames {
        /// Flag exposed by the type-named accessor.
        r#type: bool,

        /// Flag exposed by the loop-named accessor.
        r#loop: bool,
    }

    #[test]
    fn a_raw_identifier_flag_gets_an_unprefixed_const() {
        let f = RawNames::TYPE | RawNames::LOOP;
        assert!(f.r#type() && f.r#loop());
        assert_eq!(f.with_type(false), RawNames::LOOP);
        assert_eq!(RawNames::empty().with_loop(true).bits(), 0b10);
    }
}
