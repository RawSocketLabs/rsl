//! Resource-record framing: the [`RType`]/[`RClass`] registries and the [`Record`]
//! wrapper (RFC 1035 §4.1.3).

use crate::error::DnsError;
use crate::name::Name;
use crate::rdata::{RData, RDataCtx};
use bnb::{BitEnum, BuilderError, NormalizeEnumAliases, WireLen, bin};

/// The DNS resource-record TYPE (the IANA RR-type registry).
///
/// Dual-use: a type without a named variant is preserved as [`RType::Custom`], and its RDATA is
/// kept as raw bytes ([`RData::Custom`]) rather than
/// misparsed.
//~ models rfc1035#3.2.2 part="TYPE values"
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[bit_enum(u16, bytes = big)]
#[repr(u16)]
pub enum RType {
    /// IPv4 address of the owner.
    A = 1,

    /// Name of an authoritative server for the zone.
    NS = 2,

    /// Obsolete mail destination, superseded by MX.
    MD = 3,

    /// Obsolete mail forwarding host, superseded by MX.
    MF = 4,

    /// Canonical target of this alias.
    CNAME = 5,

    /// Zone authority information, including its serial number and refresh timers.
    SOA = 6,

    /// Experimental host name for a mailbox.
    MB = 7,

    /// Experimental mailbox belonging to a mail group.
    MG = 8,

    /// Experimental replacement name for a renamed mailbox.
    MR = 9,

    /// Experimental record carrying arbitrary bytes.
    NULL = 10,

    /// Well-known services supported at an address.
    WKS = 11,

    /// Domain name referenced by the owner, commonly used for reverse lookup.
    PTR = 12,

    /// Host CPU and operating system.
    HINFO = 13,

    /// Mailbox information for a mailing list or mailbox.
    MINFO = 14,

    /// Mail exchange host and its preference.
    MX = 15,

    /// One or more character strings.
    TXT = 16,

    /// Contact information for the person responsible for the name.
    RP = 17,

    /// Location of a database server for an AFS cell or related service.
    AFSDB = 18,

    /// Signature in the original DNS security format.
    SIG = 24,

    /// Public key in the original DNS security format.
    KEY = 25,

    /// IPv6 address of the owner.
    AAAA = 28,

    /// Geographic position and precision.
    LOC = 29,

    /// Target host, port, priority and weight for a service.
    SRV = 33,

    /// Rewrite rule for naming authority lookups.
    NAPTR = 35,

    /// Key exchange host and its preference.
    KX = 36,

    /// Certificate associated with the owner.
    CERT = 37,

    /// Redirects names beneath the owner to another subtree.
    DNAME = 39,

    /// EDNS pseudo-record carrying extension parameters and options.
    OPT = 41,

    /// List of address prefixes.
    APL = 42,

    /// Digest identifying a child zone's DNSSEC key.
    DS = 43,

    /// Fingerprint of an SSH host key.
    SSHFP = 44,

    /// Keying information for `IPsec`.
    IPSECKEY = 45,

    /// DNSSEC signature over a set of records.
    RRSIG = 46,

    /// Next owner name and record-type bitmap for authenticated denial of existence.
    NSEC = 47,

    /// DNSSEC public key.
    DNSKEY = 48,

    /// Identifier used to associate a DNS name with a DHCP client.
    DHCID = 49,

    /// Hashed owner information for authenticated denial of existence.
    NSEC3 = 50,

    /// Parameters for the zone's NSEC3 hash calculation.
    NSEC3PARAM = 51,

    /// Association between a TLS service and its certificate or public key.
    TLSA = 52,

    /// Association between an email address and an S/MIME certificate.
    SMIMEA = 53,

    /// Host Identity Protocol identity information.
    HIP = 55,

    /// Zone status information in the NINFO format.
    NINFO = 56,

    /// Child zone's proposed delegation signer data.
    CDS = 59,

    /// Child zone's proposed key for the parent's delegation signer data.
    CDNSKEY = 60,

    /// `OpenPGP` public key for an email address.
    OPENPGPKEY = 61,

    /// Child zone's request to synchronize delegation data in its parent.
    CSYNC = 62,

