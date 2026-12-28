//! Inspect one type edge at a time, always through its original BTF.

use super::{Aggregate, Btf, Definition, Error, MAX_STEPS, Member};

/// The type of a member, array element or pointer target, through typedefs
/// and qualifiers. Unlike a [`Member`], a type has no position in an object.
/// Pointer targets are metadata only. Recursive types are possible, so a
/// caller following an arbitrary number of edges must bound its walk.
#[derive(Clone, Copy, Debug)]
pub struct Type<'a> {
    /// Source of this ID and every subsequent edge.
    btf: &'a Btf<'a>,

    /// Unqualified local type ID, including zero for void.
    id: u32,
}

impl Btf<'_> {
    /// Resolve a local ID through typedefs, qualifiers and type tags.
    /// Zero and aliases of void return the void type. Use
    /// [`Self::definition_by_id`] when the declared ID or name matters.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] outside this type table. Cyclic or
    /// overlong modifier chains fail even if the initial ID is valid.
    pub fn type_by_id(&self, id: u32) -> Result<Type<'_>, Error> {
        if id as usize > self.type_count() {
            return Err(Error::Missing);
        }
        let mut budget = MAX_STEPS;
        let resolved = self.skip_modifiers(id, &mut budget, true)?;
        Ok(Type {
            btf: self,
            id: resolved.map_or(0, |(id, _)| id),
        })
    }
}

impl<'a> Member<'a> {
    /// The field's type without qualifiers or typedefs. Inspecting the type
    /// alone does not check the position or exclude bitfields.
    #[must_use]
    pub fn ty(self) -> Type<'a> {
        Type {
            btf: self.btf,
            id: self.resolved,
        }
    }
}

impl<'a> Type<'a> {
    /// Resolve the non-void type of a structurally validated variable.
    pub(crate) fn variable(btf: &'a Btf<'a>, declared: u32) -> Result<Self, Error> {
        let mut budget = MAX_STEPS;
        let (id, _) = btf.underlying(declared, &mut budget)?;
        Ok(Self { btf, id })
    }

    /// Local ID after following qualifiers and typedefs. Zero means void.
    #[must_use]
    pub fn id(self) -> u32 {
        self.id
    }

    /// Exact declared extent in bytes. A flexible array has zero static length.
    /// Struct and union sizes already include their trailing padding.
    ///
    /// # Errors
    ///
    /// Pointers, including array elements, require [`Btf::with_pointer_size`].
    /// Rejects non-object types, cycles, invalid dimensions and size overflow.
    pub fn size_bytes(self) -> Result<u32, Error> {
        let ty = self.definition().ok_or(Error::TypeMismatch(0))?.record;
        match ty.kind() {
            1 | 4 | 5 | 6 | 16 | 19 => Ok(ty.size_or_type()),
            2 => self.btf.pointer_bytes().ok_or(Error::UnknownPointerSize),
            3 => {
                let mut budget = MAX_STEPS;
                self.btf
                    .array_bytes(self.id, &mut budget, self.btf.pointer_bytes())
            }
            _ => Err(Error::TypeMismatch(self.id)),
        }
    }

    /// The resolved record, absent for void. Its name can differ from the
    /// declaration's name when a typedef was followed.
    #[must_use]
    pub fn definition(self) -> Option<Definition<'a>> {
        (!self.is_void()).then(|| self.btf.definition(self.id))
    }

    /// Whether this denotes the reserved void type, including qualified void.
    #[must_use]
    pub fn is_void(self) -> bool {
        self.id == 0
    }

    /// Exact struct or union definition. Never resolves by name or follows a pointer.
    #[must_use]
    pub fn aggregate(self) -> Option<Aggregate<'a>> {
        let d = self.definition()?;
        matches!(d.record.kind(), 4 | 5).then_some(Aggregate(d))
    }

    /// Inspect one pointer target, including void and other pointers.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TypeMismatch`] for a non-pointer, [`Error::Cycle`] or
    /// [`Error::LimitExceeded`] for a cyclic or overlong modifier chain.
    pub fn pointee(self) -> Result<Self, Error> {
        let pointer = self
            .definition()
            .filter(|d| d.record.kind() == 2)
            .ok_or(Error::TypeMismatch(self.id))?;
        let mut budget = MAX_STEPS;
        let id = self
            .btf
            .skip_modifiers(pointer.record.size_or_type(), &mut budget, true)?
            .map_or(0, |(id, _)| id);
        Ok(Self { btf: self.btf, id })
    }

    /// Inspect one dimension as (element type, declared count). A zero count
    /// does not prove that even one element is present at runtime.
    ///
    /// ```
    /// use btf::{Btf, Error, PointerSize};
    ///
    /// fn pid_slots(bytes: &[u8]) -> Result<Option<u32>, Error> {
    ///     let btf = Btf::parse(bytes)?.with_pointer_size(PointerSize::Bits64);
    ///     let signal = btf.unique_struct("signal_struct")?;
    ///     let (slot, count) = signal.member("pids")?.ty().array()?;
    ///     let pid = slot.pointee()?.aggregate();
    ///     Ok(pid.filter(|s| !s.is_union() && s.name() == b"pid").map(|_| count))
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`Error::TypeMismatch`] for a non-array. A malformed index
    /// type or invalid modifier walk on this dimension also fails.
    pub fn array(self) -> Result<(Self, u32), Error> {
        if self.definition().is_none_or(|d| d.record.kind() != 3) {
            return Err(Error::TypeMismatch(self.id));
        }
        let mut budget = MAX_STEPS;
        let (id, _, count) = self.btf.array_dimension(self.id, &mut budget)?;
        Ok((Self { btf: self.btf, id }, count))
    }
}
