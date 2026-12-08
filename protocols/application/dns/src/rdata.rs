//! Typed record data (RDATA), dispatched by [`RType`].
//!
//! The common record types get structured variants; every other type — including the
//! DNSSEC family and anything unregistered — is preserved as [`RData::Custom`] raw bytes
//! rather than misparsed (the dual-use rule: never reject or corrupt representable input).

use crate::builder::field_builder;
use crate::error::DnsError;
use crate::name::Name;
use crate::record::RType;
use bnb::{WireLen, bin};
use std::net::{Ipv4Addr, Ipv6Addr};

/// The SOA (Start Of Authority) record data (RFC 1035 §3.3.13).
#[bin(big, no_builder)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Soa {
    /// The primary name server for the zone.
    #[brw(variable)]
    #[bw(write_with = crate::name::write_name_uncompressed)]
    pub mname: Name,

    /// The mailbox of the zone administrator.
    #[brw(variable)]
    #[bw(write_with = crate::name::write_name_uncompressed)]
    pub rname: Name,

    /// The zone serial number.
    pub serial: u32,

    /// Refresh interval (seconds).
    pub refresh: u32,

    /// Retry interval (seconds).
    pub retry: u32,

    /// Expire interval (seconds).
    pub expire: u32,

    /// Minimum / negative-caching TTL (seconds).
    pub minimum: u32,
}

/// The MX (mail exchange) record data (RFC 1035 §3.3.9).
#[bin(big, no_builder)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mx {
    /// Preference (lower is preferred).
    pub preference: u16,

    /// The mail-exchange host.
    #[brw(variable)]
    #[bw(write_with = crate::name::write_name_uncompressed)]
    pub exchange: Name,
}

field_builder!(
    Mx,
    MxBuilder,
    required {
        preference: u16,
        exchange: Name
    },
    defaults {}
);
field_builder!(
    Soa,
    SoaBuilder,
    required {
        mname: Name,
        rname: Name,
        serial: u32,
        refresh: u32,
        retry: u32,
        expire: u32,
        minimum: u32
    },
    defaults {}
);

impl Mx {
    fn check_structure(&self) -> crate::Result<()> {
        self.exchange.check_structure()
    }

    /// Validate the mail exchange name.
    ///
    /// # Errors
    /// Returns the exchange name's validation error.
    pub fn validate(&self) -> crate::Result<()> {
        self.exchange.validate()
    }
}

impl Soa {
    fn check_structure(&self) -> crate::Result<()> {
        self.mname.check_structure()?;
        self.rname.check_structure()
    }

    /// Validate the primary server and responsible mailbox names.
    ///
    /// # Errors
    /// Returns the first name validation error.
    pub fn validate(&self) -> crate::Result<()> {
        self.mname.validate()?;
        self.rname.validate()
    }
}

impl MxBuilder {
    /// Parse and set the mail-exchange host.
    ///
    /// # Errors
    /// Returns an error if the name is invalid.
    pub fn exchange_str(self, name: &str) -> Result<Self, crate::DnsError> {
        Ok(self.exchange(name.parse()?))
    }
}

impl SoaBuilder {
    /// Parse and set the primary name server.
    ///
    /// # Errors
    /// Returns an error if the name is invalid.
    pub fn mname_str(self, name: &str) -> Result<Self, crate::DnsError> {
        Ok(self.mname(name.parse()?))
    }

    /// Parse and set the administrator mailbox name.
    ///
    /// # Errors
    /// Returns an error if the name is invalid.
    pub fn rname_str(self, name: &str) -> Result<Self, crate::DnsError> {
        Ok(self.rname(name.parse()?))
    }
}

