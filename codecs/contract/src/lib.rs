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

/// Require the reader to accept this input as `expected`.
#[must_use]
pub const fn accept<T>(input: &'static str, expected: T) -> Example<T> {
    Example::Accept(input, expected)
}

/// Require the reader to reject this input with a conversion error.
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

/// A fixed-capacity list of parser checks, ready to use in `#[contract]`.
///
/// For unsigned conversions, inputs are JSON integer tokens. For external
/// enums they are unquoted string contents.
/// Capacity counts checks. An accepted value and its canonical output use two.
/// Exceeding capacity in a constant fails compilation.
///
/// ```
/// use contract::{Examples, accept, canonical};
///
/// const CASES: Examples<u32, 2> = Examples::new()
///     .accept_canonical("007", 7, r#"{"count":7}"#);
/// assert_eq!(CASES.as_slice(), &[accept("007", 7), canonical("007", r#"{"count":7}"#)]);
/// ```
///
/// ```compile_fail
/// use contract::Examples;
/// const TOO_SMALL: Examples<u32, 1> = Examples::new()
///     .accept_canonical("007", 7, r#"{"count":7}"#);
/// ```
#[must_use]
pub struct Examples<T, const N: usize = 16> {
    /// Only the initialized prefix is exposed. Remaining slots hold empty rejections.
    cases: [Example<T>; N],

    /// Number of checks in declaration order.
    len: usize,
}

impl<T, const N: usize> Examples<T, N> {
    /// Start an empty list without allocating or requiring `T: Copy`.
    pub const fn new() -> Self {
        Self {
            cases: [const { reject("") }; N],
            len: 0,
        }
    }

    const fn push(mut self, case: Example<T>) -> Self {
        assert!(self.len < N, "contract example capacity exceeded");

        // Rust 1.85 cannot drop a generic Example<T> in const evaluation.
        // This slot always holds reject(""), so there is no payload to drop.
        let empty = core::mem::replace(&mut self.cases[self.len], case);
        core::mem::forget(empty);
        self.len += 1;
        self
    }

    /// Require the decoded value to equal `expected`.
    ///
    /// # Panics
    /// Panics if the list is full.
    pub const fn accept(self, input: &'static str, expected: T) -> Self {
        self.push(accept(input, expected))
    }

    /// Require the parser to reject the input.
    ///
    /// # Panics
    /// Panics if the list is full.
    pub const fn reject(self, input: &'static str) -> Self {
        self.push(reject(input))
    }

    /// Require exact writer bytes after decoding the input.
    ///
    /// # Panics
    /// Panics if the list is full.
    pub const fn canonical(self, input: &'static str, output: &'static str) -> Self {
        self.push(canonical(input, output))
    }

    /// Check both the decoded value and the exact bytes emitted for this input.
    ///
    /// # Panics
    /// Panics if fewer than two slots remain.
    pub const fn accept_canonical(
        self,
        input: &'static str,
        expected: T,
        output: &'static str,
    ) -> Self {
        self.accept(input, expected).canonical(input, output)
    }

    /// Borrow the declared checks in order.
    #[must_use]
    pub const fn as_slice(&self) -> &[Example<T>] {
        self.cases.split_at(self.len).0
    }
}

impl<T, const N: usize> Default for Examples<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const N: usize> AsRef<[Example<T>]> for Examples<T, N> {
    fn as_ref(&self) -> &[Example<T>] {
        self.as_slice()
    }
}

/// A frozen example with the expected logical integer or external JSON object.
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
