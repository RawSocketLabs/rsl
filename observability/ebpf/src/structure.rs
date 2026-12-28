//! Bytes of a declaration of kernel callbacks, which the producer writes and
//! the host reads. A record is the name of the kernel's structure and then
//! its members. Every name has its length in one byte in front, and a member
//! has its kind before that and its value behind. Numbers are little-endian.

/// Section with one record for each structure.
pub(crate) const SECTION: &str = ".struct_ops.rsl";

/// The value is the name of a program: one byte of length and the name.
pub(crate) const FUNCTION: u8 = 1;

/// The value is an integer of 16 bytes with a sign.
pub(crate) const INTEGER: u8 = 2;

/// The value is text: two bytes of length and the text.
pub(crate) const TEXT: u8 = 3;