/// Typed record data, selected by the owning record's [`RType`].
///
/// Length-driven and unknown variants use `rdlength` (passed as context). Unmatched
/// types land in [`RData::Custom`], carrying the type and the raw bytes.
//~ models rfc1035#3.3 part="Standard RR RDATA formats"
#[bin(big, ctx(rtype: RType, rdlength: WireLen<u16>), tag = rtype)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RData {
    /// An IPv4 host address (A).
    #[bin(tag = RType::A)]
    A(
        #[br(map = |x: u32| Ipv4Addr::from(x))]
        #[bw(map = |a: &Ipv4Addr| u32::from(*a))]
        Ipv4Addr,
    ),

    /// An IPv6 host address (AAAA).
    #[bin(tag = RType::AAAA)]
    Aaaa(
        #[br(map = |x: u128| Ipv6Addr::from(x))]
        #[bw(map = |a: &Ipv6Addr| u128::from(*a))]
        Ipv6Addr,
    ),

    /// An authoritative name server (NS).
    #[bin(tag = RType::NS)]
    Ns(
        #[brw(variable)]
        #[bw(write_with = crate::name::write_name_uncompressed)]
        Name,
    ),

    /// The canonical name for an alias (CNAME).
    #[bin(tag = RType::CNAME)]
    Cname(
        #[brw(variable)]
        #[bw(write_with = crate::name::write_name_uncompressed)]
        Name,
    ),

    /// A domain-name pointer (PTR).
    #[bin(tag = RType::PTR)]
    Ptr(
        #[brw(variable)]
        #[bw(write_with = crate::name::write_name_uncompressed)]
        Name,
    ),

    /// Start of a zone of authority (SOA).
    #[bin(tag = RType::SOA)]
    Soa(#[brw(variable)] Soa),

    /// A mail exchange (MX).
    #[bin(tag = RType::MX)]
    Mx(#[brw(variable)] Mx),

    /// Text strings (TXT) — kept as raw RDATA bytes (one or more length-prefixed
    /// character-strings; split with [`RData::txt_strings`]).
    #[bin(tag = RType::TXT)]
    Txt {
        /// The raw RDATA bytes.
        #[br(count = rdlength.to_count())]
        bytes: Vec<u8>,
    },

    /// A service locator (SRV, RFC 2782): priority, weight, port, then the target host
    /// as raw bytes (a domain name that may itself be compressed — kept raw here).
    //~ models rfc2782 part="SRV RR — priority/weight/port/target"
    #[bin(tag = RType::SRV)]
    Srv {
        /// Priority (lower is preferred).
        priority: u16,

        /// Weight for records of equal priority.
        weight: u16,

        /// The service port.
        port: u16,

        /// The target host, as raw RDATA bytes (`rdlength - 6`). `saturating_sub` keeps a
        /// malformed `rdlength < 6` from underflow-panicking on untrusted input (it reads
        /// zero target bytes and the trailing-bytes check flags the inconsistency).
        #[br(count = rdlength.to_count().saturating_sub(6))]
        target: Vec<u8>,
    },

    /// A Certification Authority Authorization record (CAA, RFC 8659).
    //~ models rfc8659#4.1 part="CAA RR — flags/tag/value"
    #[bin(tag = RType::CAA)]
    Caa {
        /// The flags byte (bit 7 = issuer-critical).
        flags: u8,

        /// The length of the `tag` field.
        tag_length: u8,

        /// The property tag (ASCII), `tag_length` bytes.
        #[br(count = tag_length)]
        tag: Vec<u8>,

        /// The property value, `rdlength - tag_length - 2` bytes. `saturating_sub` keeps a
        /// malformed `tag_length`/`rdlength` (attacker-controlled) from underflow-panicking.
        #[br(count = rdlength
            .to_count()
            .saturating_sub(usize::from(tag_length))
            .saturating_sub(2))]
        value: Vec<u8>,
    },

    /// EDNS(0) OPT pseudo-record RDATA — raw option bytes (RFC 6891). The OPT record's
    /// header fields live in the enclosing record's CLASS/TTL; see the EDNS view.
    //~ models rfc6891#6.1 part="OPT pseudo-RR RDATA"
    #[bin(tag = RType::OPT)]
    Opt {
        /// The raw concatenated EDNS options.
        #[br(count = rdlength.to_count())]
        bytes: Vec<u8>,
    },

    /// Any other record type — the raw RDATA bytes, tagged with the type. The dual-use
    /// fallback: unknown/DNSSEC/exotic records are preserved exactly, never misparsed.
    #[catch_all]
    Custom {
        /// The record type that was not structurally decoded.
        rtype: RType,

        /// The raw RDATA bytes.
        #[br(count = rdlength.to_count())]
        bytes: Vec<u8>,
    },
}

impl RData {
    /// Check the wire widths of payloads with caller-sized byte fields.
    pub(crate) fn check_wire_limits(&self) -> Result<(), DnsError> {
        let len = match self {
            Self::Txt { bytes } | Self::Opt { bytes } | Self::Custom { bytes, .. } => bytes.len(),
            Self::Srv { target, .. } => 6 + target.len(),
            Self::Caa { tag, value, .. } => {
                WireLen::<u8>::auto().resolve_count(tag.len())?;
                2 + tag.len() + value.len()
            }

            Self::A(_) | Self::Aaaa(_) => return Ok(()),
            Self::Ns(name) | Self::Cname(name) | Self::Ptr(name) => return name.check_structure(),
            Self::Mx(mx) => return mx.exchange.check_structure(),
            Self::Soa(soa) => {
                soa.mname.check_structure()?;
                return soa.rname.check_structure();
            }
        };
        WireLen::<u16>::auto().resolve_count(len)?;
        Ok(())
    }

    /// Typed names in their wire order; opaque payloads never supply pointer targets.
    pub(crate) fn names(&self) -> impl Iterator<Item = &Name> {
        let names = match self {
            Self::Ns(n) | Self::Cname(n) | Self::Ptr(n) => [Some(n), None],
            Self::Mx(mx) => [Some(&mx.exchange), None],
            Self::Soa(soa) => [Some(&soa.mname), Some(&soa.rname)],
            _ => [None, None],
        };
        names.into_iter().flatten()
    }

