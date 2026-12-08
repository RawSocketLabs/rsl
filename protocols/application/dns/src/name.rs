//! Domain names and label parsing, including compression-pointer following on decode
//! (RFC 1035 §3.1, §4.1.4).

use crate::error::DnsError;
use crate::label::{CompressionPointer, Label};
use bnb::bin;
use bnb::bitstream::{BitError, Sink, Source};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// The RFC 1035 §3.1 hard cap on a domain name's total on-wire length (the label bytes plus
/// their length octets plus the root terminator). Enforcing it on decode bounds the
/// compression-amplification a hostile packet can achieve — pointers may chain across the
/// whole message, but one resolved `Name` can never exceed 255 bytes of labels.
const MAX_NAME_LEN: usize = 255;

/// The tags on the errors this codec raises itself ([`BitError::tag`]): compare these, not
/// the message text, to tell one failure from another.
pub mod error_tag {
    /// Compression pointers that never reach a label: a loop, or too long a chain.
    pub const POINTER_LOOP: &str = "dns.pointer_loop";
    /// A name longer than 255 bytes on the wire (RFC 1035 §3.1).
    pub const NAME_TOO_LONG: &str = "dns.name_too_long";
    /// A label whose two high bits are a reserved marker.
    pub const RESERVED_LABEL: &str = "dns.reserved_label";
    /// A label longer than 63 bytes, at encode.
    pub const LABEL_TOO_LONG: &str = "dns.label_too_long";
    /// Legacy tag for a query exceeding a TCP frame's 16-bit length.
    /// The resolver now reports [`bnb::ErrorKind::CountOutOfRange`].
    pub const QUERY_TOO_LONG: &str = "dns.query_too_long";
}

/// The maximum number of compression-pointer jumps to follow before declaring a loop.
/// RFC 1035 allows arbitrarily-chained pointers, but a well-formed name resolves in far
/// fewer hops than this; the bound turns a malicious pointer cycle into a clean error.
const MAX_POINTER_HOPS: u32 = 128;

/// A resolved DNS name. Display, equality and hashing use the expanded label octets.
/// [`Self::encoded_name`] also exposes the literal prefix and terminal pointer from decode.
/// `to_bytes()` writes the full name. Message compression chooses offsets in the new layout.
///
/// Modeled as a `#[bin(codec = …)]` newtype: the label codec travels with the type, so a
/// `Name` is a plain field anywhere (mark it `#[brw(variable)]` in a fixed parent).
///
/// # Examples
///
/// ```
/// use dns::Name;
///
/// let n: Name = "example.com".parse().unwrap();
/// assert_eq!(n.to_string(), "example.com");
/// assert_eq!(n.labels().len(), 2);
/// assert!(Name::root().is_root());
/// ```
//~ models rfc1035#3.1 part="Name space definitions"
#[bin(codec(parse = decode_labels, write = encode_name))]
#[derive(Clone, Debug, Default)]
pub struct Name(NameParts);

/// Resolved octets plus the position and target of the first pointer in the source spelling.
#[derive(Clone, Debug, Default)]
struct NameParts {
    /// All expanded labels, including the suffix reached by a pointer.
    labels: Vec<Vec<u8>>,

    /// Count of literal prefix labels and the pointer immediately following them.
    pointer: Option<(u8, CompressionPointer)>,
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        self.labels() == other.labels()
    }
}

impl Eq for Name {}

impl Hash for Name {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.labels().hash(state);
    }
}

/// Preserve raw label octets. Call [`Name::validate`] to check their wire representation.
impl From<Vec<Vec<u8>>> for Name {
    fn from(labels: Vec<Vec<u8>>) -> Self {
        Self(NameParts {
            labels,
            pointer: None,
        })
    }
}

impl From<Name> for Vec<Vec<u8>> {
    fn from(name: Name) -> Self {
        name.0.labels
    }
}

/// A name's literal labels and optional terminal pointer in their original order.
/// An empty sequence denotes root. A pointer's target belongs to the original message.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EncodedName(Vec<Label>);

