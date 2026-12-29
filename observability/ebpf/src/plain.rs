//! Values whose bytes cross between a kernel program and its host.

use crate::fields::{Fields, Name};

/// A type which is exactly its bytes: no padding, no pointers, and a
/// valid value for every bit pattern.
///
/// Integers and arrays of `Plain` values qualify. Derive it for a struct
/// and put that struct in one source file shared by the kernel program and
/// the host, so both sides agree on every offset.
///
/// ```
/// use rsl_ebpf::Plain;
///
/// #[derive(Clone, Copy, Debug, PartialEq, Plain)]
/// #[repr(C)]
/// struct Latency {
///     thread: u64,
///     nanos: u64,
/// }
///
/// let bytes = [7u64.to_ne_bytes(), 125u64.to_ne_bytes()].concat();
/// assert_eq!(Latency::decode(&bytes)?, Latency { thread: 7, nanos: 125 });
/// assert!(Latency::decode(&bytes[1..]).is_err());
/// # Ok::<(), rsl_ebpf::WrongSize>(())
/// ```
///
/// Padding is rejected when the struct is compiled. It would otherwise
/// copy uninitialized kernel stack bytes, which the verifier refuses:
///
/// ```compile_fail
/// #[derive(Clone, Copy, rsl_ebpf::Plain)]
/// #[repr(C)]
/// struct Gap {
///     flag: u32,
///     nanos: u64,
/// }
/// ```
///
/// So is a field with invalid bit patterns:
///
/// ```compile_fail
/// #[derive(Clone, Copy, rsl_ebpf::Plain)]
/// #[repr(C)]
/// struct Flag {
///     set: bool,
/// }
/// ```
///
/// And a layout which the compiler may reorder:
///
/// ```compile_fail
/// #[derive(Clone, Copy, rsl_ebpf::Plain)]
/// #[repr(align(8))]
/// struct Unordered {
///     nanos: u64,
/// }
/// ```
///
/// # Safety
///
/// Every byte of a value must be initialized, every bit pattern must be a
/// valid value, and the layout must be the same in the kernel and the host.
/// An implementation must not replace the provided methods, because the maps
/// pass the address and length from [`Self::as_bytes`] to Linux. A type with
/// a timer, a lock or work inside must list it in [`Self::FIELDS`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot cross between the kernel and the host",
    label = "this type is not `Plain`",
    note = "use integers, arrays of them, or a `#[repr(C)]` struct with `#[derive(Clone, Copy, Plain)]`",
    note = "the size of a `Text` is a multiple of eight, up to 128"
)]
pub unsafe trait Plain: Copy + 'static {
    /// Parts of the value that belong to Linux, such as a timer. The derive
    /// collects them from the members.
    const FIELDS: Fields = Fields::NONE;

    /// What Linux calls the type when a program makes objects of it. The
    /// derive chooses a name for each struct.
    #[doc(hidden)]
    const NAME: Name = Name::NONE;

    /// Whether this is one integer that is as wide as an address wherever the
    /// kernel has it. A program has 64 bits for it on every processor.
    #[doc(hidden)]
    const ADDRESS: bool = false;

    /// Copy a value except for the parts that belong to Linux.
    ///
    /// # Safety
    ///
    /// `to` must be aligned and valid for a write, and nothing else may use
    /// the place meanwhile.
    #[doc(hidden)]
    #[allow(
        clippy::inline_always,
        reason = "the verifier wants to see it in the program"
    )]
    #[inline(always)]
    unsafe fn fill(to: *mut Self, from: &Self) {
        // SAFETY: The caller promises the place. A type with parts for Linux
        // has its own form of this function.
        unsafe { to.write_volatile(*from) }
    }

    /// Read a value from a record or map value of exactly this type's size.
    /// The bytes need no particular alignment.
    ///
    /// # Errors
    ///
    /// Rejects any other length, which means the object and the host were
    /// built from different definitions.
    #[inline]
    fn decode(bytes: &[u8]) -> Result<Self, WrongSize> {
        let expected = size_of::<Self>();
        if bytes.len() != expected {
            return Err(WrongSize {
                expected,
                actual: bytes.len(),
            });
        }

        // SAFETY: The slice has the full width, an unaligned read accepts
        // its address and every bit pattern is valid for a Plain type.
        Ok(unsafe { bytes.as_ptr().cast::<Self>().read_unaligned() })
    }

    /// The bytes of this value, in the order of this machine.
    #[inline]
    #[must_use]
    fn as_bytes(&self) -> &[u8] {
        // SAFETY: Every byte of a Plain value is initialized, and the result
        // borrows the value.
        unsafe { core::slice::from_raw_parts((&raw const *self).cast(), size_of::<Self>()) }
    }
}

/// The bytes are not one whole value of the requested type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WrongSize {
    /// Width of the requested type.
    pub expected: usize,

    /// Bytes supplied.
    pub actual: usize,
}

impl core::fmt::Display for WrongSize {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "expected a value of {} bytes and got {}",
            self.expected, self.actual
        )
    }
}

impl core::error::Error for WrongSize {}

macro_rules! integers {
    ($($ty:ty)*) => {$(
        // SAFETY: An integer has no padding and no invalid bit pattern.
        unsafe impl Plain for $ty {}
    )*};
}

integers!(u8 u16 u32 u64 i8 i16 i32 i64);

// SAFETY: Array elements are contiguous, so nothing separates Plain values.
unsafe impl<T: Plain, const N: usize> Plain for [T; N] {
    const FIELDS: Fields = {
        let mut fields = Fields::NONE;
        let mut i = 0;
        while i < N && !T::FIELDS.is_empty() {
            fields = fields.with(i * size_of::<T>(), T::FIELDS);
            i += 1;
        }
        fields
    };

    #[allow(
        clippy::inline_always,
        reason = "the verifier wants to see it in the program"
    )]
    #[inline(always)]
    unsafe fn fill(to: *mut Self, from: &Self) {
        // SAFETY: The caller promises the place, and so that of each element.
        unsafe {
            if const { T::FIELDS.is_empty() } {
                to.write_volatile(*from);
            } else {
                for (i, from) in from.iter().enumerate() {
                    T::fill(to.cast::<T>().add(i), from);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_needs_the_exact_width_and_no_alignment() {
        let bytes = [0xff, 1, 0, 0, 0, 2, 0, 0, 0];
        let expected = [1u32.to_le(), 2u32.to_le()];
        assert_eq!(<[u32; 2]>::decode(&bytes[1..]), Ok(expected));
        for (len, slice) in [(9, &bytes[..]), (7, &bytes[2..]), (0, &[])] {
            assert_eq!(
                <[u32; 2]>::decode(slice),
                Err(WrongSize {
                    expected: 8,
                    actual: len
                })
            );
        }
    }
}