    /// Typed names in their wire order; opaque payloads never supply pointer targets.
    pub(crate) fn names_mut(&mut self) -> impl Iterator<Item = &mut Name> {
        let names = match self {
            Self::Ns(n) | Self::Cname(n) | Self::Ptr(n) => [Some(n), None],
            Self::Mx(mx) => [Some(&mut mx.exchange), None],
            Self::Soa(soa) => [Some(&mut soa.mname), Some(&mut soa.rname)],
            _ => [None, None],
        };
        names.into_iter().flatten()
    }

    /// RDATA length using the supplied measurement for each name field.
    pub(crate) fn len_with(&self, measure: fn(&Name) -> usize) -> usize {
        match self {
            Self::A(_) => 4,
            Self::Aaaa(_) => 16,
            Self::Ns(n) | Self::Cname(n) | Self::Ptr(n) => measure(n),
            Self::Mx(mx) => 2 + measure(&mx.exchange),
            Self::Soa(soa) => 20 + measure(&soa.mname) + measure(&soa.rname),
            Self::Txt { bytes } | Self::Opt { bytes } | Self::Custom { bytes, .. } => bytes.len(),
            Self::Srv { target, .. } => 6 + target.len(),
            Self::Caa { tag, value, .. } => 2 + tag.len() + value.len(),
        }
    }

    /// The record type corresponding to this data, preserving a custom type verbatim.
    #[must_use]
    pub fn record_type(&self) -> RType {
        match self {
            Self::A(_) => RType::A,
            Self::Aaaa(_) => RType::AAAA,
            Self::Ns(_) => RType::NS,
            Self::Cname(_) => RType::CNAME,
            Self::Ptr(_) => RType::PTR,
            Self::Soa(_) => RType::SOA,
            Self::Mx(_) => RType::MX,
            Self::Txt { .. } => RType::TXT,
            Self::Srv { .. } => RType::SRV,
            Self::Caa { .. } => RType::CAA,
            Self::Opt { .. } => RType::OPT,
            Self::Custom { rtype, .. } => *rtype,
        }
    }

    /// For a [`RData::Txt`], split the raw bytes into their length-prefixed
    /// character-strings; `None` for any other variant.
    #[must_use]
    pub fn txt_strings(&self) -> Option<Vec<Vec<u8>>> {
        let RData::Txt { bytes } = self else {
            return None;
        };
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let len = usize::from(bytes[i]);
            i += 1;
            let end = (i + len).min(bytes.len());
            out.push(bytes[i..end].to_vec());
            i = end;
        }
        Some(out)
    }
}

/// Pure RDATA helpers — no wire codec.
#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn txt_strings_splits_length_prefixed_chunks() {
        let d = RData::Txt {
            bytes: vec![3, b'a', b'b', b'c', 2, b'h', b'i'],
        };
        assert_eq!(d.txt_strings(), Some(vec![b"abc".to_vec(), b"hi".to_vec()]));
        // Non-TXT variants have no character-strings.
        assert_eq!(RData::Ns(crate::Name::root()).txt_strings(), None);
    }
}

/// RDATA dispatch + variant codecs through the bnb `ctx`-tag seam.
#[cfg(test)]
mod component {
    use super::*;

    fn decode(rtype: RType, bytes: &[u8]) -> RData {
        let rdlength = WireLen::set(u16::try_from(bytes.len()).unwrap());
        let data = RData::decode_with_exact(bytes, RDataCtx::new(rtype, rdlength)).unwrap();
        assert_eq!(data.record_type(), rtype);
        data
    }

    #[test]
    fn a_dispatches_to_an_ipv4_address() {
        assert_eq!(
            decode(RType::A, &[0x08, 0x08, 0x08, 0x08]),
            RData::A(Ipv4Addr::new(8, 8, 8, 8))
        );
    }

    #[test]
    fn aaaa_dispatches_to_an_ipv6_address() {
        let bytes = [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        assert_eq!(
            decode(RType::AAAA, &bytes),
            RData::Aaaa("2001:db8::1".parse().unwrap())
        );
    }

    #[test]
    fn mx_uses_a_structured_variant() {
        // preference=10, exchange="mail" (then root).
        let bytes = [0x00, 0x0a, 0x04, b'm', b'a', b'i', b'l', 0x00];
        let RData::Mx(mx) = decode(RType::MX, &bytes) else {
            panic!("expected MX");
        };
        assert_eq!(mx.preference, 10);
        assert_eq!(mx.exchange.to_string(), "mail");
    }

    #[test]
    fn unknown_type_falls_back_to_custom_raw_bytes() {
        // TYPE=DNSKEY (48) is not structured here → raw bytes, tagged.
        let d = decode(RType::DNSKEY, &[0xAA, 0xBB, 0xCC]);
        assert_eq!(
            d,
            RData::Custom {
                rtype: RType::DNSKEY,
                bytes: vec![0xAA, 0xBB, 0xCC],
            }
        );
    }
}
