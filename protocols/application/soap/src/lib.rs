#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod error;
mod fault;
mod uri;
mod wire;

use alloc::{string::String, vec::Vec};
pub use error::Error;
pub use fault::{Fault, FaultCode, Reason};
use xml::{Limits, XmlDecode, XmlElement};

/// Namespace of the SOAP 1.2 envelope vocabulary.
pub const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";

/// A complete response. Local rejection is reported separately as [`Error`].
#[must_use = "handle the remote fault before committing a response"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply<T> {
    /// The single body entry matched the requested application type.
    Success(T),

    /// The service returned a SOAP Fault instead of application data.
    Fault(Fault),
}

impl<T> Reply<T> {
    /// Check a successful response once. A remote fault passes through unchanged.
    ///
    /// # Errors
    /// Returns [`Error::Response`] with the validator's reason.
    pub fn checked(
        self,
        validate: impl FnOnce(&T) -> Result<(), &'static str>,
    ) -> Result<Self, Error> {
        if let Self::Success(value) = &self {
            validate(value).map_err(Error::Response)?;
        }
        Ok(self)
    }
}

/// One explicitly recognized header block targeted at this receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header<H> {
    /// The service's typed interpretation of the block.
    pub value: H,

    /// Effective, absolute role URI, including the default ultimate receiver.
    pub role: String,

    /// Whether this node is required to process the block.
    pub must_understand: bool,

    /// The relay flag supplied by the sender. This receiver never forwards.
    pub relay: bool,
}

/// Decode one complete reply with the standard roles and no header handlers.
///
/// # Errors
/// Rejects invalid XML, unsupported mandatory headers, and replies outside the
/// single-entry profile. A remote fault is a successful [`Reply::Fault`].
pub fn decode<'de, T: XmlElement + XmlDecode<'de>>(wire: &'de [u8]) -> Result<Reply<T>, Error> {
    Receiver::new().decode(wire)
}

/// Reusable ultimate receiver. Default XML limits apply unless overridden.
#[derive(Debug, Clone, Default)]
pub struct Receiver<'a> {
    /// Additional role identifiers. The two built-in roles are implicit.
    roles: Vec<&'a str>,

    /// Bounds on the complete input, including ignored blocks and fault detail.
    limits: Limits,
}

impl<'a> Receiver<'a> {
    /// Assume the SOAP `next` and `ultimateReceiver` roles.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Assume an additional role, compared as an absolute URI string.
    /// The SOAP `none` role is never targeted, even if configured here.
    #[must_use]
    pub fn role(mut self, uri: &'a str) -> Self {
        self.roles.push(uri);
        self
    }

    /// Set XML resource bounds for a complete message.
    #[must_use]
    pub const fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Decode without declaring any understood header blocks.
    ///
    /// # Errors
    /// As for [`decode`], with this receiver's roles and limits.
    pub fn decode<'de, T: XmlElement + XmlDecode<'de>>(
        &self,
        wire: &'de [u8],
    ) -> Result<Reply<T>, Error> {
        self.decode_with::<T, wire::NoHeader>(wire, |_| Ok(()))
    }

    /// Process targeted header blocks, then decode one response or remote fault.
    ///
    /// `H` can be an XML enum. Only exact names declare understanding.
    /// The check receives every recognized targeted block in document order,
    /// even optional ones. It runs once on a valid header, including an empty
    /// list when there is no header. Enforce presence, cardinality, correlation
    /// and the semantics of every understood mandatory block here.
    ///
    /// Keep the check and XML model decoders side-effect free. The body or
    /// document suffix can still fail. Commit only after checking the result.
    ///
    /// # Errors
    /// As for [`Self::decode`]. An unhandled mandatory block prevents the
    /// check from running. A failing check returns [`Error::Header`] and
    /// prevents application or fault dispatch.
    pub fn decode_with<'de, T, H>(
        &self,
        wire: &'de [u8],
        check: impl FnOnce(&[Header<H>]) -> Result<(), &'static str>,
    ) -> Result<Reply<T>, Error>
    where
        T: XmlElement + XmlDecode<'de>,
        H: XmlElement + XmlDecode<'de>,
    {
        wire::receive(self, wire, check)
    }
}