impl EncodedName {
    /// Check literal lengths, the minimum expanded size and terminal pointer placement.
    ///
    /// # Errors
    /// Returns a representation error for a spelling that cannot form a DNS name.
    pub fn validate(&self) -> Result<(), DnsError> {
        let mut expanded_len = 1;
        for (index, label) in self.0.iter().enumerate() {
            match label {
                Label::Literal(bytes) => count_literal(bytes, &mut expanded_len)?,
                Label::Pointer(_) if index + 1 != self.0.len() => {
                    return Err(DnsError::NotRepresentable(
                        "DNS pointer must end the name".into(),
                    ));
                }
                Label::Pointer(_) => {}
            }
        }
        Ok(())
    }

    /// The encoded labels in wire order, excluding the implicit root terminator.
    #[must_use]
    pub fn labels(&self) -> &[Label] {
        &self.0
    }

    /// Byte length of this spelling, including its terminal pointer or root octet.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        let mut len = 0;
        for label in &self.0 {
            match label {
                Label::Literal(bytes) => len += 1 + bytes.len(),
                Label::Pointer(_) => return len + 2,
            }
        }
        len + 1
    }
}

impl TryFrom<EncodedName> for Name {
    type Error = DnsError;

    fn try_from(encoded: EncodedName) -> Result<Self, Self::Error> {
        encoded.validate()?;
        let mut labels = Vec::with_capacity(encoded.0.len());
        for label in encoded.0 {
            match label {
                Label::Literal(bytes) => labels.push(bytes),
                Label::Pointer(pointer) => return Err(DnsError::PointerNeedsMessage(pointer)),
            }
        }
        Ok(labels.into())
    }
}

/// Constructs a resolved name or its explicitly specified wire spelling.
#[derive(Debug, Default)]
pub struct NameBuilder {
    /// Labels in the order supplied by the caller.
    labels: Vec<Label>,
}

impl NameBuilder {
    /// Append one literal label or terminal pointer.
    #[must_use]
    pub fn label(mut self, label: Label) -> Self {
        self.labels.push(label);
        self
    }

    /// Validate the spelling and return its resolved name.
    ///
    /// # Errors
    /// Reports invalid labels, an oversized name or a nonterminal pointer. A terminal
    /// pointer needs its original message and returns [`DnsError::PointerNeedsMessage`].
    pub fn build(self) -> Result<Name, DnsError> {
        EncodedName(self.labels).try_into()
    }

    /// Build the encoded spelling, preserving an explicit terminal pointer.
    ///
    /// # Errors
    /// Reports invalid literals, a literal prefix too long for a resolved name, or a
    /// pointer followed by another label.
    pub fn build_as_specified(self) -> Result<EncodedName, DnsError> {
        let encoded = EncodedName(self.labels);
        encoded.validate()?;
        Ok(encoded)
    }
}

/// Account for one literal in an expanded name whose initial byte is the root terminator.
fn count_literal(bytes: &[u8], expanded_len: &mut usize) -> Result<(), DnsError> {
    Label::check_literal(bytes)?;
    *expanded_len += 1 + bytes.len();
    if *expanded_len > MAX_NAME_LEN {
        return Err(DnsError::NotRepresentable(format!(
            "name exceeds the {MAX_NAME_LEN}-byte limit"
        )));
    }
    Ok(())
}

impl Name {
    /// Start a name with an empty sequence of labels (root).
    #[must_use]
    pub fn builder() -> NameBuilder {
        NameBuilder::default()
    }

    /// Check the expanded labels, including values produced by the raw byte-vector conversion.
    ///
    /// # Errors
    /// Reports an invalid literal length or a name longer than 255 octets.
    pub fn validate(&self) -> Result<(), DnsError> {
        let mut expanded_len = 1;
        for label in self.labels() {
            count_literal(label, &mut expanded_len)?;
        }
        Ok(())
    }

