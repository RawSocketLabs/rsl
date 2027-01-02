//! Shared case declarations and parser callbacks. Applications use the codec re-exports.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
use alloc::{string::String, vec::Vec};

/// Codec-generated JSON reader retained even when a release declares no new examples.
#[doc(hidden)]
pub trait JsonParser {
    /// Only the frozen values enter a snapshot.
    const PARSER: ParserExamples;
}

/// JSON input before the reader converts it to a domain value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input<'a> {
    /// One unsigned integer token, without JSON quotes.
    Number(&'a str),

    /// Decoded string contents. The codec adds JSON quotes and escaping.
    String(&'a str),
}

/// Input forms accepted by a generated reader.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum Reader {
    /// Unsigned conversion.
    Number,

    /// External enum with alternate string input.
    String,

    /// Unsigned conversion with alternate string input.
    Both,
}

/// Input used by the typed builder or the original implicit-input list.
#[doc(hidden)]
pub trait CaseInput: Copy {
    /// Placeholder for unused slots.
    const EMPTY: Self;

    /// Resolve legacy inputs and reject unsupported cases.
    fn for_reader(self, reader: Reader) -> Result<Input<'static>, &'static str>;
}

impl CaseInput for Input<'static> {
    const EMPTY: Self = Self::String("");

    fn for_reader(self, reader: Reader) -> Result<Self, &'static str> {
        match (self, reader) {
            (Self::Number(_), Reader::String) => Err("FromStr cases require Input::String"),
            (Self::String(_), Reader::Number) => {
                Err("unsigned conversion cases require Input::Number")
            }
            _ => Ok(self),
        }
    }
}

impl CaseInput for &'static str {
    const EMPTY: Self = "";

    fn for_reader(self, reader: Reader) -> Result<Input<'static>, &'static str> {
        Ok(match reader {
            Reader::String => Input::String(self),
            Reader::Number | Reader::Both => Input::Number(self),
        })
    }
}

/// One explicit behavioral promise.
pub type Case<T> = Example<T, Input<'static>>;