    /// Digest of zone data.
    ZONEMD = 63,

    /// Binding from a service name to an endpoint and connection parameters.
    SVCB = 64,

    /// Service binding for an HTTP origin.
    HTTPS = 65,

    /// Historical record type for Sender Policy Framework policies.
    SPF = 99,

    /// A 48-bit extended unique identifier.
    EUI48 = 108,

    /// A 64-bit extended unique identifier.
    EUI64 = 109,

    /// Transaction key negotiation.
    TKEY = 249,

    /// Signature authenticating a DNS transaction with a shared key.
    TSIG = 250,

    /// Request for the changes needed for an incremental zone transfer.
    IXFR = 251,

    /// Target URI with its priority and weight.
    URI = 256,

    /// Certification authorities permitted by the domain's issuance policy.
    CAA = 257,

    /// Digital Object Architecture data.
    DOA = 259,

    /// DNSSEC trust authority information.
    TA = 32768,

    /// Obsolete lookaside validation data for DNSSEC.
    DLV = 32769,

    /// Any TYPE value not named above, preserved verbatim.
    #[catch_all]
    Custom(u16),
}

/// The DNS resource-record CLASS (RFC 1035 §3.2.4).
///
/// Dual-use: a class without a named variant is preserved as [`RClass::Custom`]. For an EDNS(0)
/// OPT record this 16-bit field is reinterpreted as the requester's UDP payload size.
//~ models rfc1035#3.2.4 part="CLASS values"
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[bit_enum(u16, bytes = big)]
#[repr(u16)]
pub enum RClass {
    /// The Internet class (IN).
    Internet = 1,

    /// The CSNET class (obsolete).
    Csnet = 2,

    /// The CHAOS class.
    Chaos = 3,

    /// The Hesiod class.
    Hesiod = 4,

    /// NONE (RFC 2136).
    None = 254,

    /// Any class value not named above, preserved verbatim.
    #[catch_all]
    Custom(u16),
}

/// A resource record (RFC 1035 §4.1.3): owner name, type, class, TTL, and typed RDATA.
///
/// The RDATA is dispatched by `rtype`, with `rdlength` passed down so length-driven and
/// unknown records size correctly (unknown types keep their raw bytes — dual-use).
//~ models rfc1035#4.1.3 part="Resource record format"
#[bin(big, no_builder)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The owner domain name (compression pointers are followed on decode).
    #[brw(variable)]
    pub name: Name,

    /// The record type.
    pub rtype: RType,

    /// The record class.
    pub class: RClass,

    /// Time-to-live, in seconds.
    pub ttl: u32,

    /// The RDATA length in bytes. Left [`auto()`](WireLen::auto) (the default) it derives
    /// from the encoded size of `data`; [`set`](WireLen::set) it to forge a length that
    /// disagrees (dual-use). Passed to `data`'s decode as its byte budget.
    #[bw(auto_len = bytes(data))]
    pub rdlength: WireLen<u16>,

    /// The typed record data, dispatched by `rtype`.
    #[br(ctx { rtype, rdlength })]
    pub data: RData,
}

/// Builds a resource record from its individual wire fields.
///
/// Missing fields produce [`DnsError::Builder`] with the original [`BuilderError`].
/// Both build methods normalize enum aliases to their named wire equivalents.
#[derive(Debug, Default)]
pub struct RecordBuilder {
    /// The owner domain name.
    name: Option<Name>,

    /// The declared record type.
    rtype: Option<RType>,

    /// The record class.
    class: Option<RClass>,

    /// Time-to-live in seconds.
    ttl: Option<u32>,

    /// The supplied length or an automatically derived length.
    rdlength: WireLen<u16>,

    /// The record payload.
    data: Option<RData>,
}

impl RecordBuilder {
    /// Set the owner domain name.
    #[must_use]
    pub fn name(mut self, name: Name) -> Self {
        self.name = Some(name);
        self
    }

    /// Set the declared record type.
    #[must_use]
    pub fn rtype(mut self, rtype: RType) -> Self {
        self.rtype = Some(rtype);
        self
    }

    /// Set the record class.
    #[must_use]
    pub fn class(mut self, class: RClass) -> Self {
        self.class = Some(class);
        self
    }

