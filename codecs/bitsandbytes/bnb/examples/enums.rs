//! **enums** — `#[derive(BitEnum)]` in depth: the `num_enum` / `bitbybit::bitenum` replacement.
//! Exhaustive enums, catch-all (dual-use) enums, nesting in a bitfield, and checked integer
//! construction with error handling.
//!
//! Run with: `cargo run -p bitsandbytes --example enums`

use bnb::{BitEnum, Bits, bitfield, u2, u4};

// An exhaustive 2-bit enum: all four values named, so no catch-all is needed.
/// The four possible Explicit Congestion Notification codepoints.
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[bit_enum(u2)]
enum Ecn {
    /// Transport is not ECN-capable.
    NotEct,

    /// ECN-capable transport using codepoint 1.
    Ect1,

    /// ECN-capable transport using codepoint 0.
    Ect0,

    /// Congestion experienced along the path.
    Ce,
}

// An ARP-style hardware-type enum: a catch-all preserves the long tail of IANA
// values we don't name (exactly the `num_enum(catch_all)` pattern). Because the
// width is byte-aligned, the derive also emits `From<HardwareType> for u16` and,
// thanks to the catch-all, an infallible `From<u16> for HardwareType` — so this
// one derive replaces a hand-written magic-byte enum *and* its
// `impl From<…> for u16` *and* the round-trips-every-discriminant test.
/// Hardware-type registry with a catch-all for unlisted codes.
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[bit_enum(u16, bytes = big)]
#[repr(u16)]
enum HardwareType {
    /// Ethernet hardware type.
    Ethernet = 1,

    /// IEEE 802 network hardware type.
    Ieee802 = 6,

    /// Frame Relay hardware type.
    FrameRelay = 15,

    /// InfiniBand hardware type.
    InfiniBand = 32,

    /// Unlisted hardware type preserved as a 16-bit number.
    #[catch_all]
    Other(u16),
}

// A closed set: no `#[catch_all]`, and the two values don't cover all of `u8`, so
// `closed` asserts the set is intentionally closed. The derive then emits a *checked*
// `TryFrom<u8>` that rejects unknowns with a `bnb::UnknownDiscriminant`. (Without
// `closed` this is a compile error, because the infallible codec path would panic on
// an unknown discriminant — `closed` is the explicit acknowledgement of that.)
/// Closed wire discriminant accepting requests or replies.
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[bit_enum(u8, closed)]
#[repr(u8)]
enum Direction {
    /// Message sent by the requester.
    Request = 1,

    /// Message returned by the responder.
    Reply = 2,
}

// A 4-bit catch-all enum nested in an 8-bit bitfield.
/// Four-bit operation code embedded in the command byte.
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[bit_enum(u4)]
enum Op {
    /// Read operation.
    Read,

    /// Write operation.
    Write,

    /// Unlisted operation represented by its original nibble.
    #[catch_all]
    Vendor(u4),
}

/// One byte combining an operation and four flag bits.
#[bitfield(u8, bits = msb)]
#[derive(Clone, Copy, Debug)]
struct Command {
    /// Operation in the first four bits.
    op: Op,

    /// Remaining four command flag bits.
    flags: u4,
}

#[allow(clippy::print_stdout)] // This CLI demo intentionally prints its observable results.
fn main() {
    // Exhaustive: every value maps to a named variant.
    for raw in 0u128..4 {
        println!("ecn {raw} -> {:?}", Ecn::from_bits(raw));
    }

    // Catch-all: known values are named, unknown ones preserved losslessly.
    println!("hw 1  -> {:?}", HardwareType::from_bits(1)); // Ethernet
    println!("hw 99 -> {:?}", HardwareType::from_bits(99)); // Other(99)
    assert_eq!(HardwareType::from_bits(99), HardwareType::Other(99));
    assert_eq!(HardwareType::Other(99).into_bits(), 99); // round-trips

    // The num_enum-style `From` parity (byte-aligned + catch-all => both ways
    // infallible). No hand-written `impl From<…> for u16`, no round-trip test.
    assert_eq!(u16::from(HardwareType::Ethernet), 1);
    assert_eq!(HardwareType::from(99u16), HardwareType::Other(99));
    assert_eq!(u16::from(HardwareType::from(0x1234u16)), 0x1234); // total round-trip

    // No catch-all => a checked `TryFrom`, not a panic-on-unknown.
    assert_eq!(Direction::try_from(2u8), Ok(Direction::Reply));
    match Direction::try_from(7u8) {
        Ok(d) => println!("direction: {d:?}"),
        Err(e) => println!("rejected: {e}"), // "Direction has no variant for discriminant 7"
    }
    assert!(Direction::try_from(7u8).is_err());

    // Nested in a bitfield.
    let cmd = Command::new()
        .with_op(Op::Vendor(u4::new(0xC)))
        .with_flags(u4::new(0x5));
    println!(
        "command byte: {:#04x} (op={:?}, flags={})",
        cmd.to_raw(),
        cmd.op(),
        cmd.flags()
    );
    assert_eq!(cmd.op(), Op::Vendor(u4::new(0xC)));

    // Checked integer construction — errors instead of panicking.
    match u2::try_new(5) {
        Ok(v) => println!("ok: {v}"),
        Err(e) => println!("rejected: {e}"), // "value 5 does not fit in 2 bits"
    }
    assert!(u2::try_new(3).is_ok());
    assert!(u2::try_new(4).is_err());
}
