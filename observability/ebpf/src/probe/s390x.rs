//! Validate the SDT expressions at every site before loading a
//! register-specific s390x handler. No address is dereferenced here.

use super::{Error, UsdtSite};
use crate::producer::s390x::Register;

/// One scalar argument in the provider's note.
pub type Argument = super::Argument<Register>;

/// An s390x SDT operand.
pub type Source = super::Source<Register>;

impl UsdtSite<'_> {
    /// Decode s390x GNU SDT scalar arguments in source order, including
    /// integer constants, registers and base-plus-displacement addresses.
    ///
    /// # Errors
    ///
    /// Rejects unsupported expressions, invalid widths and unknown registers.
    /// Never guesses an ABI.
    pub fn s390x_arguments(&self) -> Result<Vec<Argument>, Error> {
        self.arguments
            .split_ascii_whitespace()
            .map(|text| argument(text).ok_or_else(|| Error::Argument(text.into())))
            .collect()
    }
}

fn argument(text: &str) -> Option<Argument> {
    Argument::parse(text, |operand, _| {
        if operand.contains('(') {
            Source::address(operand, |name, _| register(name))
        } else if operand.starts_with('%') {
            register(operand).map(Source::Register)
        } else {
            Source::constant(operand)
        }
    })
}

/// A register such as `%r2`.
fn register(text: &str) -> Option<Register> {
    use Register::{R0, R1, R2, R3, R4, R5, R6, R7, R8, R9, R10, R11, R12, R13, R14, R15};
    let name = text.strip_prefix('%')?;
    let slots = [
        ("r0", R0),
        ("r1", R1),
        ("r2", R2),
        ("r3", R3),
        ("r4", R4),
        ("r5", R5),
        ("r6", R6),
        ("r7", R7),
        ("r8", R8),
        ("r9", R9),
        ("r10", R10),
        ("r11", R11),
        ("r12", R12),
        ("r13", R13),
        ("r14", R14),
        ("r15", R15),
    ];
    slots
        .iter()
        .find_map(|&(known, register)| (known == name).then_some(register))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_signedness_and_addressing_are_explicit() {
        let site = UsdtSite {
            provider: "sample",
            name: "run",
            arguments: "-4@%r2 8@%r15 2@-3 4@4660 1@-16(%r11) -8@160(%r15) 2@(%r1)",
            offset: 8,
            semaphore: None,
        };
        let memory = |base, displacement| Source::Memory { base, displacement };
        let expected = [
            (4, true, Source::Register(Register::R2)),
            (8, false, Source::Register(Register::R15)),
            (2, false, Source::Constant(u64::MAX - 2)),
            (4, false, Source::Constant(4660)),
            (1, false, memory(Register::R11, -16)),
            (8, true, memory(Register::R15, 160)),
            (2, false, memory(Register::R1, 0)),
        ]
        .map(|(width, signed, source)| Argument {
            width,
            signed,
            source,
        });
        assert_eq!(site.s390x_arguments().unwrap(), expected);
        for text in [
            "0@%r2",
            "3@%r2",
            "8@r2",
            "8@%r16",
            "8@%r02",
            "8@%f0",
            "8@%a2",
            "8@0(%r1,%r2)",
            "8@0(%r2",
            "8@0(r2)",
            "4@",
            "4@%",
        ] {
            assert!(argument(text).is_none(), "{text}");
        }
    }
}
