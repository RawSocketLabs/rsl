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

/// A promise about the reader or the bytes emitted after reading.
///
/// ```
/// use contract::{Example, accept, canonical, reject};
///
/// enum Target { Static(u32) }
/// const CASES: &[Example<Target>] = &[
///     accept("007", Target::Static(7)),
///     canonical("007", r#"{"frequency":7}"#),
///     reject("bad"),
/// ];
/// ```
#[derive(Debug, PartialEq)]
pub enum Example<T> {
    /// Input and the decoded value it must produce.
    Accept(&'static str, T),

    /// Input that must fail conversion.
    Reject(&'static str),

    /// Input and the exact UTF-8 output of the JSON writer.
    Canonical(&'static str, &'static str),
}

/// Require the parser to accept these string contents as `expected`.
#[must_use]
pub const fn accept<T>(input: &'static str, expected: T) -> Example<T> {
    Example::Accept(input, expected)
}

/// Require the parser to reject these string contents with a conversion error.
#[must_use]
pub const fn reject<T>(input: &'static str) -> Example<T> {
    Example::Reject(input)
}

/// Require decoding `input` and re-encoding the result to produce exactly
/// `output`, including whitespace, key order and escaping.
#[must_use]
pub const fn canonical<T>(input: &'static str, output: &'static str) -> Example<T> {
    Example::Canonical(input, output)
}

/// A frozen example with the accepted value encoded as a JSON object.
pub type ParserExample = Example<String>;

/// Erased operations for a concrete parser. Only the examples enter history.
pub struct ParserExamples {
    /// Encode the declared expectations independently of the parser.
    pub freeze: fn() -> Result<Vec<ParserExample>, &'static str>,

    /// Compare a current or historical expectation with the compiled reader.
    pub verify: fn(&str, Option<&str>) -> Result<(), &'static str>,

    /// Compare the current writer's bytes with the declared output.
    pub canonical: fn(&str, &str) -> Result<(), &'static str>,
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
            .map(|case| match case {
                Example::Accept(input, value) => {
                    let bytes = encode(value).map_err(|_| "could not encode expectation")?;
                    let object = String::from_utf8(bytes).map_err(|_| "invalid JSON text")?;
                    Ok(accept(input, object))
                }
                Example::Reject(input) => Ok(reject(input)),
                Example::Canonical(input, output) => Ok(canonical(input, output)),
            })
            .collect()
    }
}
