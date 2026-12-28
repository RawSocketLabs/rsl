//! How an object file names the types that its programs allocate.

use crate::Plain;
use crate::fields::{Fields, NAME_WORDS, Name};

/// Section with nothing but [`Object`] records.
#[cfg(feature = "elf")]
pub(crate) const SECTION: &str = ".rodata.rsl.objects";

/// A type of which a program makes objects. The loader describes the type to
/// Linux, and writes the ID of that description into the record.
#[doc(hidden)]
#[repr(C, align(8))]
pub struct Object<const N: usize> {
    /// Zero until the loader has the description.
    id: u64,

    /// Size of the type.
    size: u32,

    /// Length of `words`.
    len: u32,

    /// The name, and then the parts that belong to Linux.
    words: [u32; N],
}

/// Length of the words of an [`Object`].
#[doc(hidden)]
#[must_use]
pub const fn object_words<T: Plain>() -> usize {
    NAME_WORDS + T::FIELDS.words()
}

impl<const N: usize> Object<N> {
    #[must_use]
    pub const fn new<T: Plain>() -> Self {
        Self::describe(T::NAME, size_of::<T>(), &T::FIELDS)
    }

    #[allow(clippy::cast_possible_truncation, reason = "checked first")]
    pub(crate) const fn describe(name: Name, size: usize, fields: &Fields) -> Self {
        assert!(N == NAME_WORDS + fields.words() && size <= u32::MAX as usize);
        assert!(!name.is_none(), "this type has no name for Linux");
        let mut words = [0; N];
        let mut i = 0;
        while i < NAME_WORDS {
            words[i] = name.word(i);
            i += 1;
        }
        fields.write(&mut words, NAME_WORDS);
        Self {
            id: 0,
            size: size as u32,
            len: N as u32,
            words,
        }
    }

    /// The bytes in an object file, with the padding between two records.
    #[cfg(all(test, feature = "elf"))]
    pub(crate) fn to_bytes(&self) -> std::vec::Vec<u8> {
        let words = [self.size, self.len].into_iter().chain(self.words);
        let mut bytes = self.id.to_ne_bytes().to_vec();
        bytes.extend(words.flat_map(u32::to_ne_bytes));
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        bytes
    }

    #[must_use]
    #[allow(
        clippy::inline_always,
        reason = "the verifier wants to see it in the program"
    )]
    #[inline(always)]
    pub fn id(&self) -> u64 {
        // SAFETY: The field is an initialized, aligned integer. The volatile
        // read keeps the compiler from using the zero that it knows.
        unsafe { (&raw const self.id).read_volatile() }
    }
}
