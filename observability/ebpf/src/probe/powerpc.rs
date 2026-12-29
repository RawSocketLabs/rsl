//! Validate the SDT expressions at every site before loading a
//! register-specific handler for 32-bit `PowerPC`. No address is dereferenced here.

use super::powerpc64::number;
use super::{Error, UsdtSite};
use crate::producer::powerpc::Register;

/// One scalar argument in the provider's note.
pub type Argument = super::Argument<Register>;

/// An SDT operand of 32-bit `PowerPC`.
pub type Source = super::Source<Register>;

impl UsdtSite<'_> {
    /// Decode 32-bit `PowerPC` GNU SDT scalar arguments in source order,
    /// including integer constants, registers and base-plus-displacement
    /// addresses. An address with an index register, such as `4@9,10`, is not
    /// supported, nor is a value of 64 bits in two registers.
    ///
    /// # Errors
    ///
    /// Rejects unsupported expressions, invalid widths and unknown registers.
    /// Never guesses an ABI.
    pub fn powerpc_arguments(&self) -> Result<Vec<Argument>, Error> {
        self.arguments
            .split_ascii_whitespace()
            .map(|text| argument(text).ok_or_else(|| Error::Argument(text.into())))
            .collect()
    }
}

fn argument(text: &str) -> Option<Argument> {
    Argument::parse(text, |operand, width| {
        // Compilers write a register as a plain number and mark constants.
        if let Some(literal) = operand.strip_prefix('i') {
            Source::constant(literal)
        } else if operand.contains('(') {
            // In an address, register zero means the number zero.
            Source::address(operand, |name, _| {
                register(name).filter(|base| *base != Register::R0)
            })
        } else {
            register(operand)
                .filter(|_| width <= 4)
                .map(Source::Register)
        }
    })
}

fn register(text: &str) -> Option<Register> {
    use Register::{
        R0, R1, R2, R3, R4, R5, R6, R7, R8, R9, R10, R11, R12, R13, R14, R15, R16, R17, R18, R19,
        R20, R21, R22, R23, R24, R25, R26, R27, R28, R29, R30, R31,
    };
    let slots = [
        R0, R1, R2, R3, R4, R5, R6, R7, R8, R9, R10, R11, R12, R13, R14, R15, R16, R17, R18, R19,
        R20, R21, R22, R23, R24, R25, R26, R27, R28, R29, R30, R31,
    ];
    slots.get(number(text)?).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_signedness_and_addressing_are_explicit() {
        let site = UsdtSite {
            provider: "sample",
            name: "run",
            arguments: "-4@3 4@%r31 2@i-3 1@-16(31) 8@160(%r1)",
            offset: 8,
            semaphore: None,
        };
        let memory = |base, displacement| Source::Memory { base, displacement };
        let expected = [
            (4, true, Source::Register(Register::R3)),
            (4, false, Source::Register(Register::R31)),
            (2, false, Source::Constant(u64::MAX - 2)),
            (1, false, memory(Register::R31, -16)),
            (8, false, memory(Register::R1, 160)),
        ]
        .map(|(width, signed, source)| Argument {
            width,
            signed,
            source,
        });
        assert_eq!(site.powerpc_arguments().unwrap(), expected);
        for text in [
            "0@3", "8@3", "4@32", "4@03", "4@f0", "4@3,4", "4@16(0)", "4@i", "4@",
        ] {
            assert!(argument(text).is_none(), "{text}");
        }
    }
}
