//! Translate the local numeric path once. Follow names and dimensions on
//! each candidate, ignoring local anonymous nesting boundaries.

use btf::{Btf, EnumValue, Kind, Member, Type};

use super::compare::{Budget, Comparison, Mode, name, variant};
use super::{CoreKind as K, Error, Fact, Record, Width};

/// One operation, including the expected local value for instruction checks.
pub(super) struct Query<'a> {
    /// Relocation to evaluate.
    kind: K,

    /// Semantic path after removing local-only indices.
    path: Path<'a>,

    /// Local operand, including the source memory access width.
    pub original: Fact,
}

/// What to look up on the target.
enum Path<'a> {
    /// Type comparison or sizing.
    Type(Type<'a>),

    /// A symbolic constant.
    Variant(&'a [u8]),

    /// An initial array index followed by field and dimension selections.
    Field(u32, Vec<Step<'a>>),
}

/// Each component retains the layout needed for compatibility checks.
enum Step<'a> {
    /// Named field, possibly promoted from an anonymous struct or union.
    Member(&'a [u8], Type<'a>),

    /// Zero-based array index.
    Index(u32),
}

fn index(part: &str) -> Result<u32, Error> {
    if !part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::Invalid("CO-RE access index"));
    }
    part.parse()
        .map_err(|_| Error::Invalid("CO-RE access index"))
}

fn constant(v: EnumValue) -> u64 {
    match v {
        EnumValue::Signed(n) => u64::from_ne_bytes(n.to_ne_bytes()),
        EnumValue::Unsigned(n) => n,
    }
}

fn type_fact(kind: K, id: u32, ty: Type<'_>) -> Result<Fact, Error> {
    let mut fact = Fact::constant(1);
    match kind {
        K::TypeIdLocal | K::TypeIdTarget => {
            fact.value = u64::from(id);
            fact.validate = false;
        }
        K::TypeSize => fact.value = u64::from(ty.size_bytes()?),
        K::TypeExists | K::TypeMatches => {}
        _ => return Err(Error::Invalid("CO-RE type query")),
    }
    Ok(fact)
}

impl<'a> Query<'a> {
    pub(super) fn parse(
        local: &'a Btf<'_>,
        rec: &Record<'a>,
        budget: &mut Budget,
    ) -> Result<Self, Error> {
        let root = rec.root.ty()?;
        let kind = rec.kind;
        let (path, original) = match kind {
            K::TypeIdLocal | K::TypeIdTarget | K::TypeSize | K::TypeExists | K::TypeMatches => {
                if rec.access != "0" {
                    return Err(Error::Invalid("CO-RE type accessor"));
                }
                (Path::Type(root), type_fact(kind, rec.root.id(), root)?)
            }
            K::EnumValue | K::EnumValueExists => {
                let enumeration = root
                    .enumeration()
                    .ok_or(Error::Invalid("CO-RE enum type"))?;
                let item = enumeration
                    .values()
                    .nth(index(rec.access)? as usize)
                    .ok_or(Error::Invalid("CO-RE local enumerator"))?;
                let key = local.identifier_at(item.name_offset())?;
                let value = if kind == K::EnumValue {
                    constant(item.value())
                } else {
                    1
                };
                (Path::Variant(key), Fact::constant(value))
            }
            _ => {
                let mut indices = rec.access.split(':').map(index);
                let first = indices.next().ok_or(Error::Invalid("CO-RE path"))??;
                let mut here = Location::root(root, first)?;
                let mut steps = Vec::new();
                for (depth, idx) in indices.enumerate() {
                    budget.step()?;
                    if depth >= 63 {
                        return Err(Error::Limit("CO-RE path length"));
                    }
                    let idx = idx?;
                    if let Some(aggregate) = here.ty.aggregate() {
                        let mut members = aggregate.members();
                        let m = members
                            .nth(idx as usize)
                            .ok_or(Error::Invalid("CO-RE local member"))??;
                        here = here.member(m, members.len() == 0)?;
                        if m.name_offset() != 0 {
                            steps.push(Step::Member(local.identifier_at(m.name_offset())?, m.ty()));
                        } else if m.aggregate().is_none() {
                            return Err(Error::Invalid("CO-RE anonymous leaf"));
                        }
                    } else {
                        here = here
                            .element(idx)?
                            .ok_or(Error::Invalid("CO-RE local array index"))?;
                        steps.push(Step::Index(idx));
                    }
                }
                if here.anonymous {
                    return Err(Error::Invalid("CO-RE path ends on an anonymous member"));
                }
                (
                    Path::Field(first, steps),
                    here.fact(kind, local.is_little_endian())?,
                )
            }
        };
        Ok(Self {
            kind,
            path,
            original,
        })
    }

