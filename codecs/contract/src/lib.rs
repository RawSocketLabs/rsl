//! Typed publication roots. Storage and compatibility checks belong to host tools.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
use alloc::{string::String, vec::Vec};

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

    /// Typed parser examples supplied by this declaration, if any.
    pub examples: Option<ParserExamples>,

    /// All declared mappings remain inspectable, even when excluded.
    pub graph: schema::Graph,

    /// Wire promises for this publication. Empty means logical checks only.
    pub covered: &'static [schema::Representation],
}

/// A parser input paired with its expected meaning or rejection.
///
/// ```
/// use contract::{Example, accept, reject};
///
/// const CASES: &[Example<u8>] = &[accept("007", 7), reject("256")];
/// assert_eq!(CASES, &[("007", Some(7)), ("256", None)]);
/// ```
pub type Example<T> = (&'static str, Option<T>);

/// Require the parser to accept these string contents as `expected`.
#[must_use]
pub const fn accept<T>(input: &'static str, expected: T) -> Example<T> {
    (input, Some(expected))
}

/// Require the parser to reject these string contents with a conversion error.
#[must_use]
pub const fn reject<T>(input: &'static str) -> Example<T> {
    (input, None)
}

/// A frozen example with the accepted value encoded as a JSON object.
pub type ParserExample = Example<String>;

/// Erased operations for a concrete parser. Only the examples enter history.
pub struct ParserExamples {
    /// Encode the declared expectations independently of the parser.
    pub freeze: fn() -> Result<Vec<ParserExample>, &'static str>,

    /// Compare a current or historical expectation with the compiled reader.
    pub verify: fn(&str, Option<&str>) -> Result<(), &'static str>,
}

impl ParserExamples {
    /// Glue for generated descriptors, keeping the codec in the publisher.
    #[doc(hidden)]
    pub fn encode<T, E>(
        cases: &[Example<T>],
        encode: impl Fn(&T) -> Result<Vec<u8>, E>,
    ) -> Result<Vec<ParserExample>, &'static str> {
        cases
            .iter()
            .map(|(input, value)| {
                let bytes = value
                    .as_ref()
                    .map(&encode)
                    .transpose()
                    .map_err(|_| "could not encode expectation")?;
                let object = bytes
                    .map(String::from_utf8)
                    .transpose()
                    .map_err(|_| "invalid JSON text")?;
                Ok((*input, object))
            })
            .collect()
    }
}
