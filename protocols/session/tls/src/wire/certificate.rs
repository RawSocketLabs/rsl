//! The certificate-chain handshake message.

// --- Workspace dependencies ---
use bnb::{bin, u24};

// --- Internal modules ---
use super::list::{read_list24, write_list24};

/// One certificate in a [`Certificate`] message: its DER bytes behind a 24-bit length
/// (RFC 5246 §7.4.2, `ASN.1Cert`). The bytes are not parsed here; `x509` does that.
#[bin(big, validate = Asn1Cert::check_wire_size)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Asn1Cert {
    /// The certificate's DER encoding, uninterpreted.
    #[brw(count_prefix = u24)]
    pub der: Vec<u8>,
}

protocol_wire_builders::wire_builder!(Asn1CertBuilder => Asn1Cert, bnb::BuilderError, build);

impl Asn1Cert {
    /// Check that the stored fields fit the wire layout.
    fn check_wire_size(&self) -> Result<(), &'static str> {
        bnb::u24::try_from(self.der.len()).map_err(|_| "der exceeds its wire length")?;
        Ok(())
    }
}

/// The body of a `Certificate` message: the sender's chain, its own certificate first
/// (RFC 5246 §7.4.2). Convert it into a [`PeerChain`](crate::PeerChain) to use the chain.
//~ models rfc5246#7.4.2
#[bin(big, validate = Certificate::check_wire_size)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Certificate {
    /// The chain, as sent.
    #[br(parse_with = read_list24)]
    #[bw(write_with = write_list24)]
    pub certificate_list: Vec<Asn1Cert>,
}

protocol_wire_builders::wire_builder!(CertificateBuilder => Certificate, bnb::BuilderError, build);

impl Certificate {
    /// Check that the stored fields fit the wire layout.
    fn check_wire_size(&self) -> Result<(), &'static str> {
        super::list::check_list_length(
            0xff_ffff,
            self.certificate_list
                .iter()
                .map(|cert| cert.der.len().saturating_add(3)),
        )
    }
}