    pub(super) fn evaluate(
        &self,
        local: &Btf<'_>,
        target: &Btf<'_>,
        id: u32,
        budget: &mut Budget,
    ) -> Result<Option<Fact>, Error> {
        let root = target.type_by_id(id)?;
        let mode = match self.path {
            Path::Type(_) if self.kind == K::TypeMatches => Mode::Exact,
            Path::Type(_) => Mode::Compatible,
            _ => Mode::Field,
        };
        let cmp = Comparison {
            local,
            target,
            mode,
        };
        Ok(match &self.path {
            Path::Type(source) => {
                if !cmp.matches(*source, root, budget)? {
                    return Ok(None);
                }
                Some(type_fact(self.kind, id, root)?)
            }
            Path::Variant(key) => variant(target, root, key, budget)?.map(|v| {
                Fact::constant(if self.kind == K::EnumValue {
                    constant(v)
                } else {
                    1
                })
            }),
            Path::Field(first, steps) => {
                let mut at = Location::root(root, *first)?;
                for step in steps {
                    budget.step()?;
                    let next = match *step {
                        Step::Member(key, source) => at.find(&cmp, key, source, 32, budget)?,
                        Step::Index(idx) => at.element(idx)?,
                    };
                    let Some(next) = next else { return Ok(None) };
                    at = next;
                }
                Some(at.fact(self.kind, target.is_little_endian())?)
            }
        })
    }
}

/// Position relative to the original object, even through anonymous members.
#[derive(Clone, Copy)]
struct Location<'a> {
    /// Resolved type at this point.
    ty: Type<'a>,

    /// Cumulative bit offset.
    bits: u64,

    /// Effective width when the field does not occupy its whole storage.
    width: Option<u8>,

    /// Zero-sized arrays are flexible only as the last named field.
    flexible: bool,

    /// A nameless aggregate is traversed implicitly in the target.
    anonymous: bool,

    /// Whether the most recent step was an index rather than a member.
    indexed: bool,
}

fn stride(ty: Type<'_>, index: u32) -> Result<u64, Error> {
    (u64::from(ty.size_bytes()?) * u64::from(index))
        .checked_mul(8)
        .ok_or(Error::Limit("CO-RE element offset"))
}

impl<'a> Location<'a> {
    fn root(ty: Type<'a>, index: u32) -> Result<Self, Error> {
        Ok(Self {
            ty,
            bits: stride(ty, index)?,
            width: None,
            flexible: false,
            anonymous: false,
            indexed: true,
        })
    }

    fn member(self, m: Member<'a>, last: bool) -> Result<Self, Error> {
        Ok(Self {
            ty: m.ty(),
            bits: self
                .bits
                .checked_add(m.bit_offset())
                .ok_or(Error::Limit("CO-RE member offset"))?,
            width: m.bitfield_size(),
            flexible: last && m.name_offset() != 0,
            anonymous: m.name_offset() == 0,
            indexed: false,
        })
    }

    fn element(self, index: u32) -> Result<Option<Self>, Error> {
        if self.ty.kind() != Kind::Array {
            return Ok(None);
        }
        let (ty, count) = self.ty.array()?;
        if index >= count && !(count == 0 && self.flexible) {
            return Ok(None);
        }
        let mut element = Self::root(ty, index)?;
        element.bits = self
            .bits
            .checked_add(element.bits)
            .ok_or(Error::Limit("CO-RE array offset"))?;
        Ok(Some(element))
    }

