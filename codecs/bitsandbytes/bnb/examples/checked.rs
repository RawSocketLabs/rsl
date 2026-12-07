//! **checked** — `try_map`: a fallible wire→value conversion that **rejects** an invalid byte at
//! decode time with `ErrorKind::Convert`. This is the deliberate-rejection counterpart to the
//! permissive defaults: use `try_map` for values that are genuinely *unrepresentable*, not
//! merely *unknown* (for unknown-but-valid, keep `#[catch_all]` / flag retention). It also
//! differs from construction-side `validate`, which gates `build()` but leaves the parser open.
//! (For a pure *guard* — same type in and out, no conversion — use `#[br(assert(...))]`
//! instead: no write inverse needed. See `versioned`. `try_map` earns its keep when the
//! domain type genuinely differs from the wire type, as here.)
//!
//! Run with: `cargo run -p bitsandbytes --example checked`

use bnb::{ErrorKind, bin};

/// A protocol version this build understands — only 1 and 2 exist.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Version {
    /// Version represented by the wire byte 1.
    V1,

    /// Version represented by the wire byte 2.
    V2,
}

/// The fallible conversion: an unknown version byte is a hard error, not a retained unknown.
fn to_version(raw: u8) -> Result<Version, String> {
    match raw {
        1 => Ok(Version::V1),
        2 => Ok(Version::V2),
        other => Err(format!("unsupported version {other}")),
    }
}

/// Header that converts a wire version byte into a checked enum.
#[bin(big)]
#[derive(Debug, PartialEq, Eq, Clone)]
struct Header {
    /// Validated protocol version.
    #[br(try_map = to_version)]
    #[bw(map = |v: &Version| match v { Version::V1 => 1u8, Version::V2 => 2u8 })]
    version: Version,

    /// Name bytes following their one-byte length.
    #[brw(count_prefix = u8)] // derived, never stored, checked at encode
    #[try_str]
    name: Vec<u8>,
}

#[allow(clippy::print_stdout)] // This CLI demo intentionally prints its observable results.
fn main() {
    // A valid header round-trips.
    let h = Header {
        version: Version::V2,
        name: b"alpha".to_vec(),
    };
    let bytes = h.to_bytes().unwrap();
    println!("encoded: {bytes:02x?}");
    assert_eq!(Header::decode_exact(&bytes).unwrap(), h);
    println!("{h:#?}");

    // A wire version of 9 isn't representable — `try_map` rejects it at decode time.
    let bad = [0x09, 0x00];
    let err = Header::decode_exact(&bad).unwrap_err();
    println!("decoding version=9 -> {err}");
    assert!(matches!(err.kind, ErrorKind::Convert(_)));
    assert_eq!(err.field, Some("version"));

    println!("all checks passed");
}
