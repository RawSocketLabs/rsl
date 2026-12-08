//! Message assembly, nested validation and resolution of caller-supplied names.
use crate::compression::{Compatible, Flexible, LiteralOutput, NoPointer, WithPointer};
use crate::wire::Wire;
use crate::{
    CompressionPolicy, DnsError, EncodedName, Header, Message, Name, NameBuilder, QClass, QType,
    Question, Record, Result, WireLen,
};
use bnb::{BuilderError, NormalizeEnumAliases};
use std::collections::BTreeMap;
use std::marker::PhantomData;

/// Section containing a resource record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecordSection {
    /// Answer section.
    Answer,

    /// Authority section.
    Authority,

    /// Additional section.
    Additional,
}

/// A question or record field selected for layout-dependent name construction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameSlot {
    /// Name in the question section.
    Question(usize),

    /// Owner of an answer record.
    Answer(usize),

    /// Owner of an authority record.
    Authority(usize),

    /// Owner of an additional record.
    Additional(usize),

    /// A structured name in RDATA, indexed in wire order.
    Rdata {
        /// Section containing the record.
        section: RecordSection,

        /// Zero-based record index.
        record: usize,

        /// Zero for NS, CNAME, PTR, MX and SOA MNAME; one for SOA RNAME.
        name: usize,
    },
}

impl NameSlot {
    pub(crate) fn rdata(self, name: usize) -> Self {
        let (section, record) = match self {
            Self::Answer(i) => (RecordSection::Answer, i),
            Self::Authority(i) => (RecordSection::Authority, i),
            Self::Additional(i) => (RecordSection::Additional, i),
            slot => return slot,
        };
        Self::Rdata {
            section,
            record,
            name,
        }
    }
}

/// The four DNS sections and their pending wire spellings.
#[derive(Debug, Default)]
struct Fields {
    /// Required DNS header.
    header: Option<Header>,

    /// Questions in wire order.
    questions: Vec<Question>,

    /// Records in the answer section.
    answers: Vec<Record>,

    /// Records in the authority section.
    authorities: Vec<Record>,

    /// Records in the additional section.
    additional: Vec<Record>,

    /// Wire spellings waiting for their destination position.
    pending: BTreeMap<NameSlot, EncodedName>,
}

/// Assemble DNS sections and resolve explicit targets in output order.
#[derive(Debug, Default)]
pub struct MessageBuilder<P = Flexible, T = NoPointer> {
    /// Values supplied by the caller.
    fields: Fields,

    /// Permission inherited by all sections.
    policy: CompressionPolicy,

    /// Static compression permission and pointer selection.
    state: PhantomData<(P, T)>,
}

impl<P, T> MessageBuilder<P, T> {
    fn state<A, B>(self, policy: CompressionPolicy) -> MessageBuilder<A, B> {
        MessageBuilder {
            fields: self.fields,
            policy,
            state: PhantomData,
        }
    }

    /// Set the message header.
    #[must_use]
    pub fn header(mut self, value: Header) -> Self {
        self.fields.header = Some(value);
        self
    }

    /// Set the questions in wire order.
    #[must_use]
    pub fn questions(mut self, value: Vec<Question>) -> Self {
        self.fields.questions = value;
        self
    }

    /// Set the answer records.
    #[must_use]
    pub fn answers(mut self, value: Vec<Record>) -> Self {
        self.fields.answers = value;
        self
    }

    /// Set the authority records.
    #[must_use]
    pub fn authorities(mut self, value: Vec<Record>) -> Self {
        self.fields.authorities = value;
        self
    }

    /// Set the additional records.
    #[must_use]
    pub fn additional(mut self, value: Vec<Record>) -> Self {
        self.fields.additional = value;
        self
    }

    /// Set a runtime compression policy.
    #[must_use]
    pub fn compression_policy(self, policy: CompressionPolicy) -> MessageBuilder<Flexible, T> {
        self.state(policy)
    }

    /// Statically require literal output.
    #[must_use]
    pub fn literal_only(self) -> MessageBuilder<LiteralOutput, T> {
        self.state(CompressionPolicy::LiteralOnly)
    }

    /// Statically exclude every name from compression and from use as a target.
    #[must_use]
    pub fn never_compress(self) -> MessageBuilder<LiteralOutput, T> {
        self.state(CompressionPolicy::Never)
    }

    /// Resolve a question, record owner or structured RDATA name when its position is known.
    #[must_use]
    pub fn encoded_name(mut self, slot: NameSlot, name: EncodedName) -> Self {
        self.fields.pending.insert(slot, name);
        self
    }

    /// Append a question whose name is supplied in wire form.
    #[must_use]
    pub fn encoded_question(mut self, name: EncodedName, qtype: QType, qclass: QClass) -> Self {
        let index = self.fields.questions.len();
        self.fields.questions.push(Question {
            name: Name::root(),
            qtype,
            qclass,
        });
        self.encoded_name(NameSlot::Question(index), name)
    }

    /// Bind a statically pointer-bearing name to its field in the final message.
    ///
    /// # Errors
    /// Reports an invalid name spelling.
    pub fn pointer_name(
        self,
        slot: NameSlot,
        name: NameBuilder<Flexible, WithPointer>,
    ) -> Result<MessageBuilder<P, WithPointer>> {
        let policy = self.policy;
        Ok(self
            .encoded_name(slot, name.build_as_specified()?)
            .state(policy))
    }

