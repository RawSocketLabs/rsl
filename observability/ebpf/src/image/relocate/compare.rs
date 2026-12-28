//! Bounded matching of local and target type graphs. A field path needs
//! weaker compatibility than a structural `TYPE_MATCHES` query.

use btf::{Btf, Definition, EnumValue, Kind, Prototype, Type};

use super::Error;

/// Shared by all searches in one binding, including repeated aliases and
/// nested cross-products of anonymous records.
pub(super) struct Budget(usize);

impl Default for Budget {
    fn default() -> Self {
        Self(1 << 23)
    }
}

impl Budget {
    pub(super) fn step(&mut self) -> Result<(), Error> {
        self.0 = self
            .0
            .checked_sub(1)
            .ok_or(Error::Limit("CO-RE matching work"))?;
        Ok(())
    }
}

pub(super) fn name<'a>(btf: &'a Btf<'_>, offset: u32) -> Result<&'a [u8], Error> {
    if offset == 0 {
        Ok(&[])
    } else {
        Ok(btf.identifier_at(offset)?)
    }
}

/// A flavor separator is exactly three underscores with a non-underscore
/// on either side. Only the last such suffix is a flavor.
pub(in crate::image) fn essential(bytes: &[u8]) -> &[u8] {
    let pos = bytes
        .windows(5)
        .rposition(|s| s[0] != b'_' && s[1..4] == *b"___" && s[4] != b'_');
    pos.map_or(bytes, |n| &bytes[..=n])
}

/// What a function, or what a pointer to one refers to, takes and returns.
fn signature(ty: Type<'_>) -> Option<Prototype<'_>> {
    ty.prototype()
        .or_else(|| ty.definition().and_then(Definition::signature))
}

fn tag<'a>(btf: &'a Btf<'_>, ty: Type<'_>) -> Result<&'a [u8], Error> {
    Ok(essential(name(
        btf,
        ty.definition().map_or(0, btf::Definition::name_offset),
    )?))
}

pub(super) fn variant(
    target: &Btf<'_>,
    ty: Type<'_>,
    key: &[u8],
    work: &mut Budget,
) -> Result<Option<EnumValue>, Error> {
    let Some(enumeration) = ty.enumeration() else {
        return Ok(None);
    };
    let mut result = None;
    for item in enumeration.values() {
        work.step()?;
        let id = target.identifier_at(item.name_offset())?;
        if essential(id) == essential(key) && result.replace(item.value()).is_some() {
            return Err(Error::Ambiguous(String::from_utf8_lossy(key).into_owned()));
        }
    }
    Ok(result)
}

/// Strength of the requested comparison.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// A selected member. Only the next path component needs to work.
    Field,

    /// A type existence, ID or size query.
    Compatible,

    /// A structural type match. Pointee aggregates stop at their name.
    Exact,
}

/// The two type tables stay distinct. Never look up a target ID in local BTF.
pub(super) struct Comparison<'a> {
    /// Original producer types.
    pub local: &'a Btf<'a>,

    /// Types on the destination kernel.
    pub target: &'a Btf<'a>,

    /// Matching rules for this query.
    pub mode: Mode,
}

