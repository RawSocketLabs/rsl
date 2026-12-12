// --- Standard library ---
use std::fmt::Display;

// --- Workspace dependencies ---
use bnb::{BuilderError, NormalizeEnumAliases, bin};
use thiserror::Error;

// --- Internal modules ---
use super::{AuthMethod, VERSION};

const MAX_METHODS: usize = u8::MAX as usize;

/// Reasons a method offer cannot be used for negotiation.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
enum ValidationError {
    /// The client offered zero methods.
    #[error("at least one authentication method is required")]
    EmptyMethods,

    /// The count exceeds the one-byte wire limit.
    #[error("authentication method count {count} exceeds {MAX_METHODS}")]
    TooManyMethods {
        /// Number of methods in the proposed offer.
        count: usize,
    },

    /// The offer contains the server-only rejection marker.
    #[error("no-acceptable-methods cannot be offered by a client")]
    NoAcceptableMethod,
}

/// A client method-negotiation request: `VER`, `NMETHODS`, `METHODS` (RFC 1928 §3).
///
/// The checked builder requires at least one selectable method. Decoding remains permissive, while the
/// encoded method count is always derived and overflow-checked.
//~ models rfc1928#3 part="client method negotiation request"
#[bin(big)]
#[builder(custom_build)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MethodRequest {
    /// The protocol version. The builder defaults to [`VERSION`].
    #[reserved_with(VERSION)]
    pub version: u8,

    /// Authentication methods offered by the client, in wire order.
    #[brw(count_prefix = u8)]
    pub methods: Vec<AuthMethod>,
}

protocol_wire_builders::wire_builder!(MethodRequestBuilder => MethodRequest, BuilderError, assemble, check_width);

impl From<ValidationError> for BuilderError {
    fn from(error: ValidationError) -> Self {
        Self::invalid(error.to_string())
    }
}

impl MethodRequestBuilder {
    /// Build a compliant method offer.
    ///
    /// # Errors
    /// Returns an error for missing fields or invalid method offer.
    pub fn build(self) -> Result<MethodRequest, BuilderError> {
        let value = self.assemble()?;
        value.check_methods()?;
        Ok(value)
    }
}

impl MethodRequest {
    /// Recheck the method offer after construction or mutation.
    ///
    /// # Errors
    /// Returns the first violation of the negotiation requirements.
    pub fn validate(&self) -> Result<(), impl Display> {
        self.check_methods()
    }

    /// Whether the current method offer meets negotiation requirements.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.validate().is_ok()
    }

    fn check_width(&self) -> Result<(), ValidationError> {
        let count = self.methods.len();
        if count > MAX_METHODS {
            return Err(ValidationError::TooManyMethods { count });
        }
        Ok(())
    }

    fn check_methods(&self) -> Result<(), ValidationError> {
        self.check_width()?;
        if self.methods.is_empty() {
            return Err(ValidationError::EmptyMethods);
        }
        self.methods
            .iter()
            .copied()
            .all(|method| method.into_normalized_enum_aliases() != AuthMethod::NoAcceptable)
            .then_some(())
            .ok_or(ValidationError::NoAcceptableMethod)
    }
}

/// A server method selection: `VER`, `METHOD` (RFC 1928 §3).
//~ models rfc1928#3 part="server method selection"
#[bin(big)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodSelection {
    /// The protocol version. The builder defaults to [`VERSION`].
    #[reserved_with(VERSION)]
    pub version: u8,

    /// The selected method, or [`AuthMethod::NoAcceptable`].
    pub method: AuthMethod,
}

protocol_wire_builders::wire_builder!(MethodSelectionBuilder => MethodSelection, bnb::BuilderError, build);

impl MethodSelection {
    /// Check the response version and the client's single explicitly offered method.
    pub(crate) fn check_offered(self, offered: AuthMethod) -> Result<(), crate::error::Error> {
        // --- Internal modules ---
        use crate::error::Error;

        super::validation::version(self.version, VERSION)?;
        match self.method {
            AuthMethod::NoAcceptable => Err(Error::NoAcceptableMethod),
            method if method == offered => Ok(()),
            method => Err(Error::UnexpectedMethod(method)),
        }
    }
}