    /// Set the time-to-live in seconds.
    #[must_use]
    pub fn ttl(mut self, ttl: u32) -> Self {
        self.ttl = Some(ttl);
        self
    }

    /// Set the RDATA length field.
    #[must_use]
    pub fn rdlength(mut self, rdlength: WireLen<u16>) -> Self {
        self.rdlength = rdlength;
        self
    }

    /// Set the record payload.
    #[must_use]
    pub fn data(mut self, data: RData) -> Self {
        self.data = Some(data);
        self
    }

    /// Build the record and validate its declared type against its RDATA.
    ///
    /// # Errors
    /// Returns a required-field, wire-size or record-type error.
    pub fn build(self) -> Result<Record, DnsError> {
        let record = self.into_record()?;
        record.validate()?;
        Ok(record)
    }

    /// Honor explicit field choices, including a type that disagrees with the RDATA.
    ///
    /// # Errors
    /// Returns a required-field or wire-size error.
    pub fn build_as_specified(self) -> Result<Record, DnsError> {
        let record = self.into_record()?;
        record.check_wire_limits()?;
        Ok(record)
    }

    fn into_record(self) -> Result<Record, DnsError> {
        Ok(Record {
            name: self.name.ok_or(BuilderError::MissingField("name"))?,
            rtype: self.rtype.ok_or(BuilderError::MissingField("rtype"))?,
            class: self.class.ok_or(BuilderError::MissingField("class"))?,
            ttl: self.ttl.ok_or(BuilderError::MissingField("ttl"))?,
            rdlength: self.rdlength,
            data: self.data.ok_or(BuilderError::MissingField("data"))?,
        }
        .into_normalized_enum_aliases())
    }
}

/// Builds a record with Internet class, zero TTL, and automatic RDATA length.
///
/// The record type is derived from its RDATA. For OPT pseudo-records, set the
/// class and TTL to their EDNS values. Both build methods normalize enum aliases.
#[derive(Debug)]
pub struct RecordDataBuilder {
    /// The owner name, or its parsing error.
    name: Result<Name, DnsError>,

    /// The data, which determines the record type.
    data: RData,

    /// The record class.
    class: RClass,

    /// Time-to-live in seconds.
    ttl: u32,
}

impl Record {
    /// Start a builder that accepts each wire field individually.
    #[must_use]
    pub fn builder() -> RecordBuilder {
        RecordBuilder::default()
    }

    /// Verify owner and payload representability on both construction paths.
    fn check_wire_limits(&self) -> Result<(), DnsError> {
        self.name.validate()?;
        self.data.check_wire_limits()
    }

    /// Check owner and RDATA wire limits and compare the declared and payload type by wire code.
    ///
    /// # Errors
    /// Returns a wire-size error or [`DnsError::RecordTypeMismatch`].
    pub fn validate(&self) -> Result<(), DnsError> {
        self.check_wire_limits()?;
        let actual = self.data.record_type();
        if u16::from(self.rtype) == u16::from(actual) {
            Ok(())
        } else {
            Err(DnsError::RecordTypeMismatch {
                declared: self.rtype,
                actual,
            })
        }
    }

    /// Start a record builder from an owner name in presentation format.
    ///
    /// Invalid names are reported by [`RecordDataBuilder::build`].
    #[must_use]
    pub fn builder_for(name: &str, data: RData) -> RecordDataBuilder {
        RecordDataBuilder::new(name.parse(), data)
    }

    /// Start a record builder from a validated owner name.
    #[must_use]
    pub fn builder_with_name(name: Name, data: RData) -> RecordDataBuilder {
        RecordDataBuilder::new(Ok(name), data)
    }
}

impl RecordDataBuilder {
    fn new(name: Result<Name, DnsError>, data: RData) -> Self {
        Self {
            name,
            data,
            class: RClass::Internet,
            ttl: 0,
        }
    }

    /// Set the time-to-live in seconds, or the TTL field's EDNS value for OPT.
    #[must_use]
    pub fn ttl(mut self, ttl: u32) -> Self {
        self.ttl = ttl;
        self
    }

