//! Text of a bounded length inside an event.

use core::fmt::{self, Debug, Display, Write};
use core::str::Utf8Error;

use crate::Plain;

/// Up to `N - 1` bytes of text followed by zeros, for a field of an event.
///
/// The kernel program fills one with
/// [`UserPtr::read_text`](crate::producer::UserPtr::read_text) or
/// [`command`](crate::producer::command). The host prints it. `N` is a
/// multiple of eight up to 128. Any other size is not [`Plain`]. Longer text is
/// cut off at `N - 1` bytes.
///
/// ```
/// use rsl_ebpf::{Plain, Text};
///
/// let text = Text::<16>::decode(b"cargo\0\0\0\0\0\0\0\0\0\0\0")?;
/// assert_eq!(text.to_string(), "cargo");
/// assert_eq!(text.bytes(), b"cargo");
/// # Ok::<(), rsl_ebpf::WrongSize>(())
/// ```
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
#[repr(C, align(8))]
pub struct Text<const N: usize>([u8; N]);

macro_rules! sizes {
    ($($size:literal)*) => {$(
        // SAFETY: Every byte pattern is valid, and a multiple of the
        // alignment leaves no padding.
        unsafe impl Plain for Text<$size> {}
    )*};
}

// The compiler copies text once more to return it from a read, beside the
// event it goes into. Twice 256 bytes exceed a program's stack of 512.
sizes!(8 16 24 32 40 48 56 64 72 80 88 96 104 112 120 128);

impl<const N: usize> Text<N>
where
    Self: Plain,
{
    /// Text without any characters.
    #[inline]
    #[must_use]
    pub const fn empty() -> Self {
        Self([0; N])
    }
}

impl<const N: usize> Text<N> {
    /// The text up to its first zero byte. Linux does not promise UTF-8.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        let end = self.0.iter().position(|byte| *byte == 0);
        &self.0[..end.unwrap_or(N)]
    }

    /// The text as a string slice.
    ///
    /// # Errors
    ///
    /// Rejects bytes that are not UTF-8, including a character cut in half
    /// at the end. Format the value to replace them instead.
    pub fn to_str(&self) -> Result<&str, Utf8Error> {
        core::str::from_utf8(self.bytes())
    }

    /// Room for the kernel to write into.
    #[cfg(any(target_arch = "bpf", doc))]
    #[inline(always)]
    pub(crate) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }
}

/// Bytes that are not UTF-8 appear as `U+FFFD`. Control characters are
/// printed as they are, so escape text from an untrusted process with
/// `{:?}` before showing it in a terminal.
impl<const N: usize> Display for Text<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.bytes().utf8_chunks() {
            f.write_str(chunk.valid())?;
            if !chunk.invalid().is_empty() {
                f.write_char(char::REPLACEMENT_CHARACTER)?;
            }
        }
        Ok(())
    }
}

/// A quoted string with every unusual byte escaped.
impl<const N: usize> Debug for Text<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}\"", self.bytes().escape_ascii())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::format;

    use super::*;

    #[test]
    fn text_ends_at_the_first_zero_or_at_the_full_width() {
        let text = Text::<8>::decode(b"ab\0cd\0\0\0").unwrap();
        assert_eq!((text.bytes(), text.to_str()), (&b"ab"[..], Ok("ab")));
        assert_eq!(Text(*b"abcdefgh").bytes(), b"abcdefgh");
        assert_eq!(Text::<8>::empty().bytes(), b"");
        assert_eq!(size_of::<Text<24>>(), 24);
    }

    #[test]
    fn foreign_bytes_stay_visible_and_debug_escapes_them() {
        let text = Text(*b"a\xff\x1b[\xc3\0\0\0");
        assert_eq!(format!("{text}"), "a\u{fffd}\u{1b}[\u{fffd}");
        assert_eq!(format!("{text:?}"), r#""a\xff\x1b[\xc3""#);
        assert!(text.to_str().is_err());
    }
}
