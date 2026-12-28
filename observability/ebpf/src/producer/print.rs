//! Formatted text for a person who reads it.

use super::{KernelPtr, UserPtr};
#[cfg(any(target_arch = "bpf", doc))]
use crate::Stream;
use crate::Text;

/// Write a line to the kernel's trace log, for debugging.
///
/// Read it with `cat /sys/kernel/tracing/trace_pipe`. All programs share that
/// log, so send events through a [`Ring`](crate::producer::Ring) instead.
/// Linux enables the log a moment after it loads the first program that
/// prints, so lines from before that can be missing.
///
/// ```ignore
/// print!("%s opened %s with %d", command(), path, flags);
/// ```
///
/// The format is the one of `printf` in C, because the kernel fills it in.
/// The compiler checks the number of arguments, but not their types:
///
/// | Argument | Conversion |
/// |---|---|
/// | up to 32 bits | `%d`, `%u`, `%x` |
/// | 64 bits | `%lld`, `%llu`, `%llx` |
/// | [`Text`](crate::Text) | `%s` |
/// | [`KernelPtr`](crate::producer::KernelPtr) | `%px`, or `%pS` for the name of a function |
///
/// There can be up to 12 arguments. Write `%%` for a percent sign.
#[macro_export]
macro_rules! print {
    ($format:literal $(, $argument:expr)* $(,)?) => {
        $crate::producer::log(
            $crate::format_bytes!($format $(, $argument)*),
            &[$($crate::producer::Printable::slot(&$argument)),*],
        )
    };
}

/// Write text into what a reader of an iterator gets.
///
/// ```ignore
/// #[iter(task)]
/// fn tasks(ctx: Context<Iterator>, task: KernelPtr<u8>) {
///     let _ = seq_print!(ctx, "task at %px\n", task);
/// }
/// ```
///
/// The format is the one of [`print!`](crate::print). The value is a `Result`.
/// An error means that the text did not fit, and then Linux runs the program
/// again for the same object with an empty buffer. If the text for one object
/// does not fit even there, reading the iterator fails with `E2BIG`.
#[macro_export]
macro_rules! seq_print {
    ($ctx:expr, $format:literal $(, $argument:expr)* $(,)?) => {
        $ctx.print(
            $crate::format_bytes!($format $(, $argument)*),
            &[$($crate::producer::Printable::slot(&$argument)),*],
        )
    };
}

/// Write text for whoever loaded this program.
///
/// ```ignore
/// output!(Stream::Errors, "no room for %d entries\n", count);
/// ```
///
/// The host reads it with `ProgramFd::output`. No other program writes to the
/// same place, unlike with [`print!`](crate::print), whose format this takes.
/// Linux adds no line break. It keeps 100,000 bytes for each [`Stream`] until
/// someone reads them, and drops the text that finds no room. One call can
/// write 1023 bytes. Avoid longer texts: Linux drops them and still counts them
/// against the room, for as long as the program is loaded.
///
/// Needs Linux 7.0 and `CAP_PERFMON`.
#[macro_export]
macro_rules! output {
    ($stream:expr, $format:literal $(, $argument:expr)* $(,)?) => {
        $crate::producer::write_output(
            $stream,
            $crate::format_bytes!($format $(, $argument)*),
            &[$($crate::producer::Printable::slot(&$argument)),*],
        )
    };
}

/// Check a format and store it where the kernel can read it.
#[doc(hidden)]
#[macro_export]
macro_rules! format_bytes {
    ($format:literal $(, $argument:expr)*) => {{
        const COUNT: usize = <[&str]>::len(&[$(::core::stringify!($argument)),*]);
        const _: () = ::core::assert!(
            $crate::producer::conversions($format) == COUNT,
            "the format needs one argument for each conversion such as %d"
        );
        static FORMAT: [u8; $format.len() + 1] = $crate::producer::terminated($format);
        &FORMAT
    }};
}

/// A byte of a format, or zero after its end.
const fn at(bytes: &[u8], i: usize) -> u8 {
    if i < bytes.len() { bytes[i] } else { 0 }
}

