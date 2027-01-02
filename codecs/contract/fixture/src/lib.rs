//! Publication roots compiled with renamed dependencies and no direct schema dependency.
#![no_std]
#![forbid(unsafe_code)]

use published::contract;
use wire::{
    Cases,
    Input::{Number, String},
    codec,
};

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
pub fn catalog() -> [published::Descriptor; 12] {
    [
        EventContract::descriptor(),
        DelayContract::descriptor(),
        LocalContract::descriptor(),
        BatchEventContract::descriptor(),
        AlertEventContract::descriptor(),
        ArchivedBatchContract::descriptor(),
        UpdateContract::descriptor(),
        UserIdContract::descriptor(),
        PayloadContract::descriptor(),
        StatusContract::descriptor(),
        LabelContract::descriptor(),
        TargetContract::descriptor(),
    ]
}

extern crate alloc;
use alloc::vec::Vec;
use published::schema::Schema;

/// Shared, unversioned nested definition.
#[codec(json)]
#[derive(Schema)]
pub struct Source {
    /// Originating device.
    #[field(id = 1)]
    pub id: u32,
}

/// Shared generic declaration.
#[codec(json)]
#[derive(Schema)]
pub struct Envelope<T> {
    /// Origin shared by all payload types.
    #[field(id = 1)]
    pub source: Source,

    /// Resolved per concrete use.
    #[field(id = 2)]
    pub payload: T,
}

/// Recursive batch with a sibling after the cycle.
#[codec(json)]
#[derive(Schema)]
pub struct Batch {
    /// Nested batches, possibly empty.
    #[field(id = 1)]
    pub children: Vec<Self>,

    /// Declared count.
    #[field(id = 2)]
    pub count: u16,
}

/// Independently versioned JSON batch.
#[contract(version = 2)]
pub type BatchEvent = Envelope<Batch>;

/// Independently versioned scalar alert.
#[contract(version = 1)]
pub type AlertEvent = Envelope<u8>;

/// Same concrete type with a logical-only guarantee.
#[contract(version = 1, exclude(json))]
pub type ArchivedBatch = Envelope<Batch>;

/// Update protocol with distinct missing, null and present values.
#[contract(version = 1)]
#[codec(json)]
#[derive(Debug, PartialEq)]
pub struct Update {
    /// Optional display name.
    #[field(id = 1)]
    pub name: Option<alloc::string::String>,

    /// Missing leaves the actor alone. Null clears it.
    #[field(id = 2)]
    #[json(three_state)]
    pub actor: Option<Option<u32>>,

    /// Missing selects three attempts. Null disables retries.
    #[field(id = 3)]
    #[json(default = 3, omit_if_default)]
    pub retries: Option<Counter>,

    /// A required key with a nullable value.
    #[field(id = 4)]
    #[json(required)]
    pub source: Option<u32>,

    /// Both missing and null select zero.
    #[field(id = 5)]
    #[json(default = 0, null_as_default, omit_if_default)]
    pub delay: u16,
}

/// Stable domain identity with a checked integer conversion.
#[contract(version = 2)]
#[codec(via = u64, cases = USER_ID_CASES)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, published::schema::TryFrom)]
#[schema(min = 1)]
pub struct UserId(u64);

/// Pin the boundary, a normal conversion and the maximum wire value.
const USER_ID_CASES: Cases<UserId> = Cases::new()
    .reject(Number("0"))
    .accept(Number("1"), UserId(1))
    .accept_canonical(Number("7"), UserId(7), "7")
    .accept(Number("18446744073709551615"), UserId(u64::MAX));

impl From<UserId> for u64 {
    fn from(value: UserId) -> Self {
        value.0
    }
}

/// Shared physical storage with different JSON mappings.
#[contract(version = 1)]
#[codec(json)]
#[derive(Debug, PartialEq)]
pub struct Payload {
    /// Numeric byte list.
    #[field(id = 1)]
    pub values: Vec<u8>,

    /// Fixed binary identifier in lowercase hex.
    #[field(id = 2)]
    #[codec(bytes)]
    pub id: [u8; 4],

    /// A short mask is extended with zero bytes.
    #[field(id = 3)]
    #[codec(bytes, pad = 0)]
    #[json(base64)]
    pub mask: [u8; 4],

    /// Numeric samples with zero fill.
    #[field(id = 4)]
    #[codec(pad = 0)]
    pub samples: [u16; 4],
}

/// Adjacent-tag event with a lossless fallback.
#[contract(version = 1, forward = "exact", max_bytes = 98304)]
#[codec(json)]
#[derive(Debug, PartialEq)]
pub enum Status {
    /// Ready to work.
    #[variant(id = 1)]
    Ready,

    /// Completed count.
    #[variant(id = 2)]
    Count(u32),

    /// Named payload with its own field numbers.
    #[variant(id = 3)]
    Moved {
        /// Horizontal coordinate.
        #[field(id = 1)]
        x: u32,

        /// Vertical coordinate.
        #[field(id = 2)]
        y: u32,
    },

    /// Full unknown envelope.
    #[unknown]
    Unknown(wire::json::Unknown),
}

/// Borrowed label with optional escaped text.
#[codec(json)]
#[derive(Schema, Debug)]
pub struct Text<'a> {
    /// Strict view of input or scratch.
    #[field(id = 1)]
    pub name: &'a str,

    /// Owned only after unescaping.
    #[field(id = 2)]
    pub detail: alloc::borrow::Cow<'a, str>,
}

/// The static instantiation describes every borrowed use.
#[contract(version = 1, scratch)]
pub type Label = Text<'static>;

/// Both forms select the same payload, but only the keyed object is emitted.
#[published::contract(version = 2, closed)]
#[wire::codec(json, external, from_str, cases = TARGET_CASES)]
#[derive(Debug, PartialEq)]
pub enum Target {
    /// Integer in whole hertz.
    #[variant(id = 3, tag = "frequency")]
    Static(u32),

    /// Select a preset by number.
    #[variant(id = 1, tag = "preset")]
    Preset(u8),
}

impl core::str::FromStr for Target {
    type Err = core::num::ParseIntError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        input.parse().map(Self::Static)
    }
}

/// Alternate reader inputs and their independently specified meanings.
const TARGET_CASES: Cases<Target> = Cases::new()
    .accept(String("7"), Target::Static(7))
    .accept_canonical(String("007"), Target::Static(7), r#"{"frequency":7}"#)
    .accept(String("4294967295"), Target::Static(u32::MAX))
    .reject(String("4294967296"))
    .reject(String("bad"));