    /// Copy the source spelling, including the first pointer encountered during decode.
    #[must_use]
    pub fn encoded_name(&self) -> EncodedName {
        let prefix_len = self
            .0
            .pointer
            .map_or(self.labels().len(), |(len, _)| usize::from(len));
        let mut labels: Vec<_> = self.labels()[..prefix_len]
            .iter()
            .cloned()
            .map(Label::Literal)
            .collect();
        if let Some((_, pointer)) = self.0.pointer {
            labels.push(Label::Pointer(pointer));
        }
        EncodedName(labels)
    }

    /// The root name (a single empty label — the DNS zero-length terminator).
    #[must_use]
    pub fn root() -> Self {
        Self::default()
    }

    /// Whether this is the root name (no labels).
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.labels().is_empty()
    }

    /// The labels, each as raw bytes.
    #[must_use]
    pub fn labels(&self) -> &[Vec<u8>] {
        &self.0.labels
    }

    /// The name's on-wire length **uncompressed** (each label = 1 length byte + its
    /// bytes, plus the 1-byte root terminator).
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.labels().iter().map(|l| l.len() + 1).sum::<usize>() + 1
    }

    /// Render as a dotted string, lossily decoding each label as UTF-8 (for display).
    /// The root name renders as `"."`.
    #[must_use]
    pub fn to_dotted(&self) -> String {
        if self.labels().is_empty() {
            return ".".to_string();
        }
        self.labels()
            .iter()
            .map(|l| String::from_utf8_lossy(l))
            .collect::<Vec<_>>()
            .join(".")
    }
}

impl core::fmt::Display for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.to_dotted())
    }
}

impl core::str::FromStr for Name {
    type Err = DnsError;

    /// Parse a dotted name (`"www.example.com"`). A trailing dot / the empty string is the
    /// root. Errors ([`NotRepresentable`](crate::DnsError::NotRepresentable)) on a label over
    /// 63 bytes, an **empty interior label** (`"a..b"` — which wouldn't round-trip, since an
    /// empty label is the on-wire root terminator), or a total name over 255 bytes.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.strip_suffix('.').unwrap_or(s);
        if s.is_empty() {
            return Ok(Name::root());
        }
        let mut labels = Vec::new();
        let mut name_len = 1usize; // the root terminator
        for part in s.split('.') {
            let bytes = part.as_bytes();
            count_literal(bytes, &mut name_len)?;
            labels.push(bytes.to_vec());
        }
        Ok(labels.into())
    }
}

/// The label-list decoder, following compression pointers inline (RFC 1035 §4.1.4).
///
/// On a pointer (`0b11` marker), the 14-bit offset is a byte offset **from the start of
/// the message** — so this assumes the `Source`'s bit position is message-relative, which
/// holds when decoding a whole message from a slice (`decode_exact`).
//~ implements rfc1035#4.1.4 part="Message compression — pointer following"
fn decode_labels<S: Source>(r: &mut S) -> Result<NameParts, BitError> {
    let mut pointer = None;
    let mut labels = Vec::new();
    let mut return_pos: Option<usize> = None;
    let mut hops = 0u32;
    let mut name_len = 1usize; // the root terminator that always ends the name
    loop {
        let first = r.read::<u8>()?;
        match first >> 6 {
            0b11 => {
                // Compression pointer: this byte's low 6 bits + the next byte = 14-bit offset.
                let second = r.read::<u8>()?;
                let target = CompressionPointer::from_wire(first, second);

                // Remember where to resume once (right after the first pointer we take).
                if return_pos.is_none() {
                    return_pos = Some(r.bit_pos());
                    let count =
                        u8::try_from(labels.len()).expect("a 255-byte name has at most 127 labels");
                    pointer = Some((count, target));
                }
                hops += 1;
                if hops > MAX_POINTER_HOPS {
                    return Err(BitError::convert(
                        "DNS name: compression pointer loop (too many hops)",
                        r.bit_pos(),
                    )
                    .with_tag(error_tag::POINTER_LOOP));
                }
                r.seek_to_bit(usize::from(target.offset()) * 8)?;
            }
            0b00 => {
                if first == 0 {
                    break; // root terminator
                }
                // Each label costs its length octet + its bytes; cap the running total at
                // the RFC limit so compression can't amplify one name past 255 bytes.
                name_len += 1 + usize::from(first);
                if name_len > MAX_NAME_LEN {
                    return Err(BitError::convert(
                        format!("DNS name exceeds the {MAX_NAME_LEN}-byte limit (RFC 1035 §3.1)"),
                        r.bit_pos(),
                    )
                    .with_tag(error_tag::NAME_TOO_LONG));
                }
                let label = r.read_bytes(usize::from(first))?;
                labels.push(label);
            }
            marker => {
                return Err(BitError::convert(
                    format!("DNS name: reserved label marker 0b{marker:02b}"),
                    r.bit_pos(),
                )
                .with_tag(error_tag::RESERVED_LABEL));
            }
        }
    }
    if let Some(pos) = return_pos {
        r.seek_to_bit(pos)?;
    }
    Ok(NameParts { labels, pointer })
}

