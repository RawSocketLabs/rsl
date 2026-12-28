//! Validate the SDT expressions at every site before loading a
//! register-specific x86-64 handler. No address is dereferenced here.

use super::{Error, UsdtSite};
use crate::producer::x86_64::Register;

/// One scalar argument in the provider's note.
pub type Argument = super::Argument<Register>;

/// An x86-64 SDT operand.
pub type Source = super::Source<Register>;

impl UsdtSite<'_> {
    /// Decode x86-64 GNU SDT scalar arguments in source order, including
    /// integer constants, registers and base-plus-displacement addresses.
    ///
    /// # Errors
    ///
    /// Rejects unsupported expressions, invalid widths and registers
    /// narrower than the declared argument. Never guesses an ABI.
    pub fn x86_64_arguments(&self) -> Result<Vec<Argument>, Error> {
        self.arguments
            .split_ascii_whitespace()
            .map(|text| argument(text).ok_or_else(|| Error::Argument(text.into())))
            .collect()
    }
}

fn argument(text: &str) -> Option<Argument> {
    Argument::parse(text, |operand, width| {
        if let Some(literal) = operand.strip_prefix('$') {
            Source::constant(literal)
        } else if operand.contains('(') {
            Source::address(operand, register)
        } else {
            register(operand, width).map(Source::Register)
        }
    })
}

fn register(text: &str, width: u8) -> Option<Register> {
    use Register::{R8, R9, R10, R11, R12, R13, R14, R15, Rax, Rbp, Rbx, Rcx, Rdi, Rdx, Rsi, Rsp};
    let name = text.strip_prefix('%')?;
    let slots = [
        (Rax, ["al", "ax", "eax", "rax"]),
        (Rbx, ["bl", "bx", "ebx", "rbx"]),
        (Rcx, ["cl", "cx", "ecx", "rcx"]),
        (Rdx, ["dl", "dx", "edx", "rdx"]),
        (Rdi, ["dil", "di", "edi", "rdi"]),
        (Rsi, ["sil", "si", "esi", "rsi"]),
        (Rbp, ["bpl", "bp", "ebp", "rbp"]),
        (Rsp, ["spl", "sp", "esp", "rsp"]),
        (R8, ["r8b", "r8w", "r8d", "r8"]),
        (R9, ["r9b", "r9w", "r9d", "r9"]),
        (R10, ["r10b", "r10w", "r10d", "r10"]),
        (R11, ["r11b", "r11w", "r11d", "r11"]),
        (R12, ["r12b", "r12w", "r12d", "r12"]),
        (R13, ["r13b", "r13w", "r13d", "r13"]),
        (R14, ["r14b", "r14w", "r14d", "r14"]),
        (R15, ["r15b", "r15w", "r15d", "r15"]),
    ];
    slots.iter().find_map(|(reg, names)| {
        names
            .iter()
            .position(|&n| n == name)
            .filter(|&i| 1u8 << i >= width)
            .map(|_| *reg)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_signedness_and_addressing_are_explicit() {
        let site = UsdtSite {
            provider: "sample",
            name: "run",
            arguments: "-4@%edi 8@%r9 2@$-3 4@$0x1234 1@-16(%rbp) 2@(%r15)",
            offset: 8,
            semaphore: None,
        };
        let args = site.x86_64_arguments().unwrap();
        assert_eq!(
            args[0],
            Argument {
                width: 4,
                signed: true,
                source: Source::Register(Register::Rdi)
            }
        );
        assert_eq!(args[1].source, Source::Register(Register::R9));
        assert_eq!(args[2].source, Source::Constant(u64::MAX - 2));
        assert_eq!(args[3].source, Source::Constant(0x1234));
        assert_eq!(
            args[4].source,
            Source::Memory {
                base: Register::Rbp,
                displacement: -16
            }
        );
        assert_eq!(
            args[5].source,
            Source::Memory {
                base: Register::R15,
                displacement: 0
            }
        );
        for text in [
            "0@%rax",
            "3@%rax",
            "4@%ah",
            "8@%eax",
            "4@(%edi)",
            "1@%xmm0",
            "8@%rip",
            "1@%rax)",
            "4@-8(%rbp,%rax,4)",
            "4@$",
            "1@123",
        ] {
            assert!(argument(text).is_none(), "{text}");
        }
    }
}
