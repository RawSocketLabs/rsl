//! Encoding a DNS message in wire order, with one dictionary for that layout.
use crate::{
    CompressionDict, CompressionPolicy, Message, Name, NameSlot, Question, RData, Record, Result,
    WireLen,
};
use bnb::{BitEncode, BitError, BitWriter, ErrorKind, Layout, Sink};

/// Translate a staged encoding error to its absolute position without wrapping.
fn at_offset(mut error: BitError, base: usize) -> BitError {
    match error.at.checked_add(base) {
        Some(at) => {
            error.at = at;
            error
        }
        None => BitError::new(ErrorKind::PositionOverflow, base),
    }
}

/// Translate a staged byte position to bits without overflowing on narrow targets.
fn bit_offset(base: usize, local: usize) -> std::result::Result<usize, BitError> {
    base.checked_add(local)
        .and_then(|bytes| bytes.checked_mul(8))
        .ok_or_else(|| BitError::new(ErrorKind::PositionOverflow, base.saturating_mul(8)))
}

/// Bytes and label boundaries for one encoding pass.
pub(crate) struct Wire<'a> {
    /// Boundaries already in the sink when staging one streaming record.
    prior: Option<&'a CompressionDict>,

    /// Complete fields written in message order.
    pub(crate) bytes: Vec<u8>,

    /// Eligible suffixes already written.
    pub(crate) dict: CompressionDict,

    /// Whether the destination uses compression.
    compressed: bool,

    /// Owner or question currently being written.
    field: Option<NameSlot>,

    /// Position of the first output byte within the containing message.
    base: usize,
}

