//! Local type identity and one-step inspection for consumers of companion
//! metadata. Keep typedef names separate from the types they denote.

use core::fmt;

use crate::{Btf, Definition, Enumeration, Error, Parameter, Type, parse::Order};

/// Logical BTF kinds. Both encodings of an enum have the same operations.
/// Forward declarations retain the distinction between struct and union.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Kind {
    /// The reserved ID zero has no record.
    Void,

    /// An integer with an explicit bit encoding.
    Integer,

    /// A pointer, possibly to void.
    Pointer,

    /// One array dimension.
    Array,

    /// A structure definition.
    Struct,

    /// A union definition.
    Union,

    /// An ENUM or ENUM64 definition.
    Enum,

    /// An incomplete struct declaration.
    ForwardStruct,

    /// An incomplete union declaration.
    ForwardUnion,

    /// A named alias.
    Typedef,

    /// A volatile qualifier.
    Volatile,

    /// A const qualifier.
    Const,

    /// A restrict qualifier.
    Restrict,

    /// A function declaration.
    Function,

    /// Return type and ordered argument list.
    Prototype,

    /// A variable declaration.
    Variable,

    /// A group of variables and their offsets.
    DataSection,

    /// A floating-point type.
    Float,

    /// An annotation on a declaration or component.
    DeclarationTag,

    /// An annotation on a type.
    TypeTag,

    /// A kind that is newer than this reader, by its number. The input's
    /// layout table tells how long the record is, and nothing else is known.
    Other(u8),
}

/// Value representation within the storage of an integer. A bitfield may
/// instead have its width on the member. See [`crate::Member::bitfield_size`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntegerEncoding {
    /// Whether the BTF signed flag is set.
    pub signed: bool,

    /// Starting bit in the integer's storage.
    pub offset: u8,

    /// Number of value bits, independent of storage padding.
    pub bits: u8,
}

/// A function prototype in its original type table.
#[derive(Clone, Copy, Debug)]
pub struct Prototype<'a>(pub(crate) Definition<'a>);

impl Btf<'_> {
    /// Byte order of this input. It can differ from the inspecting host.
    #[must_use]
    pub fn is_little_endian(&self) -> bool {
        self.order == Order::Little
    }

    /// Look up the original declaration without dropping a typedef name.
    ///
    /// ```
    /// use btf::{Btf, Error};
    ///
    /// fn inspect(btf: &Btf<'_>, id: u32) -> Result<(u32, u32), Error> {
    ///     let declaration = btf.definition_by_id(id)?;
    ///     Ok((declaration.id(), declaration.ty()?.id()))
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] for zero (void) and IDs beyond this input.
    pub fn definition_by_id(&self, id: u32) -> Result<Definition<'_>, Error> {
        if id == 0 || id > self.last() {
            return Err(Error::Missing);
        }
        Ok(self.definition(id))
    }
}

impl fmt::Debug for Definition<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Definition")
            .field("id", &self.id)
            .field("kind", &self.kind())
            .field("name_offset", &self.name_offset())
            .finish()
    }
}

impl<'a> Definition<'a> {
    /// Original, nonzero ID in this input.
    #[must_use]
    pub fn id(self) -> u32 {
        self.id
    }

    /// Original name location for [`Btf::identifier_at`]. An anonymous
    /// record normally has offset zero.
    #[must_use]
    pub fn name_offset(self) -> u32 {
        self.record.name_offset()
    }

    /// Byte offset of this record in the type table of its own section, for
    /// a caller that changes a copy of the bytes.
    #[must_use]
    pub fn type_offset(self) -> u32 {
        self.btf.position(self.id)
    }