    /// Set the record class, or the advertised UDP payload size for OPT.
    #[must_use]
    pub fn class(mut self, class: RClass) -> Self {
        self.class = class;
        self
    }

    /// Derive the record type from the data and validate the record.
    ///
    /// # Errors
    /// Returns an error for an invalid owner name or an oversized payload.
    pub fn build(self) -> Result<Record, DnsError> {
        self.into_builder()?.build()
    }

    /// Build using the derived type and the supplied class and TTL.
    ///
    /// # Errors
    /// Returns an error for an invalid owner name or an oversized payload.
    pub fn build_as_specified(self) -> Result<Record, DnsError> {
        self.into_builder()?.build_as_specified()
    }

    fn into_builder(self) -> Result<RecordBuilder, DnsError> {
        Ok(Record::builder()
            .name(self.name?)
            .rtype(self.data.record_type())
            .class(self.class)
            .ttl(self.ttl)
            .data(self.data))
    }
}

/// Pure registry logic — the type/class enum ⇄ integer round-trips.
#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn builder_uses_internet_class_and_zero_ttl() {
        let ip = core::net::Ipv4Addr::new(1, 2, 3, 4);
        let record = Record::builder_for(".", RData::A(ip)).build().unwrap();
        assert_eq!(
            record.to_bytes().unwrap(),
            [0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 4, 1, 2, 3, 4]
        );
    }

    #[test]
    fn builder_rejects_an_invalid_owner_name() {
        let record = Record::builder_for("bad..example", RData::Txt { bytes: vec![] }).build();
        assert!(matches!(record, Err(crate::DnsError::NotRepresentable(_))));
    }

    #[test]
    fn builder_preserves_custom_data_and_overrides() {
        let name: Name = "example.com".parse().unwrap();
        let data = RData::Custom {
            rtype: RType::Custom(65000),
            bytes: vec![1, 2, 3],
        };
        let record = Record::builder_with_name(name.clone(), data.clone())
            .class(RClass::Custom(42))
            .ttl(60)
            .build()
            .unwrap();
        assert_eq!(record.name, name);
        assert_eq!(record.rtype, RType::Custom(65000));
        assert_eq!(record.class, RClass::Custom(42));
        assert_eq!(record.ttl, 60);
        assert_eq!(record.data, data);
        let decoded = Record::decode_exact(&record.to_bytes().unwrap()).unwrap();
        assert_eq!(decoded.rtype, record.rtype);
        assert_eq!(decoded.data, record.data);
    }

    #[test]
    fn rtype_int_round_trips_and_preserves_unknown() {
        assert_eq!(u16::from(RType::A), 1);
        assert_eq!(u16::from(RType::CAA), 257);
        assert_eq!(RType::from(28), RType::AAAA);
        assert_eq!(RType::from(9999), RType::Custom(9999));
        assert_eq!(u16::from(RType::Custom(9999)), 9999);
    }

    #[test]
    fn rclass_int_round_trips_and_preserves_unknown() {
        assert_eq!(u16::from(RClass::Internet), 1);
        assert_eq!(RClass::from(1), RClass::Internet);
        assert_eq!(RClass::from(42), RClass::Custom(42));
    }
}

/// A single resource record through the bnb codec seam.
#[cfg(test)]
mod component {
    use super::*;
    use crate::rdata::RData;
    use std::net::Ipv4Addr;

    #[test]
    fn a_record_round_trips() {
        // root name, TYPE=A, CLASS=IN, TTL=60, RDLENGTH=4, 1.2.3.4
        let wire = [
            0x00, // root name
            0x00, 0x01, // A
            0x00, 0x01, // IN
            0x00, 0x00, 0x00, 0x3c, // TTL
            0x00, 0x04, // RDLENGTH
            0x01, 0x02, 0x03, 0x04,
        ];
        let r = Record::decode_exact(&wire).unwrap();
        assert!(r.name.is_root());
        assert_eq!(r.rtype, RType::A);
        assert_eq!(r.class, RClass::Internet);
        assert_eq!(r.ttl, 60);
        assert_eq!(r.data, RData::A(Ipv4Addr::new(1, 2, 3, 4)));
        assert_eq!(r.to_bytes().unwrap(), wire);
    }
}
