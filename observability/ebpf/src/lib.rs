//! Plan and validate eBPF workloads before touching kernel state.
//!
//! The portable core uses only `core` and `alloc`. Enable `linux` for the
//! kernel interfaces or `aya` for the Linux loader and typed maps.

#![cfg_attr(not(feature = "linux"), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

extern crate alloc;

/// The borrowed RSL BTF codec used by [`layout`].
#[cfg(feature = "btf")]
pub use btf;
#[cfg(feature = "btf")]
pub mod layout;

pub mod counters;
pub mod globals;
#[cfg(feature = "linux")]
pub mod mapping;
pub mod maps;
pub mod ring;
pub mod switch;

#[cfg(feature = "aya")]
pub mod image;
#[cfg(feature = "aya")]
pub mod inspect;
#[cfg(feature = "aya")]
pub mod loader;
#[cfg(feature = "aya")]
pub mod program;