    /// Build representable fields and preserve explicit counts and policy choices.
    /// A name containing a pointer still needs a resolvable suffix to become a `Name`.
    ///
    /// # Errors
    /// Reports missing fields, wire limits and targets without a usable message context.
    pub fn build_as_specified(self) -> Result<Message> {
        self.assemble(false)
    }

    fn assemble(self, checked: bool) -> Result<Message> {
        let Fields {
            header,
            questions,
            answers,
            authorities,
            additional,
            mut pending,
        } = self.fields;
        let mut msg = Message {
            compression: self.policy,
            header: header.ok_or(BuilderError::MissingField("header"))?,
            questions,
            answers,
            authorities,
            additional,
        }
        .into_normalized_enum_aliases();
        if !pending.is_empty() {
            let mut wire = Wire::new(self.policy, true);
            wire.bytes.resize(12, 0);
            if !checked {
                wire.dict.stage_structural_names();
            }
            for (i, q) in msg.questions.iter_mut().enumerate() {
                let slot = NameSlot::Question(i);
                wire.at_field(slot);
                if let Some(encoded) = pending.remove(&slot) {
                    q.name = encoded
                        .resolve(Some(&wire.dict), self.policy, checked)
                        .map_err(|e| e.at_name(slot))?;
                }
                wire.question(q)?;
            }
            for (records, slot, section) in [
                (
                    &mut msg.answers,
                    NameSlot::Answer as fn(usize) -> NameSlot,
                    RecordSection::Answer,
                ),
                (
                    &mut msg.authorities,
                    NameSlot::Authority,
                    RecordSection::Authority,
                ),
                (
                    &mut msg.additional,
                    NameSlot::Additional,
                    RecordSection::Additional,
                ),
            ] {
                for (i, r) in records.iter_mut().enumerate() {
                    let owner = slot(i);
                    wire.at_field(owner);
                    if let Some(encoded) = pending.remove(&owner) {
                        r.name = encoded
                            .resolve(Some(&wire.dict), self.policy, checked)
                            .map_err(|e| e.at_name(owner))?;
                    }
                    let mut resolved = [None, None];
                    wire.record_with(r, |dict, index| {
                        let name = pending
                            .remove(&NameSlot::Rdata {
                                section,
                                record: i,
                                name: index,
                            })
                            .map(|encoded| {
                                encoded
                                    .resolve(Some(dict), self.policy, checked)
                                    .map_err(|e| e.at_name(owner.rdata(index)))
                            })
                            .transpose()?;
                        resolved[index].clone_from(&name);
                        Ok(name)
                    })?;
                    for (field, replacement) in r.data.names_mut().zip(resolved) {
                        if let Some(name) = replacement {
                            *field = name;
                        }
                    }
                }
            }
            if let Some((slot, _)) = pending.first_key_value() {
                return Err(DnsError::Validation(format!(
                    "missing DNS name at {slot:?}"
                )));
            }
        }
        if checked {
            msg.validate()?;
        } else {
            msg.check_structure()?;
        }
        Ok(msg)
    }
}

impl<P, T> MessageBuilder<P, T>
where
    (P, T): Compatible,
{
    /// Build and validate the complete message in its selected compression layout.
    ///
    /// # Errors
    /// Reports representation, policy, target, section-count and record validation failures.
    pub fn build(self) -> Result<Message> {
        self.assemble(true)
    }
}

impl Message {
    /// Compression permission inherited by this message's names.
    #[must_use]
    pub fn compression_policy(&self) -> CompressionPolicy {
        self.compression
    }

    /// Start a message builder with automatic compression permitted.
    #[must_use]
    pub fn builder() -> MessageBuilder {
        MessageBuilder::default()
    }

    fn counts(&self) -> [(&'static str, WireLen<u16>, usize); 4] {
        [
            ("qdcount", self.header.qdcount, self.questions.len()),
            ("ancount", self.header.ancount, self.answers.len()),
            ("nscount", self.header.nscount, self.authorities.len()),
            ("arcount", self.header.arcount, self.additional.len()),
        ]
    }

    fn check_structure(&self) -> Result<()> {
        for (_, _, len) in self.counts() {
            WireLen::<u16>::auto().resolve_count(len)?;
        }
        for q in &self.questions {
            q.check_structure()?;
        }
        for r in self.records_in_order() {
            r.check_structure()?;
        }
        Ok(())
    }

    /// Recheck header counts, child values and explicit targets against the current layout.
    ///
    /// # Errors
    /// Returns the first invalid field, policy conflict or obsolete pointer target.
    pub fn validate(&self) -> Result<()> {
        self.header.validate()?;
        for (field, count, actual) in self.counts() {
            WireLen::<u16>::auto().resolve_count(actual)?;
            if let WireLen::Set(declared) = count {
                if usize::from(declared) != actual {
                    return Err(DnsError::LengthMismatch {
                        field,
                        declared,
                        actual,
                    });
                }
            }
        }
        if self.has_pins() {
            self.compression_layout()?;
        }
        for q in &self.questions {
            q.validate()?;
        }
        for r in self.records_in_order() {
            r.validate()?;
        }
        Ok(())
    }
}
