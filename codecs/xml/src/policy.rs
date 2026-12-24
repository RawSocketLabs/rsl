//! Policy defaults, explicit overrides and reusable document decoders.
use crate::{Config, DecodeError, Decoded, Limits, Reader, XmlDecode, XmlElement};
use core::marker::PhantomData;

/// Treatment of unmatched attributes or child elements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExtensionPolicy {
    /// Validate and discard.
    #[default]
    Ignore,

    /// Index and retain at the original owner.
    Preserve,

    /// Fail on the first unmatched name.
    Deny,
}

/// Information retained beyond the domain value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fidelity {
    /// Encode using the model's normal spelling.
    #[default]
    Semantic,

    /// Retain modeled spelling, prefixes and order.
    Preserved,

    /// Replay the complete validated input, including ignored content.
    Exact,
}

/// Unset options inherit from the surrounding element.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Policy {
    /// Attribute override.
    pub attributes: Option<ExtensionPolicy>,

    /// Child override.
    pub elements: Option<ExtensionPolicy>,

    /// Requested representation.
    pub fidelity: Option<Fidelity>,
}
impl Policy {
    pub(crate) const EMPTY: Self = Self {
        attributes: None,
        elements: None,
        fidelity: None,
    };
    pub(crate) fn overlay(self, other: Self) -> Self {
        Self {
            attributes: other.attributes.or(self.attributes),
            elements: other.elements.or(self.elements),
            fidelity: other.fidelity.or(self.fidelity),
        }
    }

    pub(crate) fn retains(self) -> bool {
        self.attributes == Some(ExtensionPolicy::Preserve)
            || self.elements == Some(ExtensionPolicy::Preserve)
            || self.fidelity.unwrap_or_default() != Fidelity::Semantic
    }
}

macro_rules! settings {
    () => {
        /// Set both unknown-name policies.
        pub const fn extensions(self, policy: ExtensionPolicy) -> Self {
            self.unknown_attributes(policy).unknown_elements(policy)
        }
        /// Override unmatched attribute handling.
        pub const fn unknown_attributes(mut self, policy: ExtensionPolicy) -> Self {
            self.policy.attributes = Some(policy);
            self
        }
        /// Override unmatched child handling.
        pub const fn unknown_elements(mut self, policy: ExtensionPolicy) -> Self {
            self.policy.elements = Some(policy);
            self
        }
        /// Set the retention level.
        pub const fn fidelity(mut self, fidelity: Fidelity) -> Self {
            self.policy.fidelity = Some(fidelity);
            self
        }
    };
}
impl Config {
    settings!();
}

/// Reusable document settings. Each decode creates an independent reader.
#[derive(Clone, Copy, Debug, Default)]
pub struct Decoder {
    /// Document-wide policy overrides.
    pub(crate) policy: Policy,

    /// Parser resource bounds.
    pub(crate) limits: Limits,

    /// Optional limit on captured entries.
    max_extensions: Option<usize>,
}

/// Builder optionally bound to a target by the generated `T::decoder()`.
#[derive(Debug)]
#[must_use]
pub struct DecoderBuilder<T = ()> {
    /// Document-wide policy overrides.
    policy: Policy,

    /// Parser resource bounds.
    limits: Limits,

    /// Optional limit on captured entries.
    max_extensions: Option<usize>,

    /// Bind a generated decoder without owning a value.
    target: PhantomData<fn() -> T>,
}

impl Decoder {
    /// Configure an unbound decoder.
    pub fn builder() -> DecoderBuilder {
        DecoderBuilder::new()
    }

    /// Decode one complete document without retaining metadata.
    /// # Errors
    /// Reports invalid XML, mapping errors and retention conflicts.
    pub fn decode_exact<'a, T: XmlDecode<'a> + XmlElement>(
        &self,
        input: &'a [u8],
    ) -> Result<T, DecodeError> {
        self.decode_frame(input, 0)
    }

    /// Decode a frame whose prefix has already passed XML character validation.
    pub(crate) fn decode_frame<'a, T: XmlDecode<'a> + XmlElement>(
        &self,
        input: &'a [u8],
        checked: usize,
    ) -> Result<T, DecodeError> {
        Reader::with_checked_prefix(input, self.limits, checked).document(self.policy, None, None)
    }

    /// Decode with path and byte offset diagnostics on failure.
    /// # Errors
    /// Reports the same errors as `decode_exact` with their source location.
    pub fn decode_located<'a, T: XmlDecode<'a> + XmlElement>(
        &self,
        input: &'a [u8],
    ) -> Result<T, crate::LocatedError> {
        let mut trace = crate::decode::Trace::default();
        Reader::with_limits(input, self.limits)
            .document(self.policy, None, Some(&mut trace))
            .map_err(|e| trace.error(e))
    }

    /// Capture with path and byte offset diagnostics on failure.
    /// # Errors
    /// Reports the same errors as `capture_exact` with their source location.
    pub fn capture_located<'a, T: XmlDecode<'a> + XmlElement>(
        &self,
        input: &'a [u8],
    ) -> Result<Decoded<'a, T>, crate::LocatedError> {
        let mut trace = crate::decode::Trace::default();
        let mut capture = crate::capture::Capture::new(self.max_extensions.unwrap_or(100_000));
        let value = Reader::with_limits(input, self.limits)
            .document(self.policy, Some(&mut capture), Some(&mut trace))
            .map_err(|e| trace.error(e))?;
        Ok(capture.finish(value, input))
    }

    /// Decode one complete document with metadata.
    /// # Errors
    /// Reports invalid XML and mapping errors.
    pub fn capture_exact<'a, T: XmlDecode<'a> + XmlElement>(
        &self,
        input: &'a [u8],
    ) -> Result<Decoded<'a, T>, DecodeError> {
        let mut capture = crate::capture::Capture::new(self.max_extensions.unwrap_or(100_000));
        let value = Reader::with_limits(input, self.limits).document(
            self.policy,
            Some(&mut capture),
            None,
        )?;
        Ok(capture.finish(value, input))
    }
}