/// Index of the last byte of the conversion whose letters start at `i`, or
/// zero for one that the kernel's `bpf_bprintf_prepare` refuses.
const fn conversion(bytes: &[u8], i: usize) -> usize {
    let (first, second, third) = (at(bytes, i), at(bytes, i + 1), at(bytes, i + 2));
    match (first, second, third) {
        (b'd' | b'i' | b'u' | b'x' | b'X' | b'c', ..) => i,
        (b's' | b'p', ..) if ends_word(second) => i,
        (b'l', b'd' | b'i' | b'u' | b'x' | b'X', _)
        | (b'p', b'K' | b'x' | b's' | b'S' | b'B', _) => i + 1,
        (b'l', b'l', b'd' | b'i' | b'u' | b'x' | b'X') | (b'p', b'i' | b'I', b'4' | b'6') => i + 2,
        (b'p', b'k' | b'u', b's') if ends_word(at(bytes, i + 3)) => i + 2,
        _ => 0,
    }
}

/// May this byte follow text or a plain address?
const fn ends_word(byte: u8) -> bool {
    byte == 0 || byte.is_ascii_whitespace() || byte.is_ascii_punctuation()
}

/// Count what a format converts.
///
/// # Panics
///
/// The kernel must know every conversion and take that many arguments, or it
/// would print nothing.
#[must_use]
pub const fn conversions(format: &str) -> usize {
    let bytes = format.as_bytes();
    let mut count = 0;
    let mut i = 0;
    while i < bytes.len() {
        assert!(
            bytes[i].is_ascii_graphic() || bytes[i].is_ascii_whitespace(),
            "a format has only printable ASCII characters"
        );
        if bytes[i] == b'%' {
            i += 1;
            if i < bytes.len() && bytes[i] == b'%' {
                i += 1;
                continue;
            }
            while matches!(at(bytes, i), b'0' | b'+' | b'-' | b' ') {
                i += 1;
            }
            while at(bytes, i).is_ascii_digit() {
                i += 1;
            }
            let last = conversion(bytes, i);
            assert!(last != 0, "Linux does not know this conversion");
            i = last;
            count += 1;
        }
        i += 1;
    }
    assert!(count <= 12, "a format has at most 12 arguments");
    count
}

mod sealed {
    pub trait Sealed {}
}

/// An argument of [`print!`](crate::print): an integer up to 64 bits, a
/// [`Text`], a [`UserPtr`] or a [`KernelPtr`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be printed by the kernel",
    note = "use an integer, a `Text<N>`, a `UserPtr<T>` or a `KernelPtr<T>`"
)]
pub trait Printable: sealed::Sealed {
    /// The 64-bit word that Linux reads for this argument.
    #[doc(hidden)]
    fn slot(&self) -> u64;
}

macro_rules! integers {
    ($($ty:ty)*) => {$(
        impl sealed::Sealed for $ty {}
        impl Printable for $ty {
            #[allow(clippy::cast_lossless, clippy::cast_sign_loss)]
            #[inline]
            fn slot(&self) -> u64 {
                *self as u64
            }
        }
    )*};
}

integers!(u8 u16 u32 u64 i8 i16 i32 i64);

macro_rules! addresses {
    ($($pointer:ident)*) => {$(
        impl<T> sealed::Sealed for $pointer<T> {}
        impl<T> Printable for $pointer<T> {
            #[inline]
            fn slot(&self) -> u64 {
                self.address()
            }
        }
    )*};
}

addresses!(UserPtr KernelPtr);

impl<const N: usize> sealed::Sealed for Text<N> {}
impl<const N: usize> Printable for Text<N> {
    #[inline]
    fn slot(&self) -> u64 {
        // The kernel reads the text through this number during the call.
        (&raw const *self).expose_provenance() as u64
    }
}

impl<T: sealed::Sealed> sealed::Sealed for &T {}
impl<T: Printable> Printable for &T {
    #[inline]
    fn slot(&self) -> u64 {
        T::slot(self)
    }
}

/// Start of the arguments. The verifier wants null if there are none.
#[cfg(any(target_arch = "bpf", doc))]
#[inline(always)]
pub(super) const fn words<const N: usize>(arguments: &[u64; N]) -> (*const core::ffi::c_void, u32) {
    if N == 0 {
        (core::ptr::null(), 0)
    } else {
        #[allow(clippy::cast_possible_truncation)]
        (arguments.as_ptr().cast(), size_of::<[u64; N]>() as u32)
    }
}

