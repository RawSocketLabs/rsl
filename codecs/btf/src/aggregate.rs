use core::fmt;

use super::{Btf, Definition, Error, Record, unique, valid_query};

const MAX_DEPTH: usize = 32;
const MAX_STEPS: usize = 1 << 20;
const STRIDE: usize = 12;

/// A struct or union definition in its source BTF section.
#[derive(Clone, Copy)]
pub struct Aggregate<'a>(Definition<'a>);

impl fmt::Debug for Aggregate<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Aggregate")
            .field("id", &self.id())
            .field("size_bytes", &self.size_bytes())
            .field("is_union", &self.is_union())
            .finish()
    }
}

impl Btf<'_> {
    /// All struct and union definitions, including anonymous ones, in ID order.
    pub fn aggregates(&self) -> impl Iterator<Item = Aggregate<'_>> {
        self.definitions()
            .filter(|d| matches!(d.record.kind(), 4 | 5))
            .map(Aggregate)
    }

    /// Every struct definition of this name in ID order. Excludes unions and forward declarations.
    pub fn structs_named<'a>(&'a self, name: &str) -> impl Iterator<Item = Aggregate<'a>> {
        let valid = valid_query(name);
        self.definitions()
            .filter(move |d| {
                valid && d.record.kind() == 4 && self.matches(d.record.name_offset(), name)
            })
            .map(Aggregate)
    }

    /// Resolve a struct once, before selecting any fields.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] or [`Error::Ambiguous`] unless exactly one struct matches.
    pub fn unique_struct(&self, name: &str) -> Result<Aggregate<'_>, Error> {
        unique(self.structs_named(name))
    }

    // Only chase modifiers. Pointers, even self-referential ones, end this walk.
    fn underlying(&self, mut id: u32, budget: &mut usize) -> Result<(u32, Record<'_>), Error> {
        let mut seen = [0; MAX_DEPTH];
        let mut depth = 0;
        loop {
            let record = self.record(id);
            if !matches!(record.kind(), 8..=11 | 18) {
                return Ok((id, record));
            }
            if seen[..depth].contains(&id) {
                return Err(Error::Cycle(id));
            }
            spend(budget)?;
            *seen.get_mut(depth).ok_or(Error::LimitExceeded)? = id;
            depth += 1;
            let target = record.size_or_type();
            if target == 0 {
                return Err(Error::InvalidReference { id, target });
            }
            id = target;
        }
    }
}

fn spend(budget: &mut usize) -> Result<(), Error> {
    *budget = budget.checked_sub(1).ok_or(Error::LimitExceeded)?;
    Ok(())
}

impl<'a> Aggregate<'a> {
    /// One-based type ID in this input.
    #[must_use]
    pub fn id(self) -> u32 {
        self.0.id
    }