impl Wire<'_> {
    pub(crate) fn new(policy: CompressionPolicy, compressed: bool) -> Self {
        let mut dict = CompressionDict::new();
        dict.policy = policy;
        Self {
            prior: None,
            bytes: Vec::new(),
            dict,
            compressed,
            base: 0,
            field: None,
        }
    }

    pub(crate) fn at_field(&mut self, slot: NameSlot) {
        self.field = Some(slot);
        self.dict.position = self.base + self.bytes.len();
    }

    fn name(&mut self, name: &Name, auto: bool) -> Result<()> {
        bit_offset(self.base, self.bytes.len())?;
        if self.compressed {
            self.dict.write_name(
                name,
                self.base + self.bytes.len(),
                auto,
                self.prior,
                &mut self.bytes,
            )
        } else {
            name.write_literal(&mut self.bytes)
        }
    }

    pub(crate) fn question(&mut self, q: &Question) -> Result<()> {
        self.name(&q.name, true).map_err(|e| match self.field {
            Some(f) => e.at_name(f),
            None => e,
        })?;
        self.bytes
            .extend_from_slice(&u16::from(q.qtype).to_be_bytes());
        self.bytes
            .extend_from_slice(&u16::from(q.qclass).to_be_bytes());
        Ok(())
    }

    fn rdata_name(
        &mut self,
        original: &Name,
        index: usize,
        resolve: &mut impl FnMut(&CompressionDict, usize) -> Result<Option<Name>>,
    ) -> Result<()> {
        self.dict.position = self.base + self.bytes.len();
        let resolved = resolve(&self.dict, index)?;
        self.name(resolved.as_ref().unwrap_or(original), false)
            .map_err(|e| match self.field {
                Some(f) => e.at_name(f.rdata(index)),
                None => e,
            })
    }

    pub(crate) fn record(&mut self, record: &Record) -> Result<()> {
        self.record_with(record, |_, _| Ok(None))
    }

    /// Resolve pending RDATA fields exactly where their bytes will appear.
    pub(crate) fn record_with(
        &mut self,
        record: &Record,
        mut resolve: impl FnMut(&CompressionDict, usize) -> Result<Option<Name>>,
    ) -> Result<()> {
        self.name(&record.name, true)
            .map_err(|e| match self.field {
                Some(f) => e.at_name(f),
                None => e,
            })?;
        self.bytes
            .extend_from_slice(&u16::from(record.rtype).to_be_bytes());
        self.bytes
            .extend_from_slice(&u16::from(record.class).to_be_bytes());
        self.bytes.extend_from_slice(&record.ttl.to_be_bytes());
        let length_at = self.bytes.len();
        self.bytes.extend_from_slice(&[0, 0]);
        match &record.data {
            RData::Cname(n) | RData::Ptr(n) | RData::Ns(n) => {
                self.rdata_name(n, 0, &mut resolve)?;
            }
            RData::Mx(mx) => {
                self.bytes.extend_from_slice(&mx.preference.to_be_bytes());
                self.rdata_name(&mx.exchange, 0, &mut resolve)?;
            }
            RData::Soa(soa) => {
                self.rdata_name(&soa.mname, 0, &mut resolve)?;
                self.rdata_name(&soa.rname, 1, &mut resolve)?;
                for value in [soa.serial, soa.refresh, soa.retry, soa.expire, soa.minimum] {
                    self.bytes.extend_from_slice(&value.to_be_bytes());
                }
            }
            data => {
                data.check_wire_limits().map_err(|e| {
                    let error = e.into_codec(0);
                    // CAA has its own one-byte tag count after the flags.
                    // Other payload limits belong to the record's RDLENGTH.
                    let offset = if matches!(error.kind, ErrorKind::CountOutOfRange { bits: 8, .. })
                    {
                        length_at + 3
                    } else {
                        length_at
                    };
                    match bit_offset(self.base, offset) {
                        Ok(at) => at_offset(error, at),
                        Err(error) => error,
                    }
                })?;
                let payload_start = self.bytes.len();
                bit_offset(self.base, payload_start)?;
                let base = bit_offset(self.base, 0)?;
                let mut writer =
                    BitWriter::from_bytes(core::mem::take(&mut self.bytes), Layout::default())?;
                let result = data.bit_encode(&mut writer);
                self.bytes = writer.into_bytes();
                if let Err(error) = result {
                    self.bytes.truncate(payload_start);
                    return Err(at_offset(error, base).into());
                }
            }
        }
        let actual = self.bytes.len() - length_at - 2;
        let length = match record.rdlength {
            WireLen::Set(n) if !record.length_matches(n) => n,
            _ => u16::try_from(actual).map_err(|_| match bit_offset(self.base, length_at) {
                Ok(at) => BitError::count_out_of_range(actual, 16, at),
                Err(error) => error,
            })?,
        };
        self.bytes[length_at..length_at + 2].copy_from_slice(&length.to_be_bytes());
        Ok(())
    }
}

impl Message {
    pub(crate) fn wire(&self, compressed: bool) -> Result<Wire<'static>> {
        let mut wire = Wire::new(self.compression, compressed);
        let mut header = self.header;
        for (field, len, name, at) in [
            (&mut header.qdcount, self.questions.len(), "qdcount", 32),
            (&mut header.ancount, self.answers.len(), "ancount", 48),
            (&mut header.nscount, self.authorities.len(), "nscount", 64),
            (&mut header.arcount, self.additional.len(), "arcount", 80),
        ] {
            *field = field
                .resolve_count(len)
                .map_err(|e| at_offset(e, at).in_field(name))?;
        }
        wire.bytes = header.to_bytes()?;
        for (i, q) in self.questions.iter().enumerate() {
            wire.at_field(NameSlot::Question(i));
            wire.question(q)?;
        }
        for (records, slot) in [
            (&self.answers, NameSlot::Answer as fn(usize) -> NameSlot),
            (&self.authorities, NameSlot::Authority),
            (&self.additional, NameSlot::Additional),
        ] {
            for (i, r) in records.iter().enumerate() {
                wire.at_field(slot(i));
                wire.record(r)?;
            }
        }
        wire.dict.position = wire.bytes.len();
        Ok(wire)
    }

    pub(crate) fn records_in_order(&self) -> impl Iterator<Item = &Record> {
        self.answers
            .iter()
            .chain(&self.authorities)
            .chain(&self.additional)
    }

    pub(crate) fn compression_layout(&self) -> Result<CompressionDict> {
        Ok(self.wire(true)?.dict)
    }

    /// Encode with suffix compression under the message, name and label policies.
    ///
    /// # Errors
    /// Returns an error for an invalid field or a stale or forbidden explicit pointer.
    pub fn to_compressed_bytes(&self) -> std::result::Result<Vec<u8>, BitError> {
        self.wire(true)
            .map(|w| w.bytes)
            .map_err(|e| e.into_codec(0))
    }

    pub(crate) fn has_pins(&self) -> bool {
        self.questions.iter().any(|q| q.name.pin().is_some())
            || self
                .records_in_order()
                .any(|r| r.name.pin().is_some() || r.data.names().any(|n| n.pin().is_some()))
    }

    /// Encode every resolved name literally and recheck explicitly requested targets.
    ///
    /// # Errors
    /// Reports invalid fields and pointers invalidated by changes to the message.
    pub fn to_bytes(&self) -> std::result::Result<Vec<u8>, BitError> {
        // Report invalid labels in the requested layout, even when a pinned name precedes them.
        let bytes = self.wire(false).map_err(|e| e.into_codec(0))?.bytes;
        if self.has_pins() {
            self.compression_layout().map_err(|e| e.into_codec(0))?;
        }
        Ok(bytes)
    }
}

