//! Publication roots compiled with renamed dependencies and no direct schema dependency.
#![no_std]
#![forbid(unsafe_code)]

use published::contract;
use wire::codec;

/// Exercise compiler-selected implementations through a type alias.
pub type Counter = u32;

/// Initial contract for the compatibility fixture.
#[contract(version = 1)]
#[codec(json)]
#[derive(Debug, PartialEq)]
pub struct Event {
    /// Stable identity despite a different Rust name.
    #[field(id = 1)]
    #[json(name = "id", required)]
    pub event_id: u64,

    /// Missing keys retain the initial retry policy.
    #[field(id = 2)]
    #[json(default = 3)]
    pub retries: Counter,
}

/// Logical unit with no codec.
#[contract(version = 2, name = "Interval")]
pub struct Delay {
    /// Delay in milliseconds.
    #[field(id = 1, unit = "ms")]
    pub duration: u32,
}

/// Locally available JSON outside publication coverage.
#[contract(version = 1, exclude(json))]
#[codec(json)]
pub struct Local {
    /// Local identifier.
    #[field(id = 1)]
    pub id: u32,
}

/// Explicit list of typed publication roots for a host exporter.
#[must_use]
pub fn catalog() -> [published::Descriptor; 3] {
    [
        EventContract::descriptor(),
        DelayContract::descriptor(),
        LocalContract::descriptor(),
    ]
}