    /// Exact type name, empty for an anonymous definition.
    #[must_use]
    pub fn name(self) -> &'a [u8] {
        self.0.btf.name(self.0.record.name_offset())
    }

    /// Declared size in bytes, including padding.
    #[must_use]
    pub fn size_bytes(self) -> u32 {
        self.0.record.size_or_type()
    }

    /// Whether this definition is a union.
    #[must_use]
    pub fn is_union(self) -> bool {
        self.0.record.kind() == 5
    }

    /// Direct declarations in source order, including unnamed fields. Each item
    /// resolves its own modifier chain and reports a malformed layout locally.
    pub fn members(self) -> impl ExactSizeIterator<Item = Result<Member<'a>, Error>> {
        self.0
            .record
            .entries(STRIDE)
            .chunks_exact(STRIDE)
            .map(move |entry| {
                let mut budget = MAX_STEPS;
                self.decode(entry, 0, &mut budget).map(|(member, _)| member)
            })
    }

    /// Find a single field, promoting members of anonymous structs and unions.
    /// The bit position is relative to this definition.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] or [`Error::Ambiguous`] unless exactly one path
    /// matches. Malformed layouts, cycles, more than 32 nested aggregates or
    /// modifiers, or over 2²⁰ visited members and modifier edges fail the search,
    /// even if an earlier path matched.
    pub fn member(self, name: &str) -> Result<Member<'a>, Error> {
        if !valid_query(name) {
            return Err(Error::Missing);
        }
        let btf = self.0.btf;
        let mut frame = Frame::new(self, 0);

        // Slot zero stays empty. Popping it completes the root search.
        let mut parents = [None; MAX_DEPTH];
        let mut depth = 0;
        let mut budget = MAX_STEPS;
        let mut found = None;
        loop {
            let Some((entry, rest)) = frame.remaining.split_first_chunk::<STRIDE>() else {
                let Some(parent) = parents[depth].take() else {
                    return found.ok_or(Error::Missing);
                };
                depth -= 1;
                frame = parent;
                continue;
            };
            frame.remaining = rest;
            spend(&mut budget)?;
            let offset = btf.order.word(entry);
            let anonymous = btf.strings[offset as usize] == 0;
            if !anonymous && !btf.matches(offset, name) {
                continue;
            }
            let (member, child) = frame.owner.decode(entry, frame.base, &mut budget)?;
            if !anonymous {
                if found.replace(member).is_some() {
                    return Err(Error::Ambiguous);
                }
                continue;
            }
            if let Some(child) = child {
                if frame.owner.id() == child.id()
                    || parents[..=depth]
                        .iter()
                        .flatten()
                        .any(|f| f.owner.id() == child.id())
                {
                    return Err(Error::Cycle(child.id()));
                }
                depth += 1;
                *parents.get_mut(depth).ok_or(Error::LimitExceeded)? = Some(frame);
                frame = Frame::new(child, member.bit_offset);
            }
        }
    }

    fn decode(
        self,
        entry: &[u8],
        base: u64,
        budget: &mut usize,
    ) -> Result<(Member<'a>, Option<Aggregate<'a>>), Error> {
        let Definition { btf, record, id } = self.0;
        let type_id = btf.order.word(&entry[4..]);
        let (resolved, ty) = btf.underlying(type_id, budget)?;
        let (raw, mut width) = record.position(entry);
        let mut bits = u64::from(raw);
        let mut extent = u64::from(width);
        let mut child = None;
        let size_bits = u64::from(ty.size_or_type()) * 8;
        match ty.kind() {
            1 => {
                let int = btf.order.word(&ty.bytes[12..]);
                let start = (int >> 16) & 0xff;
                let count = int.to_le_bytes()[0];
                let legacy = start != 0 || u64::from(count) != size_bits;
                if (record.flag() && legacy) || width > count {
                    return Err(Error::InvalidRecord(id));
                }
                if legacy {
                    bits += u64::from(start);
                    width = count;
                }
                extent = u64::from(if width == 0 { count } else { width });
            }
            6 | 19 => {
                if extent > size_bits {
                    return Err(Error::InvalidRecord(id));
                }
                if width == 0 {
                    extent = size_bits;
                }
            }
            _ if width != 0 => return Err(Error::InvalidRecord(id)),
            4 | 5 => {
                extent = size_bits;
                child = Some(Self(Definition {
                    btf,
                    id: resolved,
                    record: ty,
                }));
            }
            16 => extent = size_bits,
            _ => {}
        }
        if bits + extent > u64::from(self.size_bytes()) * 8 {
            return Err(Error::InvalidRecord(id));
        }
        let member = Member {
            name: btf.name(btf.order.word(entry)),
            type_id,
            bit_offset: base.checked_add(bits).ok_or(Error::InvalidRecord(id))?,
            width,
        };
        Ok((member, child))
    }
}

/// Suspended search of a parent while visiting its anonymous child.
#[derive(Clone, Copy)]
struct Frame<'a> {
    /// Definition whose members are being inspected.
    owner: Aggregate<'a>,

    /// Unvisited direct member records.
    remaining: &'a [u8],

    /// Accumulated bit offset relative to the queried definition.
    base: u64,
}

impl<'a> Frame<'a> {
    fn new(owner: Aggregate<'a>, base: u64) -> Self {
        Self {
            owner,
            remaining: owner.0.record.entries(STRIDE),
            base,
        }
    }
}

/// A field's layout, with any legacy integer offset and anonymous path applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Member<'a> {
    /// Unmodified field name.
    name: &'a [u8],

    /// Declared type before following modifiers.
    type_id: u32,

    /// Effective offset in bits relative to the queried definition.
    bit_offset: u64,

    /// Explicit or legacy bitfield width. Zero denotes an ordinary field.
    width: u8,
}

impl<'a> Member<'a> {
    /// Exact name bytes, empty for an unnamed field.
    #[must_use]
    pub fn name(self) -> &'a [u8] {
        self.name
    }

    /// Local declared type ID, preserving qualifiers and typedefs.
    #[must_use]
    pub fn type_id(self) -> u32 {
        self.type_id
    }

    /// Effective bit position relative to the queried aggregate.
    #[must_use]
    pub fn bit_offset(self) -> u64 {
        self.bit_offset
    }

    /// Width in bits for a bitfield, including legacy integer encodings.
    #[must_use]
    pub fn bitfield_size(self) -> Option<u8> {
        (self.width != 0).then_some(self.width)
    }

    /// Project an ordinary, aligned field to a byte offset.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Bitfield`] for any bitfield or [`Error::Unaligned`] for
    /// a position between bytes.
    pub fn byte_offset(self) -> Result<u32, Error> {
        if self.width != 0 {
            return Err(Error::Bitfield);
        }
        if self.bit_offset % 8 != 0 {
            return Err(Error::Unaligned);
        }
        // Every containing aggregate was checked against its parent's u32 size.
        u32::try_from(self.bit_offset / 8).map_err(|_| Error::LimitExceeded)
    }
}