    fn find(
        self,
        cmp: &Comparison<'_>,
        key: &[u8],
        source: Type<'_>,
        depth: usize,
        budget: &mut Budget,
    ) -> Result<Option<Self>, Error> {
        let Some(owner) = self.ty.aggregate() else {
            return Ok(None);
        };
        let next = depth
            .checked_sub(1)
            .ok_or(Error::Limit("CO-RE anonymous member depth"))?;
        let mut found = None;
        let mut members = owner.members();
        while let Some(result) = members.next() {
            budget.step()?;
            let member = result?;
            let label = name(cmp.target, member.name_offset())?;
            let loc = self.member(member, members.len() == 0)?;
            let candidate = if label.is_empty() {
                loc.find(cmp, key, source, next, budget)?
            } else if label == key && cmp.matches(source, loc.ty, budget)? {
                Some(loc)
            } else {
                None
            };
            if let Some(m) = candidate {
                if found.replace(m).is_some() {
                    return Err(Error::Ambiguous(String::from_utf8_lossy(key).into_owned()));
                }
            }
        }
        Ok(found)
    }

    fn storage(self) -> Result<(u64, u64, u64), Error> {
        let mut bytes = u64::from(self.ty.size_bytes()?);
        if let Some(width) = self.width {
            let width = u64::from(width);
            while matches!(bytes, 1 | 2 | 4 | 8) {
                let start = self.bits / 8 / bytes * bytes;
                if self.bits - start * 8 + width <= bytes * 8 {
                    return Ok((start, bytes, width));
                }
                bytes *= 2;
            }
            Err(Error::Unsupported(
                "CO-RE bitfield wider than one load".into(),
            ))
        } else if self.bits % 8 != 0 {
            Err(Error::Invalid("unaligned CO-RE field"))
        } else {
            Ok((self.bits / 8, bytes, bytes * 8))
        }
    }

    fn memory(self) -> Result<(u32, Width), Error> {
        let mut leaf = self.ty;
        for _ in 0..32 {
            if leaf.kind() != Kind::Array {
                let resize = if leaf.kind() == Kind::Pointer {
                    Width::Pointer
                } else if leaf
                    .integer_encoding()
                    .is_some_and(|n| !n.signed && n.offset == 0)
                {
                    Width::Unsigned
                } else {
                    Width::Fixed
                };
                return Ok((leaf.size_bytes()?, resize));
            }
            leaf = leaf.array()?.0;
        }
        Err(Error::Limit("CO-RE array depth"))
    }

    fn fact(self, kind: K, little: bool) -> Result<Fact, Error> {
        let mut result = Fact {
            position: Some(self.bits),
            ..Fact::constant(1)
        };
        if kind == K::FieldExists {
            return Ok(result);
        }
        if self.indexed && !matches!(kind, K::FieldByteOffset | K::FieldByteSize) {
            return Err(Error::Invalid("CO-RE array query"));
        }
        let (offset, size, width) = self.storage()?;
        result.validate =
            self.width.is_none() || matches!(kind, K::FieldSigned | K::FieldRightShift);
        result.value = match kind {
            K::FieldByteOffset => {
                if self.width.is_none() {
                    result.memory = Some(self.memory()?);
                }
                offset
            }
            K::FieldByteSize => size,
            K::FieldSigned => u64::from(
                self.ty.integer_encoding().is_some_and(|i| i.signed)
                    || self
                        .ty
                        .enumeration()
                        .is_some_and(btf::Enumeration::is_signed),
            ),
            K::FieldLeftShift | K::FieldRightShift => {
                if size > 8 || width == 0 || width > 64 {
                    return Err(Error::Invalid("CO-RE extraction width"));
                }
                let within = self.bits - offset * 8;
                if kind == K::FieldRightShift {
                    64 - width
                } else if little {
                    64 - within - width
                } else {
                    (8 - size) * 8 + within
                }
            }
            _ => return Err(Error::Invalid("CO-RE field query")),
        };
        Ok(result)
    }
}
