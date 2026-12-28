//! What the attribute macros accept, and the object's one closing macro.

use super::{Global, ThreadFilter};

/// Integers which the generated host bindings can set.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be set by the host",
    note = "`#[global]` accepts `Global<u32>`, `Global<u64>` and `ThreadFilter`"
)]
pub trait Scalar: Copy {}

impl Scalar for u32 {}
impl Scalar for u64 {}

/// Only initialized, immutable words that admit every bit pattern and are
/// read volatile, so a host override can be neither invalid nor missed.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be set by the host",
    note = "`#[global]` accepts `Global<u32>`, `Global<u64>` and `ThreadFilter`"
)]
pub trait Configuration {}

impl<T: Scalar> Configuration for Global<T> {}
impl Configuration for ThreadFilter {}

/// Reject exports whose validity could be broken by a scalar override.
pub const fn declare_global<T: Configuration>(value: T) -> T {
    value
}

/// Check an inline license string and append a NUL.
///
/// # Panics
///
/// Requires 1–127 bytes without NULs and room for exactly one terminator.
#[must_use]
pub const fn license_bytes<const N: usize>(text: &str) -> [u8; N] {
    assert!(N >= 2 && N <= 128);
    terminated(text)
}

/// Append a single NUL to a string.
///
/// # Panics
///
/// Requires a string without NULs and room for exactly one terminator.
#[must_use]
pub const fn terminated<const N: usize>(text: &str) -> [u8; N] {
    assert!(N == text.len() + 1);
    let mut bytes = [0; N];
    let mut i = 0;
    while i < text.len() {
        let byte = text.as_bytes()[i];
        assert!(byte != 0);
        bytes[i] = byte;
        i += 1;
    }
    bytes
}

/// Join the parts of a structure of callbacks, for `#[struct_ops]`.
///
/// # Panics
///
/// Requires parts with this total length.
#[must_use]
pub const fn declare_structure<const N: usize>(parts: &[&[u8]]) -> [u8; N] {
    let mut bytes = [0; N];
    let mut length = 0;
    let mut part = 0;
    while part < parts.len() {
        let mut i = 0;
        while i < parts[part].len() {
            bytes[length] = parts[part][i];
            length += 1;
            i += 1;
        }
        part += 1;
    }
    assert!(length == N);
    bytes
}

/// Finish a kernel program: declare its license and what a panic does.
///
/// Write `rsl_ebpf::object!(license: "GPL");` exactly once per object, with
/// the license that applies to your program. The kernel offers some helpers
/// only to GPL-compatible programs.
///
/// The panic handler never runs in a loaded program. It loops forever, so
/// the verifier rejects any program that could reach it.
#[macro_export]
macro_rules! object {
    (license: $text:literal $(,)?) => {
        #[cfg(not(target_arch = "bpf"))]
        ::core::compile_error!("object! exports BPF object symbols and needs a BPF target");
        #[cfg(target_arch = "bpf")]
        const _: () = {
            // The block keeps the name out of the surrounding module.
            #[unsafe(no_mangle)]
            #[unsafe(link_section = "license")]
            static LICENSE: [u8; $text.len() + 1] = $crate::producer::license_bytes($text);
        };
        #[cfg(target_arch = "bpf")]
        #[panic_handler]
        fn __rsl_panic(_: &::core::panic::PanicInfo<'_>) -> ! {
            loop {
                ::core::hint::spin_loop();
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_license_is_terminated_once() {
        const LICENSE: [u8; 4] = license_bytes("GPL");
        assert_eq!(&LICENSE, b"GPL\0");
    }

    #[test]
    fn a_structure_is_its_parts_in_order() {
        const WHOLE: [u8; 5] = declare_structure(&[b"ab", b"", &258u16.to_le_bytes(), b"c"]);
        assert_eq!(&WHOLE, b"ab\x02\x01c");
    }

    #[test]
    #[should_panic(expected = "byte != 0")]
    fn interior_license_nul_is_invalid() {
        let _ = license_bytes::<5>("a\0bc");
    }
}
