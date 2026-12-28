//! Validate the SDT expressions at every site before loading a
//! register-specific riscv64 handler. No address is dereferenced here.

use super::{Error, UsdtSite};
use crate::producer::riscv64::Register;

/// One scalar argument in the provider's note.
pub type Argument = super::Argument<Register>;

/// A riscv64 SDT operand.
pub type Source = super::Source<Register>;

impl UsdtSite<'_> {
    /// Decode riscv64 GNU SDT scalar arguments in source order, including
    /// integer constants, registers and base-plus-displacement addresses.
    ///
    /// # Errors
    ///
    /// Rejects unsupported expressions, invalid widths and unknown registers.
    /// Never guesses an ABI.
    pub fn riscv64_arguments(&self) -> Result<Vec<Argument>, Error> {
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
        } else if operand.starts_with(|c: char| c.is_ascii_alphabetic()) {
            register(operand).map(Source::Register)
        } else {
            Source::constant(operand)
        }
    })
}

/// A register by the name of its role, such as `a0`.
fn register(text: &str) -> Option<Register> {
    use Register::{
        A0, A1, A2, A3, A4, A5, A6, A7, Gp, Ra, S0, S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11,
        Sp, T0, T1, T2, T3, T4, T5, T6, Tp,
    };
    let slots = [
        ("ra", Ra),
        ("sp", Sp),
        ("gp", Gp),
        ("tp", Tp),
        ("t0", T0),
        ("t1", T1),
        ("t2", T2),
        ("s0", S0),
        ("s1", S1),
        ("a0", A0),
        ("a1", A1),
        ("a2", A2),
        ("a3", A3),
        ("a4", A4),
        ("a5", A5),
        ("a6", A6),
        ("a7", A7),
        ("s2", S2),
        ("s3", S3),
        ("s4", S4),
        ("s5", S5),
        ("s6", S6),
        ("s7", S7),
        ("s8", S8),
        ("s9", S9),
        ("s10", S10),
        ("s11", S11),
        ("t3", T3),
        ("t4", T4),
        ("t5", T5),
        ("t6", T6),
    ];
    slots
        .iter()
        .find_map(|&(known, register)| (known == text).then_some(register))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_signedness_and_addressing_are_explicit() {
        let site = UsdtSite {
            provider: "sample",
            name: "run",
            arguments: "-4@a0 8@sp 2@-3 4@4660 1@-16(s0) -8@160(sp) 2@(t1)",
            offset: 8,
            semaphore: None,
        };
        let memory = |base, displacement| Source::Memory { base, displacement };
        let expected = [
            (4, true, Source::Register(Register::A0)),
            (8, false, Source::Register(Register::Sp)),
            (2, false, Source::Constant(u64::MAX - 2)),
            (4, false, Source::Constant(4660)),
            (1, false, memory(Register::S0, -16)),
            (8, true, memory(Register::Sp, 160)),
            (2, false, memory(Register::T1, 0)),
        ]
        .map(|(width, signed, source)| Argument {
            width,
            signed,
            source,
        });
        assert_eq!(site.riscv64_arguments().unwrap(), expected);
        for text in [
            "0@a0", "3@a0", "8@a8", "8@x10", "8@zero", "8@fa0", "8@pc", "8@%a0", "8@0(a0",
            "8@0(8)", "4@",
        ] {
            assert!(argument(text).is_none(), "{text}");
        }
    }
}