/// A message-scoped **name-compression dictionary** (RFC 1035 §4.1.4): every label-suffix
/// written during an encode is recorded at its byte offset, so a later name ending in the
/// same suffix is emitted as a 14-bit pointer to the first occurrence instead of repeating
/// the labels.
///
/// Seed one into the sink's scratch (via `BitWriter::with_scratch`) to make
/// `encode_labels` compress — that's what [`Message::to_compressed_bytes`] does. Without
/// it, encoding stays uncompressed. Matching is exact (case-sensitive) for now — always
/// valid, if occasionally less compact than the RFC's case-insensitive comparison.
///
/// [`Message::to_compressed_bytes`]: crate::Message::to_compressed_bytes
#[derive(Debug, Default)]
pub struct CompressionDict {
    /// First encodable byte offset in this message for each exact label suffix.
    offsets: HashMap<Vec<Vec<u8>>, u16>,
}

impl CompressionDict {
    /// A fresh, empty dictionary.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The byte offset of a prior occurrence of exactly this label-suffix, if recorded.
    fn lookup(&self, suffix: &[Vec<u8>]) -> Option<u16> {
        self.offsets.get(suffix).copied()
    }

    /// Record this suffix at `offset` (keeping the first occurrence), but only when the
    /// offset fits the 14-bit pointer field — a name past `0x3FFF` can't be pointed to
    /// (it still encodes, just uncompressed, and earlier pointers remain valid).
    fn record(&mut self, suffix: Vec<Vec<u8>>, offset: usize) {
        if offset < 0x4000 {
            self.offsets
                .entry(suffix)
                .or_insert(u16::try_from(offset).expect("14-bit offset fits u16"));
        }
    }
}

fn label_length(label: &[u8], bit_pos: usize) -> Result<u8, BitError> {
    u8::try_from(label.len())
        .ok()
        .filter(|&len| len <= 63)
        .ok_or_else(|| {
            BitError::convert(
                format!("DNS label is {} bytes; the maximum is 63", label.len()),
                bit_pos,
            )
            .with_tag(error_tag::LABEL_TOO_LONG)
        })
}

/// Encode resolved labels against the layout of the destination message.
fn encode_name<K: Sink>(parts: &NameParts, w: &mut K) -> Result<(), BitError> {
    encode_labels(&parts.labels, w)
}

/// The label-list encoder. **Uncompressed** by default; if the sink carries a
/// [`CompressionDict`] scratch, a label-suffix that was written earlier in the message is
/// emitted as a 14-bit compression pointer instead (RFC 1035 §4.1.4). A label over 63
/// bytes cannot be represented and is refused (its length byte would collide with the
/// pointer/marker bit space).
//~ implements rfc1035#4.1.4 part="Message compression — pointer emission"
fn encode_labels<K: Sink>(labels: &[Vec<u8>], w: &mut K) -> Result<(), BitError> {
    for (i, label) in labels.iter().enumerate() {
        let len = label_length(label, w.bit_pos())?;
        let offset = w.bit_pos() / 8;
        // Consult/extend the compression dictionary if the sink carries one. The scratch
        // borrow is scoped (the pointer copied out) so it's dropped before writing to `w`.
        let pointer = if let Some(dict) = w
            .scratch()
            .and_then(|s| s.downcast_mut::<CompressionDict>())
        {
            let found = dict.lookup(&labels[i..]);
            if found.is_none() {
                dict.record(labels[i..].to_vec(), offset);
            }
            found
        } else {
            None
        };
        if let Some(off) = pointer {
            // A pointer both replaces this suffix and terminates the name.
            return w.write(0xC000u16 | off);
        }
        w.write(len)?;
        w.write_bytes(label)?;
    }
    w.write(0u8) // root terminator (no pointer taken)
}