/// What [`print!`](crate::print) calls.
#[cfg(any(target_arch = "bpf", doc))]
#[inline(always)]
pub fn log<const F: usize, const N: usize>(format: &'static [u8; F], arguments: &[u64; N]) {
    let (data, size) = words(arguments);

    // SAFETY: The helper reads this many bytes of both. It copies text that
    // an argument points at without trusting the address.
    #[allow(clippy::cast_possible_truncation)]
    unsafe {
        super::raw::trace_vprintk(format.as_ptr().cast(), F as u32, data, size)
    };
}

// Older kernels have functions of these names with one more argument.
#[cfg(any(target_arch = "bpf", doc))]
unsafe extern "C" {
    fn bpf_stream_vprintk(
        stream: i32,
        format: *const core::ffi::c_char,
        arguments: *const core::ffi::c_void,
        size: u32,
    ) -> i32;
    fn bpf_stream_print_stack(stream: i32) -> i32;
}

/// What [`output!`](macro@crate::output) calls.
#[cfg(any(target_arch = "bpf", doc))]
#[inline(always)]
pub fn write_output<const F: usize, const N: usize>(
    stream: Stream,
    format: &'static [u8; F],
    arguments: &[u64; N],
) {
    // Without arguments the verifier still wants an address of memory that it
    // could write to.
    let nothing = 0u64;
    let (data, size) = if N == 0 {
        ((&raw const nothing).cast(), 0)
    } else {
        words(arguments)
    };

    // SAFETY: The function reads this many bytes of the arguments, and the
    // format up to its zero. It copies text that an argument points at without
    // trusting the address.
    unsafe { bpf_stream_vprintk(stream as i32, format.as_ptr().cast(), data, size) };
}

/// Write the names of the functions that led here. The host reads this text
/// like that of [`output!`](macro@crate::output).
///
/// Needs Linux 7.0 and `CAP_PERFMON`.
#[cfg(any(target_arch = "bpf", doc))]
#[inline(always)]
pub fn print_stack(stream: Stream) {
    // SAFETY: The function takes the number of a stream.
    unsafe { bpf_stream_print_stack(stream as i32) };
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::panic::catch_unwind;

    use super::*;

    #[test]
    fn each_conversion_needs_one_argument() {
        for (format, count) in [
            ("", 0),
            ("100%%", 0),
            ("%d %%%u", 2),
            ("%-5s|%08llx|%pS|%c\n", 4),
            ("%p %pi4 %pI6 %pks,%pus %ld%i", 7),
        ] {
            assert_eq!(conversions(format), count, "{format}");
        }
    }

    #[test]
    #[should_panic(expected = "does not know this conversion")]
    fn a_format_cannot_end_inside_a_conversion() {
        let _ = conversions("%l");
    }

    #[test]
    #[should_panic(expected = "does not know this conversion")]
    fn text_has_no_length_prefix() {
        let _ = conversions("%ls");
    }

    #[test]
    fn linux_would_refuse_these_formats() {
        for format in [
            "%#x", "%5-d", "%sms", "%pZ", "%pi5", "%pksx", "%lc", "%.3d", "%",
        ] {
            let result = catch_unwind(|| conversions(format));
            assert!(result.is_err(), "{format}");
        }
    }

    #[test]
    #[should_panic(expected = "printable ASCII")]
    fn a_format_is_ascii() {
        let _ = conversions("é");
    }

    #[test]
    #[should_panic(expected = "at most 12")]
    fn thirteen_arguments_are_too_many() {
        let _ = conversions("%d%d%d%d%d%d%d%d%d%d%d%d%d");
    }

    #[test]
    fn arguments_keep_their_sign_and_text_becomes_its_address() {
        assert_eq!((-1i32).slot(), u64::MAX);
        assert_eq!((&&7u8).slot(), 7);
        assert_eq!(KernelPtr::<u8>::from_address(9).slot(), 9);
        let text = Text::<8>::empty();
        assert_eq!(text.slot(), (&raw const text).addr() as u64);
        let borrowed = &text;
        assert_eq!(Printable::slot(&borrowed), text.slot());
    }
}
