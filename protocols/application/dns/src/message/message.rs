//! The whole DNS message (RFC 1035 §4.1).

#[path = "builder.rs"]
pub(super) mod builder;

use super::header::{Header, State};
use super::question::Question;
use crate::CompressionPolicy;
use crate::name::Name;
use crate::rdata::{Mx, RData};
use crate::record::{RType, Record};
use bnb::bin;
use builder::Construction;
use std::net::{Ipv4Addr, Ipv6Addr};

/// A complete DNS message: a header followed by the four sections, each sized by the
/// header's corresponding count.
///
/// Decode follows name-compression pointers inline, so every `Name` in a decoded message
/// is fully resolved. The header's four section counts are
/// derived from [`WireLen`](bnb::WireLen) values. A freshly built message's counts
/// fill themselves from the sections on encode — no sync step — while a
/// [`set`](bnb::WireLen::set) count is honored verbatim (dual-use forging).
//~ models rfc1035#4.1 part="Message format"
#[bin(big, read_only)]
#[builder(state = Construction, derive(Debug))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Default compression permission inherited by every name in this message.
    #[brw(ignore)]
    #[builder(default, private)]
    pub compression: CompressionPolicy,

    /// The 12-byte header.
    pub header: Header,

    /// The question section.
    #[builder(default, private, setter = "raw_questions")]
    #[br(count = header.qdcount.to_count())]
    pub questions: Vec<Question>,

    /// The answer section.
    #[builder(default, private, setter = "raw_answers")]
    #[br(count = header.ancount.to_count())]
    pub answers: Vec<Record>,

    /// The authority (name-server) section.
    #[builder(default, private, setter = "raw_authorities")]
    #[br(count = header.nscount.to_count())]
    pub authorities: Vec<Record>,

    /// The additional section.
    #[builder(default, private, setter = "raw_additional")]
    #[br(count = header.arcount.to_count())]
    pub additional: Vec<Record>,
}

impl Message {
    /// Assemble a message whose header counts auto-derive from its sections: it resets the
    /// four counts to [`auto()`](bnb::WireLen::auto), so encoding fills them from the
    /// section lengths. To forge a header whose counts *disagree* with the sections
    /// (dual-use), build the `Message` directly and [`set`](bnb::WireLen::set) a count.
    #[must_use]
    pub fn assemble(
        mut header: Header,
        questions: Vec<Question>,
        answers: Vec<Record>,
        authorities: Vec<Record>,
        additional: Vec<Record>,
    ) -> Self {
        header.qdcount = bnb::WireLen::auto();
        header.ancount = bnb::WireLen::auto();
        header.nscount = bnb::WireLen::auto();
        header.arcount = bnb::WireLen::auto();
        Message {
            compression: CompressionPolicy::Allow,
            header,
            questions,
            answers,
            authorities,
            additional,
        }
    }

    /// A minimal recursive query for a single question (id + one question; RD set).
    #[must_use]
    pub fn query(id: u16, question: Question) -> Self {
        let state = State::new()
            .with_response(false)
            .with_recursion_desired(true);
        let header = Header {
            id,
            state,
            qdcount: bnb::WireLen::auto(),
            ancount: bnb::WireLen::auto(),
            nscount: bnb::WireLen::auto(),
            arcount: bnb::WireLen::auto(),
        };
        Message::assemble(header, vec![question], vec![], vec![], vec![])
    }
}

/// Typed read accessors over the **answer** section — the common case for reading a response.
/// `RData` is already a typed union; these save callers hand-matching it. Each extracts by the
/// actual `RData` variant (not the record's `rtype` field), so a dual-use record whose `rtype`
/// disagrees with its data is classified by what it *is*.
impl Message {
    /// Answer records whose `rtype` equals `rtype`.
    pub fn records(&self, rtype: RType) -> impl Iterator<Item = &Record> {
        self.answers.iter().filter(move |r| r.rtype == rtype)
    }

    /// The IPv4 addresses from the answer section's A records.
    #[must_use]
    pub fn a_records(&self) -> Vec<Ipv4Addr> {
        self.answers
            .iter()
            .filter_map(|r| match &r.data {
                RData::A(ip) => Some(*ip),
                _ => None,
            })
            .collect()
    }

    /// The IPv6 addresses from the answer section's AAAA records.
    #[must_use]
    pub fn aaaa_records(&self) -> Vec<Ipv6Addr> {
        self.answers
            .iter()
            .filter_map(|r| match &r.data {
                RData::Aaaa(ip) => Some(*ip),
                _ => None,
            })
            .collect()
    }

    /// The CNAME targets in the answer section.
    #[must_use]
    pub fn cnames(&self) -> Vec<&Name> {
        self.answers
            .iter()
            .filter_map(|r| match &r.data {
                RData::Cname(name) => Some(name),
                _ => None,
            })
            .collect()
    }

    /// The NS names in the answer section.
    #[must_use]
    pub fn ns_records(&self) -> Vec<&Name> {
        self.answers
            .iter()
            .filter_map(|r| match &r.data {
                RData::Ns(name) => Some(name),
                _ => None,
            })
            .collect()
    }

    /// The MX records in the answer section.
    #[must_use]
    pub fn mx_records(&self) -> Vec<&Mx> {
        self.answers
            .iter()
            .filter_map(|r| match &r.data {
                RData::Mx(mx) => Some(mx),
                _ => None,
            })
            .collect()
    }
}
