mod field;
mod ty;

use core::fmt;

use super::{Btf, Definition, Enumeration, Error, Record, check_query, unique};
pub use field::{Field, Integer};
pub use ty::Type;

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
    /// Empty, NUL-containing or over-budget names yield no candidates.
    pub fn structs_named<'a>(&'a self, name: &str) -> impl Iterator<Item = Aggregate<'a>> {
        self.struct_candidates(name).into_iter().flatten()
    }

    fn struct_candidates<'a>(
        &'a self,
        name: &str,
    ) -> Result<impl Iterator<Item = Aggregate<'a>>, Error> {
        Ok(self
            .named(name)?
            .filter(|d| d.record.kind() == 4)
            .map(Aggregate))
    }

    /// Resolve a struct once, before selecting any fields.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] or [`Error::Ambiguous`] unless exactly one struct matches.
    /// Queries over 512 bytes return [`Error::LimitExceeded`].
    pub fn unique_struct(&self, name: &str) -> Result<Aggregate<'_>, Error> {
        unique(self.struct_candidates(name)?)
    }

    // Walk fixed array dimensions without recursion. A zero dimension
    // represents a flexible array and contributes no static extent.
    fn array_bytes(
        &self,
        mut id: u32,
        budget: &mut usize,
        pointer: Option<u32>,
    ) -> Result<u32, Error> {
        let mut path = [0; MAX_DEPTH];
        let mut elements = 1_u32;
        for depth in 0..MAX_DEPTH {
            if path[..depth].contains(&id) {
                return Err(Error::Cycle(id));
            }
            path[depth] = id;
            let (next, ty, count) = self.array_dimension(id, budget)?;
            elements = elements
                .checked_mul(count)
                .ok_or(Error::InvalidRecord(id))?;
            let bytes = match ty.kind() {
                3 => {
                    id = next;
                    continue;
                }
                2 => pointer.ok_or(Error::UnknownPointerSize)?,
                1 | 4 | 5 | 6 | 16 | 19 => ty.size_or_type(),
                _ => return Err(Error::InvalidRecord(id)),
            };
            return elements.checked_mul(bytes).ok_or(Error::InvalidRecord(id));
        }
        Err(Error::LimitExceeded)
    }

    // The caller has checked that this ID denotes an array.
    fn array_dimension(
        &self,
        id: u32,
        budget: &mut usize,
    ) -> Result<(u32, Record<'_>, u32), Error> {
        spend(budget)?;
        let payload = &self.record(id).bytes[12..];
        let index_id = self.order.word(&payload[4..]);
        let (_, index) = self.underlying(index_id, budget)?;
        if index.kind() != 1 || !regular_integer(self.order.word(&index.bytes[12..])) {
            return Err(Error::InvalidRecord(id));
        }
        let (element, ty) = self.underlying(self.order.word(payload), budget)?;
        Ok((element, ty, self.order.word(&payload[8..])))
    }

    fn underlying(&self, id: u32, budget: &mut usize) -> Result<(u32, Record<'_>), Error> {
        let ty = self.record(id);
        if !matches!(ty.kind(), 8..=11 | 18) {
            return Ok((id, ty));
        }
        self.skip_modifiers(id, budget, false)?
            .ok_or(Error::InvalidReference { id, target: 0 })
    }

    // Pointers, even self-referential ones, end this walk. Only pointer
    // targets can use a resolved void type.
    fn skip_modifiers(
        &self,
        mut id: u32,
        budget: &mut usize,
        allow_void: bool,
    ) -> Result<Option<(u32, Record<'_>)>, Error> {
        let mut seen = [0; MAX_DEPTH];
        let mut depth = 0;
        while id != 0 {
            let record = self.record(id);
            if !matches!(record.kind(), 8..=11 | 18) {
                return Ok(Some((id, record)));
            }
            if seen[..depth].contains(&id) {
                return Err(Error::Cycle(id));
            }
            spend(budget)?;
            *seen.get_mut(depth).ok_or(Error::LimitExceeded)? = id;
            depth += 1;
            let target = record.size_or_type();
            if target == 0 && !allow_void {
                return Err(Error::InvalidReference { id, target });
            }
            id = target;
        }
        Ok(None)
    }
}

