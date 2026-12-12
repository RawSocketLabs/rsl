//! The server's request for a client certificate.

// --- Workspace dependencies ---
use bnb::bin;

// --- Internal modules ---
use super::SignatureScheme;

/// The body of a `CertificateRequest` (RFC 5246 §7.4.4): the kinds of certificate, the
/// signature algorithms and the certificate authorities the server would accept.
///
/// Dual-use: every field is stored verbatim. The authorities are kept as the raw bytes of
/// their list, a sequence of DER distinguished names each behind a 16-bit length, because
/// nothing here interprets them.
//~ models rfc5246#7.4.4
#[bin(big, validate_counts, validate = CertificateRequest::check_wire_size)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CertificateRequest {
    /// The `ClientCertificateType` codes the server accepts.
    #[brw(count_prefix = u8)]
    pub certificate_types: Vec<u8>,

    /// The signature algorithms the server accepts, most preferred first.
    #[brw(size_prefix = u16)]
    pub supported_signature_algorithms: Vec<SignatureScheme>,

    /// The acceptable certificate authorities, uninterpreted.
    #[brw(count_prefix = u16)]
    pub certificate_authorities: Vec<u8>,
}

protocol_wire_builders::wire_builder!(CertificateRequestBuilder => CertificateRequest, bnb::BuilderError, build);

impl CertificateRequest {
    /// Check that the stored fields fit the wire layout.
    fn check_wire_size(&self) -> Result<(), &'static str> {
        super::list::check_pairs(self.supported_signature_algorithms.len())
    }
}
