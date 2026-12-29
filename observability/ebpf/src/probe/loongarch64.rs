//! Validate the SDT expressions at every site before loading a
//! register-specific loongarch64 handler. No address is dereferenced here.

use super::{Error, UsdtSite};
use crate::producer::loongarch64::Register;

/// One scalar argument in the provider's note.
pub type Argument = super::Argument<Register>;

/// A loongarch64 SDT operand.
pub type Source = super::Source<Register>;

impl UsdtSite<'_> {
    /// Decode loongarch64 GNU SDT scalar arguments in source order, including
    /// integer constants, registers and base-plus-displacement addresses.
    ///
    /// # Errors
    ///
    /// Rejects unsupported expressions, invalid widths and unknown registers.
    /// Never guesses an ABI.
    pub fn loongarch64_arguments(&self) -> Result<Vec<Argument>, Error> {
        // Clang puts a space inside of an address, as in `8@$sp, 16`.
        self.arguments
            .replace(", ", ",")
            .split_ascii_whitespace()
            .map(|text| argument(text).ok_or_else(|| Error::Argument(text.into())))
            .collect()
    }
}

fn argument(text: &str) -> Option<Argument> {
    Argument::parse(text, |operand, _| {
        if let Some((base, displacement)) = operand.split_once(',') {
            Some(Source::Memory {
                base: register(base)?,
                displacement: displacement.parse().ok()?,
            })
        } else if operand.starts_with('$') {
            register(operand).map(Source::Register)
        } else {
            Source::constant(operand)
        }
    })
}

/// A register by its number or the name of its role, such as `$r4` or `$a0`.
fn register(text: &str) -> Option<Register> {
    use Register::{
        A0, A1, A2, A3, A4, A5, A6, A7, Fp, R21, Ra, S0, S1, S2, S3, S4, S5, S6, S7, S8, Sp, T0,
        T1, T2, T3, T4, T5, T6, T7, T8, Tp, Zero,
    };
    let name = text.strip_prefix('$')?;
    let slots = [
        ("zero", Zero),
        ("ra", Ra),
        ("tp", Tp),
        ("sp", Sp),
        ("a0", A0),
        ("a1", A1),
        ("a2", A2),
        ("a3", A3),
        ("a4", A4),
        ("a5", A5),
        ("a6", A6),
        ("a7", A7),
        ("t0", T0),
        ("t1", T1),
        ("t2", T2),
        ("t3", T3),
        ("t4", T4),
        ("t5", T5),
        ("t6", T6),
        ("t7", T7),
        ("t8", T8),
        ("r21", R21),
        ("fp", Fp),
        ("s0", S0),
        ("s1", S1),
        ("s2", S2),
        ("s3", S3),
        ("s4", S4),
        ("s5", S5),
        ("s6", S6),
        ("s7", S7),
        ("s8", S8),
    ];
    slots
        .iter()
        .enumerate()
        .find_map(|(number, &(role, register))| {
            (role == name || format!("r{number}") == name).then_some(register)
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
            arguments: "-4@$r4 8@$a7 2@-3 4@4660 1@$r22,-16 -8@$sp, 160 2@$r21",
            offset: 8,
            semaphore: None,
        };
        let memory = |base, displacement| Source::Memory { base, displacement };
        let expected = [
            (4, true, Source::Register(Register::A0)),
            (8, false, Source::Register(Register::A7)),
            (2, false, Source::Constant(u64::MAX - 2)),
            (4, false, Source::Constant(4660)),
            (1, false, memory(Register::Fp, -16)),
            (8, true, memory(Register::Sp, 160)),
            (2, false, Source::Register(Register::R21)),
        ]
        .map(|(width, signed, source)| Argument {
            width,
            signed,
            source,
        });
        assert_eq!(site.loongarch64_arguments().unwrap(), expected);
        for text in [
            "0@$r4",
            "3@$r4",
            "8@a0",
            "8@$r32",
            "8@$r04",
            "8@$f0",
            "8@$a8",
            "8@$r3,",
            "8@$r3,$r4",
            "8@3($r4)",
            "4@",
            "4@$",
        ] {
            assert!(argument(text).is_none(), "{text}");
        }
    }
}