// Zero bit offset and an ordinary value width. The high byte encodes sign or flavor.
fn regular_integer(metadata: u32) -> bool {
    matches!(metadata & 0x00ff_ffff, 8 | 16 | 32 | 64 | 128)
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
        self.0.btf.name(self.name_offset())
    }

    /// String offset for a bounded [`Btf::identifier_at`] lookup.
    /// A zero offset represents an anonymous aggregate.
    #[must_use]
    pub fn name_offset(self) -> u32 {
        self.0.record.name_offset()
    }

    /// Location of the name word in the original type table, in bytes.
    /// Excludes the BTF header and the header's type-section offset.
    #[must_use]
    pub fn type_offset(self) -> u32 {
        self.0.btf.position(self.0.id)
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
                self.decode(entry, 0, &mut budget)
            })
    }

    /// Find a single field, promoting members of anonymous structs and unions.
    /// The bit position is relative to this definition.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] or [`Error::Ambiguous`] unless exactly one path
    /// matches. Malformed layouts, cycles, more than 32 nested aggregates or
    /// modifiers or array dimensions, or over 2²⁰ total steps fail the search,
    /// even if an earlier path matched. Queries are limited to 512 bytes.
    pub fn member(self, name: &str) -> Result<Member<'a>, Error> {
        self.member_at(name, 0)
    }

    /// Search this definition at its bit position within the original object.
    fn member_at(self, name: &str, base: u64) -> Result<Member<'a>, Error> {
        check_query(name)?;
        let btf = self.0.btf;
        let mut frame = Frame::new(self, base);

        // Slot zero stays empty. Popping it completes the root search.
        let mut parents = [None; MAX_DEPTH];
        let mut depth = 0;
        let mut budget = MAX_STEPS;
        let mut found = None;
        let name_bytes = name.as_bytes();
        let strings = btf.base.is_none().then_some(btf.strings);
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
            let suffix = match strings {
                Some(table) => &table[offset as usize..],
                None => btf.suffix(offset).expect("checked name offset"),
            };
            let initial = suffix[0];
            let anonymous = initial == 0;
            if !anonymous
                && (initial != name_bytes[0]
                    || suffix.get(name_bytes.len()) != Some(&0)
                    || !suffix.starts_with(name_bytes))
            {
                continue;
            }
            let member = frame.owner.decode(entry, frame.base, &mut budget)?;
            if !anonymous {
                if found.replace(member).is_some() {
                    return Err(Error::Ambiguous);
                }
                continue;
            }
            if let Some(child) = member.aggregate() {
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

    fn decode(self, entry: &'a [u8], base: u64, budget: &mut usize) -> Result<Member<'a>, Error> {
        let Definition { btf, record, id } = self.0;
        let type_id = btf.order.word(&entry[4..]);
        let (resolved, ty) = btf.underlying(type_id, budget)?;
        let (raw, mut width) = record.position(entry);
        let mut bits = u64::from(raw);
        let mut extent = u64::from(width);
        let size_bits = u64::from(ty.size_or_type()) * 8;
        match ty.kind() {
            1 => {
                let int = btf.order.word(&ty.bytes[12..]);
                let start = (int >> 16) & 0xff;
                let count = int.to_le_bytes()[0];
                let regular = regular_integer(int);
                if record.flag() {
                    // In the explicit encoding the integer's value width
                    // controls the field. Its storage may be wider.
                    if !regular || width > count {
                        return Err(Error::InvalidRecord(id));
                    }
                } else if !regular || u64::from(count) != size_bits {
                    bits = u64::from(raw.checked_add(start).ok_or(Error::InvalidRecord(id))?);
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
            2 => extent = u64::from(btf.pointer_bytes().unwrap_or(1)) * 8,
            3 => {
                // With no ABI, check only the minimum possible pointer extent.
                let pointer = btf.pointer_bytes().unwrap_or(1);
                extent = u64::from(btf.array_bytes(resolved, budget, Some(pointer))?) * 8;
            }
            4 | 5 | 16 => extent = size_bits,
            _ => return Err(Error::InvalidRecord(id)),
        }
        if bits + extent > u64::from(self.size_bytes()) * 8 {
            return Err(Error::InvalidRecord(id));
        }
        Ok(Member {
            btf,
            declaration: entry.try_into().map_err(|_| Error::InvalidRecord(id))?,
            explicit: record.flag(),
            resolved,
            bit_offset: base.checked_add(bits).ok_or(Error::InvalidRecord(id))?,
            width,
        })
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
#[derive(Clone, Copy, Debug)]
pub struct Member<'a> {
    /// Reader that defines both type IDs and the field name.
    btf: &'a Btf<'a>,

    /// Three raw words of the declaring member record.
    declaration: &'a [u8; STRIDE],

    /// Whether the declaration packs a width into the offset word.
    explicit: bool,

    /// Local type ID after following modifiers.
    resolved: u32,

    /// Effective offset in bits relative to the queried definition.
    bit_offset: u64,

    /// Explicit or legacy bitfield width. Zero denotes an ordinary field.
    width: u8,
}

impl<'a> Member<'a> {
    /// Exact name bytes, empty for an unnamed field.
    #[must_use]
    pub fn name(self) -> &'a [u8] {
        self.btf.name(self.name_offset())
    }

    /// String offset for a bounded [`Btf::identifier_at`] lookup.
    #[must_use]
    pub fn name_offset(self) -> u32 {
        self.btf.order.word(self.declaration)
    }

    /// Embedded struct or union after following qualifiers and typedefs.
    /// Keeps the exact definition even if other types share its name. Never
    /// follows pointers. Child offsets are relative to the embedded object.
    #[must_use]
    pub fn aggregate(self) -> Option<Aggregate<'a>> {
        self.ty().aggregate()
    }

    /// Select a child of this embedded struct or union. Its effective offset
    /// stays relative to the original object. Use [`Self::aggregate`] instead
    /// for offsets relative to the child. Never follows a pointer.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TypeMismatch`] for a non-aggregate, or the errors
    /// of [`Aggregate::member`]. Each call has its own search budget.
    pub fn member(self, name: &str) -> Result<Self, Error> {
        self.aggregate()
            .ok_or(Error::TypeMismatch(self.resolved))?
            .member_at(name, self.bit_offset)
    }

    /// Enum declared by this field, through any qualifiers or typedefs.
    #[must_use]
    pub fn enumeration(self) -> Option<Enumeration<'a>> {
        let d = self.btf.definition(self.resolved);
        matches!(d.record.kind(), 6 | 19).then_some(Enumeration(d))
    }

    /// Local declared type ID, preserving qualifiers and typedefs.
    #[must_use]
    pub fn type_id(self) -> u32 {
        self.btf.order.word(&self.declaration[4..])
    }

    /// Bit position in the immediately declaring aggregate, before any
    /// promotion or legacy integer adjustment.
    #[must_use]
    pub fn declared_bit_offset(self) -> u32 {
        let raw = self.btf.order.word(&self.declaration[8..]);
        if self.explicit {
            raw & 0x00ff_ffff
        } else {
            raw
        }
    }

    /// Width encoded in the member itself. Legacy widths live on the
    /// integer type and appear only in [`Self::bitfield_size`].
    #[must_use]
    pub fn explicit_bitfield_size(self) -> Option<u8> {
        (self.explicit && self.width != 0).then_some(self.width)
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
