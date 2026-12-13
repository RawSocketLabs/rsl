//! Domain names and label parsing, including compression-pointer following on decode
//! (RFC 1035 §3.1, §4.1.4).

use super::compression::{
    Compatible, CompressionPolicy, Flexible, LiteralOutput, NoPointer, WithPointer,
};
use super::label::{CompressionPointer, Label};
use crate::Message;
use crate::error::DnsError;
use bnb::bin;
use bnb::bitstream::{BitError, Sink, Source};
use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::sync::Arc;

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

    /// A caller-requested pointer must match its original suffix in the output layout.
    pinned: bool,

    /// Permission for the whole name.
    policy: CompressionPolicy,

    /// Per-label overrides, empty when every label permits compression.
    policies: Vec<CompressionPolicy>,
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
            ..NameParts::default()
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
pub struct EncodedName {
    /// Labels as supplied by the caller or observed on the wire.
    labels: Vec<Label>,

    /// Permission inherited by each label.
    policy: CompressionPolicy,
}

impl EncodedName {
    /// Check literal lengths, the minimum expanded size and terminal pointer placement.
    ///
    /// # Errors
    /// Returns a representation error for a spelling that cannot form a DNS name.
    pub fn validate(&self) -> Result<(), DnsError> {
        self.check_structure()?;
        self.check_policy(CompressionPolicy::Allow)
    }

    fn check_policy(&self, outer: CompressionPolicy) -> Result<(), DnsError> {
        if let Some(Label::Pointer { target, policy }) = self.labels.last() {
            let policy = outer.max(self.policy).max(*policy);
            if policy != CompressionPolicy::Allow {
                return Err(DnsError::PointerForbidden {
                    slot: None,
                    pointer: *target,
                    label_index: self.labels.len() - 1,
                    policy,
                });
            }
        }
        Ok(())
    }

    fn check_structure(&self) -> Result<(), DnsError> {
        let mut expanded_len = 1;
        for (index, label) in self.labels.iter().enumerate() {
            match label {
                Label::Literal { bytes, .. } => count_literal(bytes, &mut expanded_len)?,
                Label::Pointer { .. } if index + 1 != self.labels.len() => {
                    return Err(DnsError::NotRepresentable(
                        "DNS pointer must end the name".into(),
                    ));
                }
                Label::Pointer { .. } => {}
            }
        }
        Ok(())
    }

    /// Permission inherited by the encoded labels.
    #[must_use]
    pub fn compression_policy(&self) -> CompressionPolicy {
        self.policy
    }

    /// The encoded labels in wire order, excluding the implicit root terminator.
    #[must_use]
    pub fn labels(&self) -> &[Label] {
        &self.labels
    }

    /// Byte length of this spelling, including its terminal pointer or root octet.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        let mut len = 0;
        for label in &self.labels {
            match label {
                Label::Literal { bytes, .. } => len += 1 + bytes.len(),
                Label::Pointer { .. } => return len + 2,
            }
        }
        len + 1
    }
}

impl EncodedName {
    /// Resolve a name against the eligible boundaries in a message's compressed layout.
    ///
    /// # Errors
    /// Returns a policy, target or length error if the requested name cannot be resolved.
    pub fn resolve_in(self, message: &Message) -> Result<Name, DnsError> {
        let layout = message.compression_layout()?;
        self.resolve(Some(&layout), message.compression, true)
    }

    pub(crate) fn resolve(
        self,
        layout: Option<&CompressionDict>,
        outer: CompressionPolicy,
        checked: bool,
    ) -> Result<Name, DnsError> {
        self.check_structure()?;
        if checked {
            self.check_policy(outer)?;
        }
        let mut parts = NameParts {
            policy: self.policy,
            ..NameParts::default()
        };
        if self
            .labels
            .iter()
            .any(|label| label.compression_policy() != CompressionPolicy::Allow)
        {
            parts.policies = self.labels.iter().map(Label::compression_policy).collect();
        }
        for label in self.labels {
            match label {
                Label::Literal { bytes, .. } => parts.labels.push(bytes),
                Label::Pointer { target, .. } => {
                    let layout = layout.ok_or(DnsError::PointerNeedsMessage(target))?;
                    let suffix = Name::decode_exact(layout.target(target, None)?)?;
                    let index = u8::try_from(parts.labels.len())
                        .expect("bounded name has at most 127 labels");
                    parts.pointer = Some((index, target));
                    parts.pinned = true;
                    parts.labels.extend(suffix.0.labels);
                }
            }
        }
        let name = Name(parts);
        name.check_structure()?;
        Ok(name)
    }
}

impl TryFrom<EncodedName> for Name {
    type Error = DnsError;

