//! Validate the SDT expressions at every site before loading a
//! register-specific powerpc64 handler. No address is dereferenced here.

use super::{Error, UsdtSite};
use crate::producer::powerpc64::Register;

/// One scalar argument in the provider's note.
pub type Argument = super::Argument<Register>;

/// A powerpc64 SDT operand.
pub type Source = super::Source<Register>;

impl UsdtSite<'_> {
    /// Decode powerpc64 GNU SDT scalar arguments in source order, including
    /// integer constants, registers and base-plus-displacement addresses.
    ///
    /// # Errors
    ///
    /// Rejects unsupported expressions, invalid widths and unknown registers.
    /// An address with an index register, such as `8@9,10`, is not supported.
    /// Never guesses an ABI.
    pub fn powerpc64_arguments(&self) -> Result<Vec<Argument>, Error> {
        self.arguments
            .split_ascii_whitespace()
            .map(|text| argument(text).ok_or_else(|| Error::Argument(text.into())))
            .collect()
    }
}

fn argument(text: &str) -> Option<Argument> {
    Argument::parse(text, |operand, _| {
        // Compilers write a register as a plain number and mark constants.
        if let Some(literal) = operand.strip_prefix('i') {
            Source::constant(literal)
        } else if operand.contains('(') {
            // In an address, register zero means the number zero.
            Source::address(operand, |name, _| {
                register(name).filter(|base| *base != Register::R0)
            })
        } else {
            register(operand).map(Source::Register)
        }
    })
}

/// Number of a register such as `3`, `r3` or `%r3`.
pub(super) fn number(text: &str) -> Option<usize> {
    let number = text.trim_start_matches('%').trim_start_matches('r');
    let canonical = [number, &format!("r{number}"), &format!("%r{number}")].contains(&text);
    let index: usize = number.parse().ok()?;
    (canonical && index.to_string() == number).then_some(index)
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
            arguments: "-4@3 8@%r31 2@i-3 4@i4660 1@-16(31) -8@160(%r1) 2@(r9)",
            offset: 8,
            semaphore: None,
        };
        let memory = |base, displacement| Source::Memory { base, displacement };
        let expected = [
            (4, true, Source::Register(Register::R3)),
            (8, false, Source::Register(Register::R31)),
            (2, false, Source::Constant(u64::MAX - 2)),
            (4, false, Source::Constant(4660)),
            (1, false, memory(Register::R31, -16)),
            (8, true, memory(Register::R1, 160)),
            (2, false, memory(Register::R9, 0)),
        ]
        .map(|(width, signed, source)| Argument {
            width,
            signed,
            source,
        });
        assert_eq!(site.powerpc64_arguments().unwrap(), expected);
        for text in [
            "0@3", "3@3", "8@32", "8@03", "8@%3", "8@rr3", "8@+3", "8@-3", "8@f0", "8@3,4",
            "8@0(3,4)", "8@16(0)", "8@0(3", "8@i", "4@", "4@r",
        ] {
            assert!(argument(text).is_none(), "{text}");
        }
    }
}