impl BitEncode for Message {
    fn bit_encode<K: Sink>(&self, w: &mut K) -> std::result::Result<(), BitError> {
        let at = w.bit_pos();
        let compressed = w.scratch().is_some_and(|s| s.is::<CompressionDict>());
        if compressed && at % 8 != 0 {
            return Err(BitError::new(ErrorKind::NotByteAligned, at));
        }
        let bytes = if compressed {
            self.to_compressed_bytes()
        } else {
            self.to_bytes()
        }
        .map_err(|e| at_offset(e, at))?;
        w.write_bytes(&bytes)
    }
}

impl Record {
    /// Encode this record with expanded names.
    ///
    /// # Errors
    /// Reports unrepresentable owner names or payloads.
    pub fn to_bytes(&self) -> std::result::Result<Vec<u8>, BitError> {
        let mut wire = Wire::new(CompressionPolicy::Allow, false);
        wire.record(self).map_err(|e| e.into_codec(0))?;
        Ok(wire.bytes)
    }
}

impl BitEncode for Record {
    fn bit_encode<K: Sink>(&self, w: &mut K) -> std::result::Result<(), BitError> {
        let at = w.bit_pos();
        let Some(dict) = w
            .scratch()
            .and_then(|s| s.downcast_mut::<CompressionDict>())
        else {
            let bytes = self.to_bytes().map_err(|e| at_offset(e, at))?;
            return w.write_bytes(&bytes);
        };
        if at % 8 != 0 {
            return Err(BitError::new(ErrorKind::NotByteAligned, at));
        }
        let mut wire = Wire::new(dict.policy, true);
        wire.base = at / 8;
        wire.prior = Some(dict);
        wire.record(self).map_err(|e| e.into_codec(at))?;
        let Wire {
            bytes,
            dict: additions,
            ..
        } = wire;
        w.write_bytes(&bytes)?;
        if let Some(dict) = w
            .scratch()
            .and_then(|s| s.downcast_mut::<CompressionDict>())
        {
            dict.commit(additions);
        }
        Ok(())
    }
}

/// Arithmetic at the wire-position boundary needs no large sink allocation.
#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn staged_positions_cannot_wrap_the_bit_counter() {
        let last = usize::MAX / 8;
        assert_eq!(bit_offset(last, 0).unwrap(), last * 8);
        assert_eq!(
            bit_offset(last, 1).unwrap_err().kind,
            ErrorKind::PositionOverflow
        );
        assert_eq!(
            bit_offset(usize::MAX, 1).unwrap_err().kind,
            ErrorKind::PositionOverflow
        );
    }
}
