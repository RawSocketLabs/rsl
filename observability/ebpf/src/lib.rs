//! Build, test and run Linux tracing applications.
//!
//! Use [`producer`] on a BPF target with no features. The host-side
//! contracts use `core` and `alloc`. Add `btf` for checked kernel layouts,
//! `build` for Cargo build scripts, `elf` for offline linking or `linux`
//! for mappings, readiness and ring fixtures. The `loader` feature includes
//! `elf` and `linux` and owns maps, verified programs and links.
//!
//! The `latency` example pairs entry and exit events from its own thread.
//! Start with the [application guide](https://github.com/RawSocketLabs/rsl/tree/main/observability/ebpf)
//! for building both halves and testing them in a disposable guest.

#![cfg_attr(
    not(any(feature = "linux", feature = "elf", feature = "build")),
    no_std
)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

#[cfg(not(target_arch = "bpf"))]
extern crate alloc;

/// The borrowed RSL BTF codec used by [`layout`].
#[cfg(feature = "btf")]
pub use btf;
#[cfg(feature = "btf")]
pub mod layout;

#[cfg(feature = "build")]
pub mod build;
pub mod counters;
#[cfg(not(target_arch = "bpf"))]
pub mod globals;
#[cfg(feature = "linux")]
pub mod mapping;
pub mod maps;
pub mod producer;
pub mod ring;
pub mod switch;
#[cfg(feature = "linux")]
pub mod testing;

#[cfg(feature = "elf")]
pub mod image;
#[cfg(feature = "loader")]
pub mod inspect;
#[cfg(feature = "loader")]
pub mod loader;
#[cfg(feature = "loader")]
pub mod program;
#[cfg(feature = "loader")]
mod sys;
