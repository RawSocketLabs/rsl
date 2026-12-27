//! Owned projections of integer and enum storage. The caller owns the sample bytes.

use core::marker::PhantomData;

use super::{Member, Type};
use crate::{Error, Order};

/// A checked byte position and byte order for a fixed-width integer.
///
/// A field can outlive the BTF and its indexes. Use it only with samples of
/// the same layout and byte order. Resolve again when the source ABI changes.
/// A byte slice carries no proof of its origin.
///
/// ```
/// use btf::{Btf, Error, Field};
///
/// struct Tcp {
///     rtt: Field<u32>,
///     acked: Field<u64>,
/// }
///
/// fn resolve(bytes: &[u8]) -> Result<Tcp, Error> {
///     let btf = Btf::parse(bytes)?;
///     let tcp = btf.unique_struct("tcp_info")?;
///     Ok(Tcp {
///         rtt: tcp.member("tcpi_rtt")?.integer()?,
///         acked: tcp.member("tcpi_bytes_acked")?.integer()?,
///     })
/// }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Field<T> {
    /// Byte offset from the beginning of the sample.
    offset: u32,

    /// Target order inferred from the BTF header.
    order: Order,

    /// Integer representation checked at resolution.
    value: PhantomData<T>,
}

impl Member<'_> {
    /// Check an ordinary integer's storage, value width and sign once.
    /// Follows qualifiers and typedefs. Names alone imply no byte order or
    /// semantics, including for network-order typedefs.
    ///
    /// # Errors
    ///
    /// Propagates [`Self::byte_offset`] errors. Returns [`Error::TypeMismatch`]
    /// for a different representation, including enums, pointers and integers
    /// explicitly marked as char or bool.
    pub fn integer<T: Integer>(self) -> Result<Field<T>, Error> {
        let offset = self.byte_offset()?;
        if !self.ty().is_integer::<T>() {
            return Err(Error::TypeMismatch(self.resolved));
        }
        Ok(Field::new(offset, self.btf.order))
    }

    /// Check an enum's integer representation, including size and sign.
    /// Read the stored number even when it has no named constant. Use
    /// [`Self::enumeration`] to inspect constants in the same definition.
    ///
    /// # Errors
    ///
    /// Propagates [`Self::byte_offset`] errors. Returns [`Error::TypeMismatch`]
    /// for a non-enum or a different representation.
    pub fn enum_repr<T: Integer>(self) -> Result<Field<T>, Error> {
        let offset = self.byte_offset()?;
        let ty = self
            .enumeration()
            .ok_or(Error::TypeMismatch(self.resolved))?;
        if ty.size_bytes() as usize != size_of::<T>() || ty.is_signed() != T::SIGNED {
            return Err(Error::TypeMismatch(self.resolved));
        }
        Ok(Field::new(offset, self.btf.order))
    }
}

impl Type<'_> {
    /// Does this type represent a whole, ordinary integer of this width and
    /// sign? This inspects a type, independent of a member's bitfield width.
    /// Use [`Member::integer`] to validate a field at its position.
    #[must_use]
    pub fn is_integer<T: Integer>(self) -> bool {
        // Linux BTF §2.2.1 permits the value to be narrower than its storage.
        // Compare the whole integer word, including the zero bit offset.
        self.definition().is_some_and(|d| {
            d.record.kind() == 1
                && d.record.size_or_type() as usize == size_of::<T>()
                && d.btf.order.word(&d.record.bytes[12..]) == T::ENCODING
        })
    }
}

impl<T: Integer> Field<T> {
    /// Retain only the facts needed after the representation check.
    fn new(offset: u32, order: Order) -> Self {
        Self {
            offset,
            order,
            value: PhantomData,
        }
    }

    /// Checked byte offset from the beginning of the object.
    #[must_use]
    pub fn byte_offset(self) -> u32 {
        self.offset
    }

    /// Decode an integer using the byte order recorded in the BTF header.
    /// Only the bytes through this field are required. No alignment or padding
    /// beyond the field is assumed.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ShortSample`] if any byte of the field is absent.
    pub fn read(self, sample: &[u8]) -> Result<T, Error> {
        T::decode(self, sample).ok_or(Error::ShortSample(self.offset))
    }
}

/// A fixed-width signed or unsigned Rust integer, from 8 through 128 bits.
/// Sealed so a caller cannot supply an unchecked representation.
pub trait Integer: private::Sealed {}

mod private {
    use super::Field;

    /// BTF representation paired with the matching byte decoder.
    pub trait Sealed: Copy {
        /// Whether the Rust integer is signed.
        const SIGNED: bool;

        /// Integer metadata word with zero bit offset.
        const ENCODING: u32;

        /// Read a complete value from the sample with checked bounds.
        fn decode(field: Field<Self>, sample: &[u8]) -> Option<Self>;
    }
}

macro_rules! integers {
    ($sign:literal; $($ty:ty),+) => {$(
        impl Integer for $ty {}

        impl private::Sealed for $ty {
            const SIGNED: bool = $sign == 1;
            const ENCODING: u32 = ($sign << 24) | Self::BITS;

            fn decode(field: Field<Self>, sample: &[u8]) -> Option<Self> {
                let at = usize::try_from(field.offset).ok()?;
                let end = at.checked_add(size_of::<Self>())?;
                let bytes = sample.get(at..end)?.try_into().ok()?;
                Some(match field.order {
                    Order::Little => Self::from_le_bytes(bytes),
                    Order::Big => Self::from_be_bytes(bytes),
                })
            }
        }
    )+};
}

integers!(0; u8, u16, u32, u64, u128);
integers!(1; i8, i16, i32, i64, i128);