    fn try_from(encoded: EncodedName) -> Result<Self, Self::Error> {
        encoded.resolve(None, CompressionPolicy::Allow, true)
    }
}

/// Constructs a resolved name or its explicitly specified wire spelling.
#[derive(Debug, Default)]
pub struct NameBuilder<P = Flexible, T = NoPointer> {
    /// Labels in the order supplied by the caller.
    labels: Vec<Label>,

    /// Permission inherited by the labels.
    policy: CompressionPolicy,

    /// Static permission and pointer choices.
    state: PhantomData<(P, T)>,
}

impl<P, T> NameBuilder<P, T> {
    fn state<A, B>(self, policy: CompressionPolicy) -> NameBuilder<A, B> {
        NameBuilder {
            labels: self.labels,
            policy,
            state: PhantomData,
        }
    }

    /// Append a label selected at runtime.
    #[must_use]
    pub fn label(mut self, label: Label) -> Self {
        self.labels.push(label);
        self
    }

    /// Set a runtime permission for this name.
    #[must_use]
    pub fn compression_policy(self, policy: CompressionPolicy) -> NameBuilder<Flexible, T> {
        self.state(policy)
    }

    /// Statically require literal output.
    #[must_use]
    pub fn literal_only(self) -> NameBuilder<LiteralOutput, T> {
        self.state(CompressionPolicy::LiteralOnly)
    }

    /// Statically exclude this name from compression and future references.
    #[must_use]
    pub fn never_compress(self) -> NameBuilder<LiteralOutput, T> {
        self.state(CompressionPolicy::Never)
    }

    /// Append a statically known terminal pointer.
    #[must_use]
    pub fn pointer(mut self, pointer: CompressionPointer) -> NameBuilder<P, WithPointer> {
        self.labels.push(Label::pointer(pointer));
        let policy = self.policy;
        self.state(policy)
    }

    /// Preserve the requested spelling and check its representation.
    ///
    /// # Errors
    /// Rejects invalid literal lengths and nonterminal pointers.
    pub fn build_as_specified(self) -> Result<EncodedName, DnsError> {
        let encoded = EncodedName {
            labels: self.labels,
            policy: self.policy,
        };
        encoded.check_structure()?;
        Ok(encoded)
    }
}

impl<P, T> NameBuilder<P, T>
where
    (P, T): Compatible,
{
    /// Validate and build a standalone name.
    ///
    /// # Errors
    /// A pointer requires message context; use [`Self::build_in`] to resolve it.
    pub fn build(self) -> Result<Name, DnsError> {
        self.build_as_specified()?.try_into()
    }

    /// Validate and resolve against the compressed layout of an existing message.
    ///
    /// # Errors
    /// Reports invalid labels, prohibited pointers, or an ineligible target offset.
    pub fn build_in(self, message: &Message) -> Result<Name, DnsError> {
        self.build_as_specified()?.resolve_in(message)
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
        self.check_structure()?;
        self.check_policy(CompressionPolicy::Allow)
    }

    pub(crate) fn check_policy(&self, outer: CompressionPolicy) -> Result<(), DnsError> {
        if let Some((index, pointer)) = self.pin() {
            let policy = self.label_policy(index).max(outer);
            if policy != CompressionPolicy::Allow {
                return Err(DnsError::PointerForbidden {
                    slot: None,
                    pointer,
                    label_index: index,
                    policy,
                });
            }
        }
        Ok(())
    }

    /// The permission applied to the whole name.
    #[must_use]
    pub fn compression_policy(&self) -> CompressionPolicy {
        self.0.policy
    }

    pub(crate) fn label_policy(&self, index: usize) -> CompressionPolicy {
        self.0
            .policy
            .max(self.0.policies.get(index).copied().unwrap_or_default())
    }

    pub(crate) fn pin(&self) -> Option<(usize, CompressionPointer)> {
        self.0
            .pointer
            .filter(|_| self.0.pinned)
            .map(|(i, p)| (usize::from(i), p))
    }

    pub(crate) fn check_structure(&self) -> Result<(), DnsError> {
        let mut expanded_len = 1;
        for label in self.labels() {
            count_literal(label, &mut expanded_len)?;
        }
        Ok(())
    }

    /// Emit expanded labels at the current message offset.
    pub(crate) fn write_literal(&self, bytes: &mut Vec<u8>) -> Result<(), DnsError> {
        self.0.check_encoding(bytes.len() * 8)?;
        self.0.append_literal(bytes);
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
            .map(Label::literal)
            .collect();
        if let Some((_, pointer)) = self.0.pointer {
            labels.push(Label::pointer(pointer));
        }
        for (label, policy) in labels.iter_mut().zip(&self.0.policies) {
            label.set_policy(*policy);
        }
        EncodedName {
            labels,
            policy: self.0.policy,
        }
    }

    pub(crate) fn requested_len(&self) -> usize {
        if self.pin().is_some() {
            self.spelling_len()
        } else {
            self.byte_len()
        }
    }

    pub(crate) fn observed_pointer(&self) -> bool {
        self.0.pointer.is_some() && !self.0.pinned
    }

    /// Length of the source spelling before a decoded pointer was expanded.
    pub(crate) fn spelling_len(&self) -> usize {
        self.0.pointer.map_or_else(
            || self.byte_len(),
            |(index, _)| {
                2 + self.labels()[..usize::from(index)]
                    .iter()
                    .map(|l| 1 + l.len())
                    .sum::<usize>()
            },
        )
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
    Ok(NameParts {
        labels,
        pointer,
        ..NameParts::default()
    })
}

/// A byte range in a shared, uncompressed name. Length octets preserve
/// label boundaries even for raw labels containing dots or zero bytes.
#[derive(Clone, Debug)]
struct Suffix {
    /// Fully expanded wire bytes including the root terminator. A thin
    /// Arc keeps each map key to two words including the offset.
    wire: Arc<Vec<u8>>,

    /// Starting byte of the first label or the terminator.
    first: usize,
}

impl Borrow<[u8]> for Suffix {
    fn borrow(&self) -> &[u8] {
        &self.wire[self.first..]
    }
}

impl PartialEq for Suffix {
    fn eq(&self, other: &Self) -> bool {
        self.wire[self.first..] == other.wire[other.first..]
    }
}

impl Eq for Suffix {}

impl Hash for Suffix {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.wire[self.first..].hash(state);
    }
}

