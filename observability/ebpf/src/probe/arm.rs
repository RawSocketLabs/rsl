//! Validate the SDT expressions at every site before loading a
//! register-specific handler for 32-bit ARM. No address is dereferenced here.

use super::operand::end;
use super::{Error, UsdtSite};
use crate::producer::arm::Register;

/// One scalar argument in the provider's note.
pub type Argument = super::Argument<Register>;

/// An SDT operand of 32-bit ARM.
pub type Source = super::Source<Register>;

impl UsdtSite<'_> {
    /// Decode 32-bit ARM GNU SDT scalar arguments in source order, including
    /// integer constants, registers and base-plus-displacement addresses.
    /// An address with an index register is not supported, nor is a value of
    /// 64 bits in two registers.
    ///
    /// # Errors
    ///
    /// Rejects unsupported expressions, invalid widths and unknown registers.
    /// Never guesses an ABI.
    pub fn arm_arguments(&self) -> Result<Vec<Argument>, Error> {
        let mut found = Vec::new();
        let mut rest = self.arguments.trim_ascii_start();
        while !rest.is_empty() {
            let (text, after) = rest.split_at(end(rest));
            found.push(argument(text).ok_or_else(|| Error::Argument(text.into()))?);
            rest = after.trim_ascii_start();
        }
        Ok(found)
    }
}

fn argument(text: &str) -> Option<Argument> {
    Argument::parse(text, |operand, width| {
        if operand.starts_with('[') {
            Source::brackets(operand, |name, _| register(name))
        } else if operand.starts_with(|c: char| c.is_ascii_alphabetic()) {
            register(operand)
                .filter(|_| width <= 4)
                .map(Source::Register)
        } else {
            Source::constant(operand.strip_prefix('#').unwrap_or(operand))
        }
    })
}

/// A register such as `r3` or `sp`.
fn register(name: &str) -> Option<Register> {
    use Register::{Fp, Ip, Lr, Pc, R0, R1, R2, R3, R4, R5, R6, R7, R8, R9, R10, Sp};
    Some(match name {
        "r0" => R0,
        "r1" => R1,
        "r2" => R2,
        "r3" => R3,
        "r4" => R4,
        "r5" => R5,
        "r6" => R6,
        "r7" => R7,
        "r8" => R8,
        "r9" | "sb" => R9,
        "r10" | "sl" => R10,
        "r11" | "fp" => Fp,
        "r12" | "ip" => Ip,
        "r13" | "sp" => Sp,
        "r14" | "lr" => Lr,
        "r15" | "pc" => Pc,
        _ => return None,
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
            arguments: "-4@r1 4@fp 2@#-3 4@4660  1@[sp, #16] 2@[r5] -4@[fp,#-8] 8@[sp]",
            offset: 8,
            semaphore: None,
        };
        let memory = |base, displacement| Source::Memory { base, displacement };
        let expected = [
            (4, true, Source::Register(Register::R1)),
            (4, false, Source::Register(Register::Fp)),
            (2, false, Source::Constant(u64::MAX - 2)),
            (4, false, Source::Constant(4660)),
            (1, false, memory(Register::Sp, 16)),
            (2, false, memory(Register::R5, 0)),
            (4, true, memory(Register::Fp, -8)),
            (8, false, memory(Register::Sp, 0)),
        ]
        .map(|(width, signed, source)| Argument {
            width,
            signed,
            source,
        });
        assert_eq!(site.arm_arguments().unwrap(), expected);
        for text in [
            "0@r0",
            "3@r0",
            "8@r0",
            "4@r16",
            "4@r01",
            "4@s0",
            "4@x0",
            "4@[r0",
            "4@r0]",
            "4@[r0,r1]",
            "4@[]",
            "4@",
            "4@#",
            "r0",
        ] {
            assert!(argument(text).is_none(), "{text}");
        }
    }
}
