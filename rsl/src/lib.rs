//! # `rsl` — the `RawSocket` Labs owned-library facade
//!
//! A single, feature-gated re-export of the public libraries RSL *owns*, under semantic
//! paths — `codec`, `ebpf`, `crypto`, explicitly opt-in `crypto_legacy`, `asn1`, `x509`,
//! `pki`, `compression`, `error_correction`, `proto`, `rawsock`, `rf`, and (FFI,
//! opt-in) `usdr` and `dsdcc`. Depend on `rsl` to consume RSL's own products through one crate with
//! unified, pinned versions.
//!
//! This is the **owned** half of the stack. The **rented** third-party half lives in the
//! separate [`deps`] crate (`deps::tokio`, `deps::serde`, …). The two are
//! orthogonal: a crate needing both blessed externals *and* RSL libraries depends on both.
//! The private owned crates (libsdr) live in the private `rsl-private` overlay.
//!
//! When a rented crate in `deps` is superseded by an owned RSL crate, the pin moves
//! *out* of `deps` and the owned crate is added *here* — that cross-crate move is the
//! "graduation" from rented to owned.
//!
//! ```toml
//! # In an application crate (add deps too if you want blessed externals):
//! rsl = { git = "https://github.com/RawSocketLabs/rsl", features = ["net"] }
//! ```
//!
//! [`deps`]: https://github.com/RawSocketLabs/rsl/tree/main/deps

// Re-exports don't carry docs of their own, so we don't `deny(missing_docs)` here.

// ===========================================================================
// Owned RSL crates, under semantic namespaces.
// ===========================================================================

/// Bit-aware binary codec (`bitsandbytes`, imported as `bnb`) — the foundation every
/// on-the-wire type is built on.
#[cfg(feature = "codec")]
#[doc(inline)]
pub use bnb as codec;

/// eBPF layouts, map contracts, ring readers and program lifetimes.
#[cfg(feature = "ebpf")]
#[doc(inline)]
pub use rsl_ebpf as ebpf;

/// Accuracy-first cryptographic primitives and protection contracts.
#[cfg(feature = "crypto")]
#[doc(inline)]
pub use crypto;

/// Explicitly opt-in historical and broken cryptographic primitives.
///
/// This namespace is never enabled by `full` or `transforms` and must not participate in an
/// implicit protocol fallback.
#[cfg(feature = "legacy-crypto")]
#[doc(inline)]
pub use crypto_legacy;

/// Strict ASN.1 DER transport.
#[cfg(feature = "pki")]
#[doc(inline)]
pub use asn1;

/// Borrowed X.509 certificate syntax with exact signed-byte preservation.
#[cfg(feature = "pki")]
#[doc(inline)]
pub use x509;

/// Trust-anchor, certificate-path, and service-identity validation.
#[cfg(feature = "pki")]
#[doc(inline)]
pub use pki;

/// Stateful compression and decompression contracts.
#[cfg(feature = "compression")]
#[doc(inline)]
pub use compression;

/// Error-correction encoding, decoding, and correction reports.
#[cfg(feature = "error-correction")]
#[doc(inline)]
pub use error_correction;

/// Layered raw-packet I/O: transmit arbitrary bytes at L2/L3/L4.
#[cfg(feature = "rawsock")]
#[doc(inline)]
pub use rawsock;

/// RF frequency, sample-rate, and scan-target parsing utilities (`rfus`).
#[cfg(feature = "rf")]
#[doc(inline)]
pub use rfus as rf;

/// USDR software-defined-radio bindings (FFI; requires a C++ toolchain to build).
#[cfg(feature = "usdr")]
#[doc(inline)]
pub use usdr_ffi as usdr;

/// DSDcc digital-voice decoder bindings (FFI; requires a C++ toolchain to build).
#[cfg(feature = "dsdcc")]
#[doc(inline)]
pub use rust_dsdcc as dsdcc;

/// Network-protocol implementations, one submodule per protocol. Each is a from-scratch,
/// dual-use (compliant-by-default, deliberately violatable) implementation built on
/// [`crate::codec`].
#[cfg(any(
    feature = "proto-ethertype",
    feature = "proto-tcp",
    feature = "proto-udp",
    feature = "proto-dns",
))]
pub mod proto {
    /// `EtherType` link-layer definitions.
    #[cfg(feature = "proto-ethertype")]
    #[doc(inline)]
    pub use ::ethertype;

    /// TCP.
    #[cfg(feature = "proto-tcp")]
    #[doc(inline)]
    pub use ::tcp;

    /// UDP.
    #[cfg(feature = "proto-udp")]
    #[doc(inline)]
    pub use ::udp;

    /// DNS.
    #[cfg(feature = "proto-dns")]
    #[doc(inline)]
    pub use ::dns;
}

/// Common imports from the owned libraries. Glob this in to pull the everyday items of
/// whatever features are enabled — `use rsl::prelude::*;`. Blessed externals have their own
/// prelude in `deps::prelude`.
pub mod prelude {
    #[cfg(feature = "codec")]
    #[doc(no_inline)]
    pub use crate::codec;

    #[cfg(feature = "crypto")]
    #[doc(no_inline)]
    pub use crate::crypto;

    #[cfg(feature = "legacy-crypto")]
    #[doc(no_inline)]
    pub use crate::crypto_legacy;

    #[cfg(feature = "pki")]
    #[doc(no_inline)]
    pub use crate::{asn1, pki, x509};

    #[cfg(feature = "compression")]
    #[doc(no_inline)]
    pub use crate::compression;

    #[cfg(feature = "error-correction")]
    #[doc(no_inline)]
    pub use crate::error_correction;
}