/// A message-scoped **name-compression dictionary** (RFC 1035 §4.1.4): every label-suffix
/// written during an encode is recorded at its byte offset, so a later name ending in the
/// same suffix is emitted as a 14-bit pointer to the first occurrence instead of repeating
/// the labels.
///
/// Seed one into the sink's scratch (via `BitWriter::with_scratch`) to share
/// compression across names and records. [`Message::to_compressed_bytes`] owns
/// a fresh dictionary for its complete layout. Matching is case-sensitive
/// and preserves all label octets. Names, records and messages encoded with this
/// scratch require byte alignment. After a failed enclosing encode that staged
/// multiple fields, discard the sink or replace its dictionary before retrying.
/// bnb list staging retains scratch changes from items that already succeeded.
///
/// [`Message::to_compressed_bytes`]: crate::Message::to_compressed_bytes
#[derive(Debug, Default)]
pub struct CompressionDict {
    /// Earliest eligible boundary for an automatically substituted suffix.
    offsets: HashMap<Suffix, u16>,

    /// Eligible emitted boundaries, their expanded suffixes and pointer depths.
    targets: HashMap<u16, (Suffix, u32)>,

    /// Accept explicit references to protected boundaries during structural assembly only.
    structural: bool,

    /// Effective message permission.
    pub(crate) policy: CompressionPolicy,

    /// Next byte offset used when reporting a lookup failure.
    pub(crate) position: usize,
}

impl CompressionDict {
    /// A fresh, empty dictionary.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Commit a successfully written record, preserving the earliest spelling.
    pub(crate) fn commit(&mut self, additions: Self) {
        for (suffix, offset) in additions.offsets {
            self.offsets.entry(suffix).or_insert(offset);
        }
        self.targets.extend(additions.targets);
        self.position = additions.position;
    }

    pub(crate) fn stage_structural_names(&mut self) {
        self.structural = true;
    }

    /// A staged record can refer to its own boundaries or to an earlier write.
    fn boundary<'a>(&'a self, offset: u16, prior: Option<&'a Self>) -> Option<&'a (Suffix, u32)> {
        self.targets
            .get(&offset)
            .or_else(|| prior?.targets.get(&offset))
    }