/// Write a [`Name`] **uncompressed**, ignoring any compression dictionary in the sink.
///
/// Names *inside RDATA* (a CNAME/NS/PTR target, an MX exchange, the SOA MNAME/RNAME) are
/// written uncompressed even in [`Message::to_compressed_bytes`](crate::Message::to_compressed_bytes)
/// — RFC 3597 §4: only the **owner** name (and the question name) are compression-eligible.
/// If an RDATA name compressed, its `rdlength` (derived from the *uncompressed* size via
/// `#[bw(auto_len = bytes(data))]`) would no longer match the bytes written, producing a frame
/// that an RFC-compliant peer misparses. Writing them uncompressed keeps `rdlength` honest.
///
/// # Errors
/// [`BitError`] on a label over 63 bytes, or a sink write failure.
pub fn write_name_uncompressed<K: Sink>(name: &Name, w: &mut K) -> Result<(), BitError> {
    for label in name.labels() {
        let len = label_length(label, w.bit_pos())?;
        w.write(len)?;
        w.write_bytes(label)?;
    }
    w.write(0u8) // root terminator
}

/// Pure name logic — parsing/rendering dotted strings, no wire codec.
#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn from_str_and_display() {
        let n: Name = "www.example.com".parse().unwrap();
        assert_eq!(n.labels().len(), 3);
        assert_eq!(n.to_string(), "www.example.com");
        assert_eq!(
            "example.com.".parse::<Name>().unwrap().to_dotted(),
            "example.com"
        );
        assert!("".parse::<Name>().unwrap().is_root());
    }

    #[test]
    fn root_is_a_single_dot() {
        assert!(Name::root().is_root());
        assert_eq!(Name::root().to_dotted(), ".");
    }

    #[test]
    fn byte_len_counts_labels_plus_terminator() {
        let n: Name = "a.bc".parse().unwrap();
        // (1+1) + (1+2) + 1 terminator = 6
        assert_eq!(n.byte_len(), 6);
    }

    #[test]
    fn from_str_rejects_an_oversized_label() {
        let long = "a".repeat(64);
        assert!(long.parse::<Name>().is_err());
    }

    #[test]
    fn from_str_rejects_empty_interior_labels() {
        // An empty label is the wire root terminator, so "a..b" wouldn't round-trip.
        assert!("a..b".parse::<Name>().is_err());
        assert!(".a".parse::<Name>().is_err());
        // A trailing dot is still the fully-qualified form, not an empty label.
        assert_eq!("a.b.".parse::<Name>().unwrap().to_dotted(), "a.b");
    }

    #[test]
    fn from_str_rejects_a_name_over_255_bytes() {
        // Six 63-byte labels = 6 × 64 + 1 = 385 bytes > 255.
        let big = std::iter::repeat_n("a".repeat(63), 6)
            .collect::<Vec<_>>()
            .join(".");
        assert!(big.parse::<Name>().is_err());
    }
}

/// The label codec through the bnb `Source`/`Sink` seam — including compression-pointer
/// following on decode and uncompressed encoding.
#[cfg(test)]
mod component {
    use super::*;
    use bnb::bitstream::{BitReader, BitWriter};

    #[test]
    fn simple_name_round_trips() {
        let wire = [
            0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x03, b'c', b'o', b'm', 0x00,
        ];
        let n = Name::decode_exact(&wire).unwrap();
        assert_eq!(n.to_dotted(), "example.com");
        assert_eq!(n.to_bytes().unwrap(), wire);
    }

