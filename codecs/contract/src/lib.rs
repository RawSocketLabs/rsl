//! Typed publication roots. Storage and compatibility checks belong to host tools.
#![no_std]
#![forbid(unsafe_code)]

#[doc(hidden)]
pub use codec_examples::Reader as CaseReader;
pub use codec_examples::{
    Case, Cases, Example, Examples, Input, ParserExample, ParserExamples, accept, canonical, reject,
};

pub use contract_macros::contract;
pub use logical_schema as schema;

/// A published name and version with its compiled logical schema.
pub struct Descriptor {
    /// An alias publishes a separately named definition.
    pub alias: bool,

    /// Stable published name.
    pub name: &'static str,

    /// Explicit release number.
    pub version: u32,

    /// Preserve JSON semantically or byte-for-byte.
    pub forwarding: Option<&'static str>,

    /// Escaped borrowed strings use caller-provided storage.
    pub scratch: bool,

    /// Published JSON input capacity.
    pub max_bytes: Option<u64>,

    /// Root JSON parser, including replay support for earlier releases.
    pub examples: Option<ParserExamples>,

    /// All declared mappings remain inspectable, even when excluded.
    pub graph: schema::Graph,

    /// Wire promises for this publication. Empty means logical checks only.
    pub covered: &'static [schema::Representation],
}
