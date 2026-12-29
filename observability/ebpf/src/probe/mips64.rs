//! Validate the SDT expressions at every site before loading a
//! register-specific handler for MIPS64. No address is dereferenced here.

use super::{Error, UsdtSite};
use crate::producer::mips64::Register;

/// One scalar argument in the provider's note.
pub type Argument = super::Argument<Register>;

/// An SDT operand of MIPS64.
pub type Source = super::Source<Register>;

impl UsdtSite<'_> {
    /// Decode MIPS64 GNU SDT scalar arguments in source order, including
    /// integer constants, registers and base-plus-displacement addresses. A
    /// register has its number, or one of the names `$gp`, `$sp`, `$fp` and
    /// `$ra`. The other names depend on the ABI.
    ///
    /// # Errors
    ///
    /// Rejects unsupported expressions, invalid widths and unknown registers.
    /// Never guesses an ABI.
    pub fn mips64_arguments(&self) -> Result<Vec<Argument>, Error> {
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
        } else if operand.starts_with('$') {
            register(operand).map(Source::Register)
        } else {
            Source::constant(operand)
        }
    })
}

/// A register such as `$4` or `$sp`.
fn register(text: &str) -> Option<Register> {
    use Register::{
        A0, A1, A2, A3, A4, A5, A6, A7, At, Fp, Gp, K0, K1, Ra, S0, S1, S2, S3, S4, S5, S6, S7, Sp,
        T0, T1, T2, T3, T8, T9, V0, V1, Zero,
    };
    let slots = [
        Zero, At, V0, V1, A0, A1, A2, A3, A4, A5, A6, A7, T0, T1, T2, T3, S0, S1, S2, S3, S4, S5,
        S6, S7, T8, T9, K0, K1, Gp, Sp, Fp, Ra,
    ];
    let name = text.strip_prefix('$')?;
    match name {
        "gp" => Some(Gp),
        "sp" => Some(Sp),
        "fp" => Some(Fp),
        "ra" => Some(Ra),
        _ => {
            let index: usize = name.parse().ok()?;
            let slot = slots.get(index).copied()?;
            (index.to_string() == name).then_some(slot)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_signedness_and_addressing_are_explicit() {
        let site = UsdtSite {
            provider: "sample",
            name: "run",
            arguments: "-4@$4 8@$31 2@-3 4@4660 1@-16($fp) -8@160($sp) 2@($9)",
            offset: 8,
            semaphore: None,
        };
        let memory = |base, displacement| Source::Memory { base, displacement };
        let expected = [
            (4, true, Source::Register(Register::A0)),
            (8, false, Source::Register(Register::Ra)),
            (2, false, Source::Constant(u64::MAX - 2)),
            (4, false, Source::Constant(4660)),
            (1, false, memory(Register::Fp, -16)),
            (8, true, memory(Register::Sp, 160)),
            (2, false, memory(Register::A5, 0)),
        ]
        .map(|(width, signed, source)| Argument {
            width,
            signed,
            source,
        });
        assert_eq!(site.mips64_arguments().unwrap(), expected);
        for text in [
            "0@$4", "3@$4", "8@$32", "8@$04", "8@4x", "8@$a0", "8@$f0", "8@$t0", "8@0($4", "8@$",
            "4@",
        ] {
            assert!(argument(text).is_none(), "{text}");
        }
    }
}