    fn target<'a>(
        &'a self,
        pointer: CompressionPointer,
        prior: Option<&'a Self>,
    ) -> Result<&'a [u8], DnsError> {
        self.boundary(pointer.offset(), prior)
            .map(|(suffix, _)| suffix.borrow())
            .ok_or(DnsError::PointerTarget {
                slot: None,
                pointer,
                position: self.position,
            })
    }

    /// Check both the output boundary and the suffix expected by the caller.
    fn explicit_reference(
        &self,
        parts: &NameParts,
        index: usize,
        pointer: CompressionPointer,
        prior: Option<&Self>,
        wire: &[u8],
    ) -> Result<(usize, u16), DnsError> {
        let effective = self
            .policy
            .max(parts.policy)
            .max(parts.policies.get(index).copied().unwrap_or_default());
        if !self.structural && effective != CompressionPolicy::Allow {
            return Err(DnsError::PointerForbidden {
                slot: None,
                pointer,
                label_index: index,
                policy: effective,
            });
        }
        let first = parts
            .boundaries()
            .nth(index)
            .expect("pinned label boundary");
        if usize::from(pointer.offset()) >= self.position
            || self.target(pointer, prior)? != &wire[first..]
        {
            return Err(DnsError::PointerTarget {
                slot: None,
                pointer,
                position: self.position,
            });
        }
        Ok((first, pointer.offset()))
    }

    /// Reuse an existing key or copy the expanded name once, on its first
    /// new boundary. Structural-only targets stay out of automatic lookup.
    fn intern_suffix(
        &mut self,
        prior: Option<&Self>,
        wire: &[u8],
        first: usize,
        shared: &mut Option<Arc<Vec<u8>>>,
        offset: Option<u16>,
    ) -> Suffix {
        let key = &wire[first..];
        if let Some((known, _)) = prior
            .and_then(|dict| dict.offsets.get_key_value(key))
            .or_else(|| self.offsets.get_key_value(key))
        {
            return known.clone();
        }
        let suffix = Suffix {
            wire: Arc::clone(shared.get_or_insert_with(|| Arc::new(wire.to_vec()))),
            first,
        };
        if let Some(offset) = offset {
            self.offsets.insert(suffix.clone(), offset);
        }
        suffix
    }

    /// Plan the suffix substitution before registering any boundary in the current name.
    fn emit(
        &mut self,
        parts: &NameParts,
        base: usize,
        auto: bool,
        prior: Option<&Self>,
        out: &mut Vec<u8>,
    ) -> Result<(), DnsError> {
        self.position = base;
        let start = out.len();
        parts.append_literal(out);
        let wire = &out[start..];
        let policy = self.policy.max(parts.policy);
        let pin = parts.pointer.filter(|_| parts.pinned);
        let after_restriction = |threshold| {
            parts
                .policies
                .iter()
                .rposition(|&p| p >= threshold)
                .map_or(0, |i| i + 1)
        };
        let first_allowed = after_restriction(CompressionPolicy::LiteralOnly);
        let first_target = after_restriction(CompressionPolicy::Never);
        let replacement = if let Some((index, pointer)) = pin {
            Some(self.explicit_reference(parts, usize::from(index), pointer, prior, wire)?)
        } else if auto && policy == CompressionPolicy::Allow {
            parts
                .boundaries()
                .take(parts.labels.len())
                .skip(first_allowed)
                .find_map(|i| {
                    let suffix = &wire[i..];
                    prior
                        .and_then(|dict| dict.offsets.get(suffix))
                        .or_else(|| self.offsets.get(suffix))
                        .map(|&offset| (i, offset))
                })
        } else {
            None
        };
        let end = replacement.map_or(wire.len() - 1, |(i, _)| i);
        let depth = replacement.map_or(0, |(_, offset)| {
            self.boundary(offset, prior)
                .expect("selected a registered target")
                .1
                + 1
        });
        let mut shared = None;
        for (i, first) in parts.boundaries().enumerate() {
            let offset = base + first;
            if first > end || offset > 0x3fff || depth >= MAX_POINTER_HOPS {
                break;
            }
            let eligible = policy != CompressionPolicy::Never && i >= first_target;
            if eligible || self.structural {
                let offset = u16::try_from(offset).expect("14-bit offset fits u16");
                let suffix =
                    self.intern_suffix(prior, wire, first, &mut shared, eligible.then_some(offset));
                self.targets.insert(offset, (suffix, depth));
            }
        }
        if let Some((first, target)) = replacement {
            out.truncate(start + first);
            out.extend_from_slice(&(0xc000 | target).to_be_bytes());
        }
        self.position = base + (out.len() - start);
        Ok(())
    }

    pub(crate) fn write_name(
        &mut self,
        name: &Name,
        base: usize,
        auto: bool,
        prior: Option<&Self>,
        out: &mut Vec<u8>,
    ) -> Result<(), DnsError> {
        name.0.check_encoding(base * 8)?;
        self.emit(&name.0, base, auto, prior, out)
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

impl NameParts {
    /// Expanded byte offsets of the labels followed by the root.
    fn boundaries(&self) -> impl Iterator<Item = usize> {
        std::iter::once(0).chain(self.labels.iter().scan(0, |pos, label| {
            *pos += 1 + label.len();
            Some(*pos)
        }))
    }

    /// Append an already checked name, also used as the compression lookup key.
    fn append_literal(&self, out: &mut Vec<u8>) {
        for label in &self.labels {
            out.push(u8::try_from(label.len()).expect("validated literal length"));
            out.extend_from_slice(label);
        }
        out.push(0);
    }

    /// Check all raw labels before updating the dictionary, retaining their wire positions.
    fn check_encoding(&self, at: usize) -> Result<(), DnsError> {
        let mut expanded_len = 1;
        for label in &self.labels {
            let label_at = at
                .checked_add((expanded_len - 1) * 8)
                .ok_or_else(|| BitError::new(bnb::ErrorKind::PositionOverflow, at))?;
            label_length(label, label_at)?;
            count_literal(label, &mut expanded_len).map_err(|e| e.into_codec(label_at))?;
        }
        Ok(())
    }
}

/// Encode resolved labels against the layout of the destination message.
fn encode_name<K: Sink>(parts: &NameParts, w: &mut K) -> Result<(), BitError> {
    let at = w.bit_pos();
    if let Some(dict) = w
        .scratch()
        .and_then(|s| s.downcast_mut::<CompressionDict>())
    {
        if at % 8 != 0 {
            return Err(BitError::new(bnb::ErrorKind::NotByteAligned, at));
        }
        parts.check_encoding(at).map_err(|e| e.into_codec(at))?;
        let mut additions = CompressionDict::new();
        additions.policy = dict.policy;
        let mut bytes = Vec::new();
        additions
            .emit(parts, at / 8, true, Some(dict), &mut bytes)
            .map_err(|e| e.into_codec(at))?;
        w.write_bytes(&bytes)?;
        if let Some(dict) = w
            .scratch()
            .and_then(|s| s.downcast_mut::<CompressionDict>())
        {
            dict.commit(additions);
        }
        return Ok(());
    }
    write_literals(parts, w)
}

/// Check the entire name before writing any part of a literal spelling.
fn write_literals<K: Sink>(parts: &NameParts, w: &mut K) -> Result<(), BitError> {
    let at = w.bit_pos();
    parts.check_encoding(at).map_err(|e| e.into_codec(at))?;
    for label in &parts.labels {
        w.write(u8::try_from(label.len()).expect("validated literal length"))?;
        w.write_bytes(label)?;
    }
    w.write(0u8)
}

/// Write a resolved name literally for standalone structured RDATA codecs.
/// Message encoding also tracks these literal boundaries and honors checked explicit
/// pointers in the RFC 1035 name-bearing RDATA formats.
///
/// # Errors
/// [`BitError`] on an unrepresentable name or a sink write failure.
pub fn write_name_uncompressed<K: Sink>(name: &Name, w: &mut K) -> Result<(), BitError> {
    write_literals(&name.0, w)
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
    fn standalone_names_and_rdata_enforce_the_same_literal_limits() {
        for labels in [vec![vec![]], vec![vec![1; 63]; 4]] {
            let name = Name::from(labels);
            assert!(name.to_bytes().is_err());
            assert!(crate::RData::Cname(name).to_bytes().is_err());
        }
        let longest = Name::from(vec![vec![1]; 127]);
        let bytes = crate::RData::Cname(longest.clone()).to_bytes().unwrap();
        assert_eq!(bytes.len(), 255);
        assert_eq!(Name::decode_exact(&bytes).unwrap(), longest);
    }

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
        let err = encode_name(&n.0, &mut w).unwrap_err();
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
        encode_name(&"example.com".parse::<Name>().unwrap().0, &mut w).unwrap();
        encode_name(&"www.example.com".parse::<Name>().unwrap().0, &mut w).unwrap();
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
        encode_name(&name.0, &mut compressed).unwrap();
        // A first, unique occurrence is written in full (nothing to point at yet).
        assert_eq!(compressed.into_bytes(), name.to_bytes().unwrap());
    }

    #[test]
    fn offsets_past_the_14_bit_limit_are_not_recorded() {
        let name: Name = "com".parse().unwrap();
        let literal = name.to_bytes().unwrap();
        for (offset, repeated) in [(0x3fff, &[0xff, 0xff][..]), (0x4000, &literal[..])] {
            let mut sink = BitWriter::new().with_scratch(Box::new(CompressionDict::new()));
            sink.write_bytes(&vec![0; offset]).unwrap();
            encode_name(&name.0, &mut sink).unwrap();
            encode_name(&name.0, &mut sink).unwrap();
            assert_eq!(&sink.into_bytes()[offset + literal.len()..], repeated);
        }
    }
}