    /// Declaration before following any type edges.
    #[must_use]
    pub fn kind(self) -> Kind {
        match self.record.kind() {
            1 => Kind::Integer,
            2 => Kind::Pointer,
            3 => Kind::Array,
            4 => Kind::Struct,
            5 => Kind::Union,
            6 | 19 => Kind::Enum,
            7 if self.record.flag() => Kind::ForwardUnion,
            7 => Kind::ForwardStruct,
            8 => Kind::Typedef,
            9 => Kind::Volatile,
            10 => Kind::Const,
            11 => Kind::Restrict,
            12 => Kind::Function,
            13 => Kind::Prototype,
            14 => Kind::Variable,
            15 => Kind::DataSection,
            16 => Kind::Float,
            17 => Kind::DeclarationTag,
            18 => Kind::TypeTag,
            other => Kind::Other(other),
        }
    }

    /// Resolve this declaration through typedefs and qualifiers.
    ///
    /// # Errors
    ///
    /// Rejects cyclic or overlong modifier chains as in [`Btf::type_by_id`].
    pub fn ty(self) -> Result<Type<'a>, Error> {
        self.btf.type_by_id(self.id)
    }

    /// ID of the type that a pointer, an alias, a qualifier or a tag refers
    /// to, without following it any further. Zero is void. Absent for kinds
    /// that do not refer to one type.
    ///
    /// This is the way to a type tag, which all other views leave out.
    #[must_use]
    pub fn target_id(self) -> Option<u32> {
        matches!(
            self.kind(),
            Kind::Pointer
                | Kind::Typedef
                | Kind::Volatile
                | Kind::Const
                | Kind::Restrict
                | Kind::DeclarationTag
                | Kind::TypeTag
        )
        .then(|| self.record.size_or_type())
    }

    /// The return type and parameters of a function, absent for other kinds.
    #[must_use]
    pub fn signature(self) -> Option<Prototype<'a>> {
        (self.kind() == Kind::Function)
            .then(|| self.btf.definition(self.record.size_or_type()))
            .filter(|d| d.kind() == Kind::Prototype)
            .map(Prototype)
    }
}

impl<'a> Type<'a> {
    /// Kind after resolving qualifiers and aliases, including void.
    #[must_use]
    pub fn kind(self) -> Kind {
        self.definition().map_or(Kind::Void, Definition::kind)
    }

    /// Value encoding for an integer, absent for other kinds.
    #[must_use]
    pub fn integer_encoding(self) -> Option<IntegerEncoding> {
        let d = self.definition().filter(|d| d.kind() == Kind::Integer)?;
        let [bits, _, offset, flags] = d.btf.order.word(&d.record.bytes[12..]).to_le_bytes();
        Some(IntegerEncoding {
            signed: flags & 1 != 0,
            offset,
            bits,
        })
    }

    /// Exact resolved enum, including an anonymous enum.
    #[must_use]
    pub fn enumeration(self) -> Option<Enumeration<'a>> {
        self.definition()
            .filter(|d| d.kind() == Kind::Enum)
            .map(Enumeration)
    }

    /// Inspect a prototype directly. Follow a function pointer with
    /// [`Self::pointee`] first.
    #[must_use]
    pub fn prototype(self) -> Option<Prototype<'a>> {
        self.definition()
            .filter(|d| d.kind() == Kind::Prototype)
            .map(Prototype)
    }
}

impl<'a> Prototype<'a> {
    /// Declared return type ID, including zero for void.
    #[must_use]
    pub fn return_id(self) -> u32 {
        self.0.record.size_or_type()
    }

    /// This prototype's parameters in order, including a trailing variadic
    /// marker if present. Names and type IDs belong to the same BTF.
    pub fn parameters(self) -> impl ExactSizeIterator<Item = Parameter> + 'a {
        let d = self.0;
        let base = d.btf.position(d.id) + 12;
        (0..d.record.count())
            .zip(d.record.entries(8).chunks_exact(8))
            .map(move |(index, entry)| Parameter {
                prototype: d.id,
                index,
                type_offset: base + index * 8,
                name_offset: d.btf.order.word(entry),
                type_id: d.btf.order.word(&entry[4..]),
            })
    }
}
