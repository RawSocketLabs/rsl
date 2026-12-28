//! Check instruction form and original operands before replacing anything.
//! An optional access may only remain in code the verifier can discard.

use super::{CoreKind, CoreRelocation, Error, Fact, Record, Width};

/// A single target decision at an original instruction boundary.
pub(in crate::image) struct Patch {
    /// Local ID used for diagnostics.
    type_id: u32,

    /// Requested operand.
    kind: CoreKind,

    /// Expected local value and memory width.
    original: Fact,

    /// Resolved value. Missing required fields must be unreachable.
    target: Option<Fact>,
}

/// A complete validated replacement, ready for each linked copy.
pub(in crate::image) struct Patched {
    /// One or two slots, determined by the original opcode.
    bytes: [u8; 16],

    /// The original instruction form determines how many slots to write.
    len: usize,

    /// Filled with the destination slot number on each copy.
    report: CoreRelocation,
}

impl Patched {
    pub(in crate::image) fn write(&self, dest: &mut [u8], instruction: u32) -> CoreRelocation {
        dest[..self.len].copy_from_slice(&self.bytes[..self.len]);
        CoreRelocation {
            instruction,
            ..self.report
        }
    }
}

fn size_code(size: u32) -> Result<u8, Error> {
    match size {
        1 => Ok(0x10),
        2 => Ok(0x08),
        4 => Ok(0),
        8 => Ok(0x18),
        _ => Err(Error::Invalid("CO-RE memory width")),
    }
}

fn immediate(value: u64, alu32: bool) -> Result<[u8; 4], Error> {
    // ALU64 sign-extends a 32-bit immediate. A positive unsigned value
    // with bit 31 set needs a wide constant or an ALU32 instruction.
    if alu32 {
        if let Ok(bits) = u32::try_from(value) {
            return Ok(bits.to_ne_bytes());
        }
    }
    let signed = i64::from_ne_bytes(value.to_ne_bytes());
    i32::try_from(signed)
        .map(i32::to_ne_bytes)
        .map_err(|_| Error::Limit("CO-RE immediate"))
}

impl Patch {
    pub(super) fn new(record: &Record<'_>, original: Fact, target: Option<Fact>) -> Self {
        Self {
            type_id: record.root.id(),
            kind: record.kind,
            original,
            target,
        }
    }

    fn memory(&self, bytes: &mut [u8]) -> Result<bool, Error> {
        let mode = bytes[0] & 0xe0;
        let class = bytes[0] & 7;
        if self.kind != CoreKind::FieldByteOffset
            || !(mode == 0x60 || (class == 1 && mode == 0x80) || (class == 3 && mode == 0xc0))
        {
            return Err(Error::Invalid("CO-RE memory instruction"));
        }
        let offset = |n| {
            i16::try_from(n)
                .map(i16::to_ne_bytes)
                .map_err(|_| Error::Limit("CO-RE memory offset"))
        };
        if self.original.validate && bytes[2..4] != offset(self.original.value)? {
            return Err(Error::Invalid("CO-RE original memory offset"));
        }
        let Some(target) = self.target else {
            return Ok(false);
        };
        bytes[2..4].copy_from_slice(&offset(target.value)?);
        match (self.original.memory, target.memory) {
            (Some((a, source)), Some((b, dest))) if a != b => {
                if source == Width::Fixed || source != dest || mode != 0x60 {
                    return Ok(false);
                }
                if bytes[0] & 0x18 != size_code(a)? {
                    return Err(Error::Invalid("CO-RE original load/store width"));
                }
                bytes[0] = (bytes[0] & !0x18) | size_code(b)?;
            }
            (None, Some(_)) | (Some(_), None) => return Ok(false),
            _ => {}
        }
        Ok(true)
    }

    pub(in crate::image) fn apply(self, body: &[u8], src: u8) -> Result<Patched, Error> {
        // The linker already checked the second slot of each wide constant.
        let mut bytes = [0; 16];
        let len = if body[0] == 0x18 { 16 } else { 8 };
        bytes[..len].copy_from_slice(&body[..len]);
        let available = match bytes[0] & 7 {
            4 | 7 if bytes[0] & 8 == 0 && !matches!(bytes[0] >> 4, 8 | 13) => {
                let alu32 = bytes[0] & 7 == 4;
                if self.original.validate && bytes[4..8] != immediate(self.original.value, alu32)? {
                    return Err(Error::Invalid("CO-RE original immediate"));
                }
                if let Some(target) = self.target {
                    bytes[4..8].copy_from_slice(&immediate(target.value, alu32)?);
                }
                self.target.is_some()
            }
            1..=3 => self.memory(&mut bytes)?,
            0 if bytes[0] == 0x18 && src == 0 && bytes[2..4] == [0; 2] => {
                let low = |n: u64| {
                    u32::try_from(n & 0xffff_ffff)
                        .expect("low word")
                        .to_ne_bytes()
                };
                let high = |n: u64| u32::try_from(n >> 32).expect("high word").to_ne_bytes();
                if self.original.validate
                    && (bytes[4..8] != low(self.original.value)
                        || bytes[12..] != high(self.original.value))
                {
                    return Err(Error::Invalid("CO-RE original wide immediate"));
                }
                if let Some(target) = self.target {
                    bytes[4..8].copy_from_slice(&low(target.value));
                    bytes[12..].copy_from_slice(&high(target.value));
                }
                self.target.is_some()
            }
            _ => return Err(Error::Invalid("CO-RE instruction form")),
        };
        if !available {
            // Same diagnostic marker as Linux tools/lib/bpf/relo_core.c.
            // Each slot is now a separate invalid helper call.
            for slot in bytes[..len].chunks_exact_mut(8) {
                slot[..4].copy_from_slice(&[0x85, 0, 0, 0]);
                slot[4..].copy_from_slice(&0x0bad_2310u32.to_ne_bytes());
            }
        }
        let report = CoreRelocation {
            instruction: 0,
            type_id: self.type_id,
            kind: self.kind,
            value: self.target.filter(|_| available).map(|t| t.value),
        };
        Ok(Patched { bytes, len, report })
    }
}