    #[test]
    fn root_name_round_trips() {
        let n = Name::decode_exact(&[0x00]).unwrap();
        assert!(n.is_root());
        assert_eq!(n.to_bytes().unwrap(), [0x00]);
    }

    #[test]
    fn follows_a_compression_pointer_and_resumes() {
        // offset 0: "example.com\0"; offset 13: "www" + pointer(0x0000).
        let mut buf = vec![
            0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x03, b'c', b'o', b'm', 0x00,
        ];
        buf.extend_from_slice(&[0x03, b'w', b'w', b'w', 0xC0, 0x00]);
        let mut r = BitReader::new(&buf);
        r.seek_to_bit(13 * 8).unwrap();
        let n = Name(decode_labels(&mut r).unwrap());
        assert_eq!(n.to_dotted(), "www.example.com");
        // Resumed right after the 2 pointer bytes (offset 19).
        assert_eq!(r.bit_pos(), 19 * 8);
    }

    #[test]
    fn pointer_loop_is_bounded_not_hung() {
        let err = Name::decode_exact(&[0xC0, 0x00]).unwrap_err();
        assert_eq!(err.tag(), Some(error_tag::POINTER_LOOP), "got {err:?}");
    }

    #[test]
    fn oversized_label_is_refused_on_encode() {
        let n = Name::from(vec![vec![b'a'; 64]]);
        let mut w = BitWriter::new();
        let err = encode_labels(n.labels(), &mut w).unwrap_err();
        assert_eq!(err.tag(), Some(error_tag::LABEL_TOO_LONG), "got {err:?}");
        let err = write_name_uncompressed(&n, &mut BitWriter::new()).unwrap_err();
        assert_eq!(err.tag(), Some(error_tag::LABEL_TOO_LONG), "got {err:?}");
    }

    #[test]
    fn a_reserved_label_marker_is_refused_on_decode() {
        for marker in [0x40, 0x80] {
            let err = Name::decode_exact(&[marker, 0x00]).unwrap_err();
            assert_eq!(err.tag(), Some(error_tag::RESERVED_LABEL), "got {err:?}");
        }
    }

    #[test]
    fn a_repeated_suffix_becomes_a_pointer() {
        // Write "example.com" at offset 0, then "www.example.com": the shared
        // "example.com" suffix must compress to a pointer back to offset 0.
        let mut w = BitWriter::new().with_scratch(Box::new(CompressionDict::new()));
        encode_labels("example.com".parse::<Name>().unwrap().labels(), &mut w).unwrap();
        encode_labels("www.example.com".parse::<Name>().unwrap().labels(), &mut w).unwrap();
        let bytes = w.into_bytes();
        assert_eq!(
            &bytes[..13],
            &[
                0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x03, b'c', b'o', b'm', 0x00
            ]
        );
        // "www" then a pointer (0xC0 0x00) to example.com at offset 0.
        assert_eq!(&bytes[13..], &[0x03, b'w', b'w', b'w', 0xC0, 0x00]);
    }

    #[test]
    fn with_scratch_but_no_repeat_matches_the_uncompressed_form() {
        let name: Name = "example.com".parse().unwrap();
        let mut compressed = BitWriter::new().with_scratch(Box::new(CompressionDict::new()));
        encode_labels(name.labels(), &mut compressed).unwrap();
        // A first, unique occurrence is written in full (nothing to point at yet).
        assert_eq!(compressed.into_bytes(), name.to_bytes().unwrap());
    }

    #[test]
    fn offsets_past_the_14_bit_limit_are_not_recorded() {
        let mut dict = CompressionDict::new();
        dict.record(vec![b"com".to_vec()], 0x4000); // just past the limit
        assert_eq!(dict.lookup(&[b"com".to_vec()]), None);
        dict.record(vec![b"net".to_vec()], 0x3FFF); // the last valid offset
        assert_eq!(dict.lookup(&[b"net".to_vec()]), Some(0x3FFF));
    }
}