/// A promise about the reader or the bytes emitted after reading.
///
/// ```
/// use codec_examples::{Example, accept, canonical, reject};
///
/// enum Target { Static(u32) }
/// const CASES: &[Example<Target>] = &[
///     accept("007", Target::Static(7)),
///     canonical("007", r#"{"frequency":7}"#),
///     reject("bad"),
/// ];
/// ```
#[derive(Debug, PartialEq)]
pub enum Example<T, I = &'static str> {
    /// Input and the decoded value it must produce.
    Accept(I, T),

    /// Input that must fail conversion.
    Reject(I),

    /// Input and the exact UTF-8 output of the JSON writer.
    Canonical(I, &'static str),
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

/// Fixed-capacity behavioral cases for `#[codec(..., cases = CASES)]`.
/// A paired acceptance and canonical check uses two slots.
///
/// ```
/// use codec_examples::{Cases, Input::{Number, String}};
///
/// const IDS: Cases<u32, 2> = Cases::new().accept_canonical(Number("7"), 7, "7");
/// const LABELS: Cases<u32> = Cases::new().reject(String("bad"));
/// assert_eq!(IDS.as_slice().len(), 2);
/// ```
///
/// ```compile_fail
/// use codec_examples::{Cases, Input::Number};
/// const TOO_SMALL: Cases<u32, 1> = Cases::new().accept_canonical(Number("7"), 7, "7");
/// ```
pub type Cases<T, const N: usize = 16> = CaseList<T, Input<'static>, N>;

/// Original builder with the input kind inferred from the reader.
pub type Examples<T, const N: usize = 16> = CaseList<T, &'static str, N>;

/// Shared storage for explicit and legacy cases.
#[doc(hidden)]
#[must_use]
pub struct CaseList<T, I, const N: usize> {
    /// Only the initialized prefix is exposed. Remaining slots hold empty rejections.
    cases: [Example<T, I>; N],

    /// Number of checks in declaration order.
    len: usize,
}

impl<T, I: CaseInput, const N: usize> CaseList<T, I, N> {
    /// Start an empty list without allocating or requiring `T: Copy`.
    pub const fn new() -> Self {
        Self {
            cases: [const { Example::Reject(I::EMPTY) }; N],
            len: 0,
        }
    }

    const fn push(mut self, case: Example<T, I>) -> Self {
        assert!(self.len < N, "contract case capacity exceeded");

        // Rust 1.85 cannot drop a generic Example<T, I> in const evaluation.
        // This slot always holds Example::Reject(I::EMPTY), so there is no payload to drop.
        let empty = core::mem::replace(&mut self.cases[self.len], case);
        core::mem::forget(empty);
        self.len += 1;
        self
    }

    /// Require the decoded value to equal `expected`.
    ///
    /// # Panics
    /// Panics if the list is full.
    pub const fn accept(self, input: I, expected: T) -> Self {
        self.push(Example::Accept(input, expected))
    }

    /// Require the parser to reject the input.
    ///
    /// # Panics
    /// Panics if the list is full.
    pub const fn reject(self, input: I) -> Self {
        self.push(Example::Reject(input))
    }

    /// Require exact writer bytes after decoding the input.
    ///
    /// # Panics
    /// Panics if the list is full.
    pub const fn canonical(self, input: I, output: &'static str) -> Self {
        self.push(Example::Canonical(input, output))
    }

    /// Check both the decoded value and the exact bytes emitted for this input.
    ///
    /// # Panics
    /// Panics if fewer than two slots remain.
    pub const fn accept_canonical(self, input: I, expected: T, output: &'static str) -> Self {
        self.accept(input, expected).canonical(input, output)
    }

    /// Borrow the declared checks in order.
    #[must_use]
    pub const fn as_slice(&self) -> &[Example<T, I>] {
        self.cases.split_at(self.len).0
    }
}

impl<T, I: CaseInput, const N: usize> Default for CaseList<T, I, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, I: CaseInput, const N: usize> AsRef<[Example<T, I>]> for CaseList<T, I, N> {
    fn as_ref(&self) -> &[Example<T, I>] {
        self.as_slice()
    }
}

/// A frozen example with the expected logical integer or external JSON object.
pub type ParserExample = Case<String>;

/// Erased operations for a concrete parser. Only the examples enter history.
#[derive(Clone, Copy)]
pub struct ParserExamples {
    /// Encode the declared expectations independently of the parser.
    pub freeze: fn() -> Result<Vec<ParserExample>, &'static str>,

    /// Compare a current or historical expectation with the compiled reader.
    pub verify: fn(Input<'_>, Option<&str>) -> Result<(), &'static str>,

    /// Compare the current writer's bytes with the declared output.
    pub canonical: fn(Input<'_>, &str) -> Result<(), &'static str>,
}

impl ParserExamples {
    /// Preserve the input kind when erasing the expected domain type.
    #[doc(hidden)]
    pub fn encode_cases<T, E, I: CaseInput>(
        cases: &[Example<T, I>],
        reader: Reader,
        encode: impl Fn(&T) -> Result<Vec<u8>, E>,
    ) -> Result<Vec<ParserExample>, &'static str> {
        cases
            .iter()
            .map(|case| match case {
                Example::Accept(input, value) => {
                    let input = input.for_reader(reader)?;
                    let bytes = encode(value).map_err(|_| "could not encode expectation")?;
                    let object = String::from_utf8(bytes).map_err(|_| "invalid JSON text")?;
                    Ok(Example::Accept(input, object))
                }
                Example::Reject(input) => Ok(Example::Reject(input.for_reader(reader)?)),
                Example::Canonical(input, output) => {
                    Ok(Example::Canonical(input.for_reader(reader)?, output))
                }
            })
            .collect()
    }
}
