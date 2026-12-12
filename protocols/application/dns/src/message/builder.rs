//! Message assembly, nested validation and resolution of caller-supplied names.
use super::super::wire::Wire;
use crate::compression::{Compatible, Flexible, LiteralOutput, NoPointer, WithPointer};
use crate::{
    CompressionPolicy, DnsError, EncodedName, Message, Name, NameBuilder, QClass, QType, Question,
    Record, Result, WireLen,
};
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

/// DNS-specific state carried alongside the generated message fields.
#[derive(Debug, Default)]
pub struct Construction<P = Flexible, T = NoPointer> {
    /// Names waiting for their final position within the message.
    pending: BTreeMap<NameSlot, EncodedName>,

    /// Static compression permission and pointer selection.
    state: PhantomData<(P, T)>,
}

/// Generated message field setters with DNS compression and pointer state.
pub type MessageBuilder<P = Flexible, T = NoPointer> = super::MessageBuilder<Construction<P, T>>;

impl<P, T> MessageBuilder<P, T> {
    fn state<A, B>(self) -> MessageBuilder<A, B> {
        self.map_state(|previous| Construction {
            pending: previous.pending,
            state: PhantomData,
        })
    }

    /// Set a runtime compression policy.
    pub fn compression_policy(self, policy: CompressionPolicy) -> MessageBuilder<Flexible, T> {
        self.compression(policy).state()
    }

    /// Statically require literal output.
    pub fn literal_only(self) -> MessageBuilder<LiteralOutput, T> {
        self.compression(CompressionPolicy::LiteralOnly).state()
    }

    /// Statically exclude every name from compression and from use as a target.
    pub fn never_compress(self) -> MessageBuilder<LiteralOutput, T> {
        self.compression(CompressionPolicy::Never).state()
    }

    /// Resolve a question, record owner or structured RDATA name when its position is known.
    pub fn encoded_name(mut self, slot: NameSlot, name: EncodedName) -> Self {
        self.builder_state.pending.insert(slot, name);
        self
    }

    /// Set the question section, discarding bindings for a previous section.
    /// Bindings supplied before the first section still apply to it.
    pub fn questions(mut self, questions: Vec<Question>) -> Self {
        if self.questions.is_some() {
            self.builder_state
                .pending
                .retain(|slot, _| !matches!(slot, NameSlot::Question(_)));
        }
        self.raw_questions(questions)
    }

    /// Replace the answers and discard any bindings for the previous answers.
    pub fn answers(mut self, records: Vec<Record>) -> Self {
        if self.answers.is_some() {
            self.clear_bindings(RecordSection::Answer);
        }
        self.raw_answers(records)
    }

    /// Replace the authorities and discard bindings for the previous authorities.
    pub fn authorities(mut self, records: Vec<Record>) -> Self {
        if self.authorities.is_some() {
            self.clear_bindings(RecordSection::Authority);
        }
        self.raw_authorities(records)
    }

    /// Replace the additional records and discard their previous bindings.
    pub fn additional(mut self, records: Vec<Record>) -> Self {
        if self.additional.is_some() {
            self.clear_bindings(RecordSection::Additional);
        }
        self.raw_additional(records)
    }

    /// Both the owner and structured RDATA names belong to the discarded record.
    fn clear_bindings(&mut self, section: RecordSection) {
        self.builder_state.pending.retain(|slot, _| match slot {
            NameSlot::Question(_) => true,
            NameSlot::Answer(_) => section != RecordSection::Answer,
            NameSlot::Authority(_) => section != RecordSection::Authority,
            NameSlot::Additional(_) => section != RecordSection::Additional,
            NameSlot::Rdata { section: bound, .. } => section != *bound,
        });
    }

    /// Append a question whose name is supplied in wire form.
    pub fn encoded_question(mut self, name: EncodedName, qtype: QType, qclass: QClass) -> Self {
        let questions = self.questions.get_or_insert_with(Vec::new);
        let index = questions.len();
        questions.push(Question {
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
        Ok(self.encoded_name(slot, name.build_as_specified()?).state())
    }

    /// Build representable fields and preserve explicit counts and policy choices.
    /// A name containing a pointer still needs a resolvable suffix to become a `Name`.
    ///
    /// # Errors
    /// Reports missing fields, wire limits and targets without a usable message context.
    pub fn build_as_specified(self) -> Result<Message> {
        self.finish(false)
    }

    fn finish(self, checked: bool) -> Result<Message> {
        let (mut msg, Construction { mut pending, .. }) = self.assemble()?;
        let policy = msg.compression;
        if !pending.is_empty() || (!checked && msg.has_pins()) {
            let mut wire = Wire::new(policy, true);
            wire.bytes.resize(12, 0);
            if !checked {
                wire.dict.stage_structural_names();
            }
            for (i, q) in msg.questions.iter_mut().enumerate() {
                let slot = NameSlot::Question(i);
                wire.at_field(slot);
                if let Some(encoded) = pending.remove(&slot) {
                    q.name = encoded
                        .resolve(Some(&wire.dict), policy, checked)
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
                            .resolve(Some(&wire.dict), policy, checked)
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
                                    .resolve(Some(dict), policy, checked)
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
        self.finish(true)
    }
}

impl Message {
    /// Compression permission inherited by this message's names.
    #[must_use]
    pub fn compression_policy(&self) -> CompressionPolicy {
        self.compression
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