impl<T> DecoderBuilder<T> {
    #[doc(hidden)]
    pub fn new() -> Self {
        Self {
            policy: Policy::default(),
            limits: Limits::default(),
            max_extensions: None,
            target: PhantomData,
        }
    }
    settings!();

    /// Apply only the policy portion of a shared mapping.
    pub fn config(mut self, config: Config) -> Self {
        self.policy = config.policy.overlay(self.policy);
        self
    }
    /// Set all parser limits.
    pub const fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }
    /// Bound indexed attributes and child subtrees combined (default 100,000).
    pub const fn max_extensions(mut self, count: usize) -> Self {
        self.max_extensions = Some(count);
        self
    }
    /// Set maximum simultaneous open elements.
    pub const fn max_depth(mut self, depth: usize) -> Self {
        self.limits.depth = depth;
        self
    }
    fn settings(self) -> Result<Decoder, DecodeError> {
        if self.limits.depth == 0 || self.limits.elements == 0 || self.limits.bytes == 0 {
            return Err(DecodeError::InvalidLimits);
        }
        Ok(Decoder {
            policy: self.policy,
            limits: self.limits,
            max_extensions: self.max_extensions,
        })
    }
}

impl DecoderBuilder<()> {
    /// Build a decoder accepting a different target on each call.
    /// # Errors
    /// A document must allow at least one root element.
    pub fn build(self) -> Result<Decoder, DecodeError> {
        self.settings()
    }
}

impl<T: XmlElement> DecoderBuilder<T> {
    /// Build a reusable decoder bound to the original message type.
    /// # Errors
    /// A document must allow at least one root element.
    pub fn build(self) -> Result<TypedDecoder<T>, DecodeError> {
        Ok(TypedDecoder {
            decoder: self.settings()?,
            target: PhantomData,
        })
    }

    /// Decode the bound type with these settings.
    /// # Errors
    /// Reports invalid settings, input or retention conflicts.
    pub fn decode_exact<'a>(self, input: &'a [u8]) -> Result<T, DecodeError>
    where
        T: XmlDecode<'a> + XmlElement,
    {
        self.build()?.decode_exact(input)
    }
    /// Capture the bound type with these settings.
    /// # Errors
    /// Reports invalid settings or input.
    pub fn capture_exact<'a>(self, input: &'a [u8]) -> Result<Decoded<'a, T>, DecodeError>
    where
        T: XmlDecode<'a> + XmlElement,
    {
        self.build()?.capture_exact(input)
    }
}
impl<T> Default for DecoderBuilder<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Reusable settings bound by `T::decoder().build()`. Use `Decoder::builder()`
/// for a decoder that accepts different message types.
///
#[cfg_attr(
    feature = "derive",
    doc = r#"
```compile_fail
# use xml::xml;
#[xml] struct Ping;
#[xml] struct Reset;
let decoder = Ping::decoder().build().unwrap();
let _: Reset = decoder.decode_exact(b"<Reset/>").unwrap();
```
"#
)]
#[derive(Debug)]
pub struct TypedDecoder<T> {
    /// Validated document settings.
    decoder: Decoder,

    /// No message is stored.
    target: PhantomData<fn() -> T>,
}
impl<T: XmlElement> TypedDecoder<T> {
    /// Decode the bound message.
    /// # Errors
    /// Reports invalid XML, mapping errors and retention conflicts.
    pub fn decode_exact<'a>(&self, input: &'a [u8]) -> Result<T, DecodeError>
    where
        T: XmlDecode<'a>,
    {
        self.decoder.decode_exact(input)
    }
    /// Capture the bound message and its metadata.
    /// # Errors
    /// Reports invalid XML and mapping errors.
    pub fn capture_exact<'a>(&self, input: &'a [u8]) -> Result<Decoded<'a, T>, DecodeError>
    where
        T: XmlDecode<'a>,
    {
        self.decoder.capture_exact(input)
    }
    /// Decode with source locations.
    /// # Errors
    /// Reports decoding failures with offsets and paths.
    pub fn decode_located<'a>(&self, input: &'a [u8]) -> Result<T, crate::LocatedError>
    where
        T: XmlDecode<'a>,
    {
        self.decoder.decode_located(input)
    }
    /// Capture with source locations.
    /// # Errors
    /// Reports decoding failures with offsets and paths.
    pub fn capture_located<'a>(
        &self,
        input: &'a [u8],
    ) -> Result<Decoded<'a, T>, crate::LocatedError>
    where
        T: XmlDecode<'a>,
    {
        self.decoder.capture_located(input)
    }
    /// Decode the first complete message.
    /// # Errors
    /// Reports incomplete input or decoding failure.
    pub fn decode_prefix<'a>(&self, input: &'a [u8]) -> Result<(T, &'a [u8]), DecodeError>
    where
        T: XmlDecode<'a>,
    {
        self.decoder.decode_prefix(input)
    }
    /// Reuse these settings for a stream whose message type is chosen per read.
    #[must_use]
    pub fn untyped_stream(&self) -> crate::Stream {
        self.decoder.stream()
    }
}
