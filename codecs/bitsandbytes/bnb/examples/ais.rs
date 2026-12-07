//! **ais** — bit packing with selected fields from an AIS position report.
//!
//! AIS packs fields at arbitrary bit widths with no byte alignment — a textbook motivator for a
//! bit-level codec. The example packs five fields from a Type 1 Position Report: `msg_type` (6 bits),
//! `repeat` (2), `mmsi` (30 — the vessel id), `nav_status` (4), and `sog` (10 — speed over ground
//! in 0.1-knot units). It omits rate of turn between navigation status and speed. The example’s
//! 52 bits occupy six and a half bytes, packed MSB-first in big-endian order. (`arbitrary_width` shows the other shape — one *very wide* enum field.)
//!
//! Run with: `cargo run -p bitsandbytes --example ais`

use bnb::{BitEnum, bin, u2, u4, u6, u10, u30};

/// AIS navigation status (4 bits); only a few of the 16 codes are named, the rest are kept.
#[derive(BitEnum, Copy, Clone, Debug, PartialEq, Eq)]
#[bit_enum(u4)]
#[repr(u8)]
enum NavStatus {
    /// Vessel underway under engine power.
    UnderWayUsingEngine = 0,

    /// Vessel riding at anchor.
    AtAnchor = 1,

    /// Vessel secured to a mooring.
    Moored = 5,

    /// Navigational status unavailable.
    Undefined = 15,

    /// Navigation status code without a named variant in this example.
    #[catch_all]
    Other(u4),
}

/// A 52-bit teaching layout containing five AIS position fields, packed MSB-first.
#[bin(big)]
#[derive(Debug, PartialEq, Eq, Clone)]
struct PositionReport {
    /// AIS message identifier, set to 1 in this example.
    msg_type: u6,

    /// Repeat indicator carried in two bits.
    repeat: u2,

    /// Maritime Mobile Service Identity of the reporting vessel.
    mmsi: u30,

    /// Navigation state reported by the vessel.
    nav_status: NavStatus,

    /// Speed over ground in tenths of a knot, with 1023 denoting unavailable.
    sog: u10,
}

#[allow(clippy::print_stdout)] // This CLI demo intentionally prints its observable results.
fn main() {
    let report = PositionReport {
        msg_type: u6::new(1),
        repeat: u2::new(0),
        mmsi: u30::new(227_006_760), // a vessel's MMSI
        nav_status: NavStatus::UnderWayUsingEngine,
        sog: u10::new(74), // 7.4 knots
    };
    let bytes = report.to_bytes().unwrap();
    println!("encoded: {} bytes  {bytes:02x?}", bytes.len()); // 52 bits -> 7 bytes (4 pad bits)
    // byte0 = u6(1)<<2 | u2(0) = 0b000001_00 = 0x04;
    // byte1 = top 8 bits of u30(227_006_760 = 0b00_1101_1000_0111_1101_1001_0010_1000) = 0x36.
    assert_eq!(bytes, [0x04, 0x36, 0x1F, 0x64, 0xA0, 0x04, 0xA0]);
    assert_eq!(PositionReport::decode_exact(&bytes).unwrap(), report);

    // an unlisted nav-status code is preserved by #[catch_all], not rejected (dual-use)
    let other = PositionReport {
        nav_status: NavStatus::Other(u4::new(7)),
        ..report.clone()
    };
    assert_eq!(
        PositionReport::decode_exact(&other.to_bytes().unwrap()).unwrap(),
        other
    );

    println!("{report:#?}");
    println!("all checks passed");
}