impl Comparison<'_> {
    pub(super) fn matches(
        &self,
        a: Type<'_>,
        b: Type<'_>,
        work: &mut Budget,
    ) -> Result<bool, Error> {
        self.compare(a, b, false, 32, work)
    }

    fn compare(
        &self,
        a: Type<'_>,
        b: Type<'_>,
        pointer: bool,
        depth: usize,
        work: &mut Budget,
    ) -> Result<bool, Error> {
        work.step()?;
        let next = depth
            .checked_sub(1)
            .ok_or(Error::Limit("CO-RE type depth"))?;
        let exact = self.mode == Mode::Exact;
        let field = self.mode == Mode::Field;
        if exact && tag(self.local, a)? != tag(self.target, b)? {
            return Ok(false);
        }
        if field && a.aggregate().is_some() && b.aggregate().is_some() {
            return Ok(true);
        }
        if a.kind() != b.kind() {
            return Ok(exact
                && pointer
                && matches!(
                    (a.kind(), b.kind()),
                    (Kind::ForwardStruct, Kind::Struct)
                        | (Kind::Struct, Kind::ForwardStruct)
                        | (Kind::ForwardUnion, Kind::Union)
                        | (Kind::Union, Kind::ForwardUnion)
                ));
        }
        Ok(match a.kind() {
            Kind::Integer => {
                let left = a
                    .integer_encoding()
                    .ok_or(Error::Invalid("CO-RE integer"))?;
                let right = b
                    .integer_encoding()
                    .ok_or(Error::Invalid("CO-RE integer"))?;
                if exact {
                    left.signed == right.signed && a.size_bytes()? == b.size_bytes()?
                } else {
                    left.offset == 0 && right.offset == 0
                }
            }
            Kind::Array => {
                let (left, n) = a.array()?;
                let (right, m) = b.array()?;
                (!exact || n == m) && self.compare(left, right, pointer, next, work)?
            }
            Kind::Pointer => field || self.compare(a.pointee()?, b.pointee()?, true, next, work)?,
            Kind::Struct | Kind::Union => !exact || pointer || self.composite(a, b, next, work)?,
            Kind::Enum if exact => {
                if a.size_bytes()? != b.size_bytes()? {
                    return Ok(false);
                }
                let enumeration = a.enumeration().ok_or(Error::Invalid("CO-RE enum"))?;
                for item in enumeration.values() {
                    work.step()?;
                    let key = self.local.identifier_at(item.name_offset())?;
                    if variant(self.target, b, key, work)?.is_none() {
                        return Ok(false);
                    }
                }
                true
            }
            Kind::Enum | Kind::ForwardStruct | Kind::ForwardUnion => {
                let x = tag(self.local, a)?;
                let y = tag(self.target, b)?;
                !field || x.is_empty() || y.is_empty() || x == y
            }
            Kind::Prototype | Kind::Function if !field => {
                let x = signature(a).ok_or(Error::Invalid("CO-RE prototype"))?;
                let y = signature(b).ok_or(Error::Invalid("CO-RE prototype"))?;
                if x.parameters().len() != y.parameters().len() {
                    return Ok(false);
                }
                for (l, r) in x.parameters().zip(y.parameters()) {
                    let left = self.local.type_by_id(l.type_id)?;
                    let right = self.target.type_by_id(r.type_id)?;
                    if !self.compare(left, right, pointer, next, work)? {
                        return Ok(false);
                    }
                }
                self.compare(
                    self.local.type_by_id(x.return_id())?,
                    self.target.type_by_id(y.return_id())?,
                    pointer,
                    next,
                    work,
                )?
            }
            Kind::Void => !field,
            Kind::Float => field,
            _ => false,
        })
    }

    fn composite(
        &self,
        a: Type<'_>,
        b: Type<'_>,
        depth: usize,
        work: &mut Budget,
    ) -> Result<bool, Error> {
        let left = a.aggregate().ok_or(Error::Invalid("CO-RE composite"))?;
        let right = b.aggregate().ok_or(Error::Invalid("CO-RE composite"))?;
        if left.members().len() > right.members().len() {
            return Ok(false);
        }
        'fields: for item in left.members() {
            let item = item?;
            let key = essential(name(self.local, item.name_offset())?);
            for other in right.members() {
                work.step()?;
                let other = other?;
                if essential(name(self.target, other.name_offset())?) == key
                    && self.compare(item.ty(), other.ty(), false, depth, work)?
                {
                    continue 'fields;
                }
            }
            return Ok(false);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::essential;

    #[test]
    fn only_the_final_delimited_flavor_is_ignored() {
        assert_eq!(essential(b"task___one___two"), b"task___one");
        for key in [b"a____b".as_slice(), b"___b", b"a___", b"task_struct"] {
            assert_eq!(essential(key), key);
        }
    }
}
