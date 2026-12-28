//! Validate the SDT expressions at every site before loading a
//! register-specific arm64 handler. No address is dereferenced here.

use super::{Error, UsdtSite};
use crate::producer::aarch64::Register;

/// One scalar argument in the provider's note.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Argument {
    /// Value width in bytes. Valid widths are 1, 2, 4 and 8.
    pub width: u8,

    /// Whether the provider expects sign extension.
    pub signed: bool,

    /// Where to obtain the value at this site.
    pub source: Source,
}

/// An arm64 SDT operand. A `w` register is the low half of its
/// slot, and an `x` register can hold a narrower value too.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Source {
    /// A literal, represented by its two's complement bits.
    Constant(u64),

    /// Low bits of a general-purpose register.
    Register(Register),

    /// An address relative to a register. Reading it requires a separate
    /// checked user-memory helper. This is never a direct context load.
    Memory {
        /// Address register.
        base: Register,

        /// Signed displacement in bytes.
        displacement: i32,
    },
}

/// The general-purpose registers by number.
const NUMBERED: [Register; 31] = {
    use Register::{
        X0, X1, X2, X3, X4, X5, X6, X7, X8, X9, X10, X11, X12, X13, X14, X15, X16, X17, X18, X19,
        X20, X21, X22, X23, X24, X25, X26, X27, X28, X29, X30,
    };
    [
        X0, X1, X2, X3, X4, X5, X6, X7, X8, X9, X10, X11, X12, X13, X14, X15, X16, X17, X18, X19,
        X20, X21, X22, X23, X24, X25, X26, X27, X28, X29, X30,
    ]
};

impl UsdtSite<'_> {
    /// Decode arm64 GNU SDT scalar arguments in source order, including
    /// integer constants, registers and base-plus-displacement addresses.
    /// An address with an index register is not supported.
    ///
    /// # Errors
    ///
    /// Rejects unsupported expressions, invalid widths and registers
    /// narrower than the declared argument. Never guesses an ABI.
    pub fn aarch64_arguments(&self) -> Result<Vec<Argument>, Error> {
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

/// Length of the first argument. An address can have spaces in its brackets.
fn end(text: &str) -> usize {
    let mut inside = false;
    text.find(|c: char| {
        inside = (inside || c == '[') && c != ']';
        c.is_ascii_whitespace() && !inside
    })
    .unwrap_or(text.len())
}

fn argument(text: &str) -> Option<Argument> {
    let (size, operand) = text.split_once('@')?;
    let bytes = size.parse::<i8>().ok()?;
    let width = bytes.unsigned_abs();
    if !matches!(width, 1 | 2 | 4 | 8) {
        return None;
    }
    let source = if let Some(address) = operand.strip_prefix('[') {
        let address = address.strip_suffix(']')?;
        let (base, offset) = address.split_once(',').unwrap_or((address, "0"));
        let offset = offset.trim_ascii();
        Source::Memory {
            base: register(base.trim_ascii(), 8)?,
            displacement: offset.strip_prefix('#').unwrap_or(offset).parse().ok()?,
        }
    } else if operand.starts_with(|c: char| c.is_ascii_alphabetic()) {
        Source::Register(register(operand, width)?)
    } else {
        Source::Constant(constant(operand.strip_prefix('#').unwrap_or(operand))?)
    };
    Some(Argument {
        width,
        signed: bytes < 0,
        source,
    })
}

fn constant(literal: &str) -> Option<u64> {
    if let Some(hex) = literal.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else if literal.starts_with('-') {
        let value = literal.parse::<i64>().ok()?;
        Some(u64::from_ne_bytes(value.to_ne_bytes()))
    } else {
        literal.parse().ok()
    }
}

fn register(name: &str, width: u8) -> Option<Register> {
    if name == "sp" {
        return Some(Register::Sp);
    }
    let (bytes, number) = if let Some(number) = name.strip_prefix('x') {
        (8, number)
    } else {
        (4, name.strip_prefix('w')?)
    };
    let index: usize = number.parse().ok()?;

    // The number has one spelling, unlike what `parse` accepts.
    if width > bytes || index.to_string() != number {
        return None;
    }
    NUMBERED.get(index).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_signedness_and_addressing_are_explicit() {
        let site = UsdtSite {
            provider: "sample",
            name: "run",
            arguments: " -4@w1 -4@x2 8@x30 2@-3 4@#0x1234  1@[sp, 16] 2@[x15] -8@[x29,#-8] 8@sp",
            offset: 8,
            semaphore: None,
        };
        let memory = |base, displacement| Source::Memory { base, displacement };
        let found = site.aarch64_arguments().unwrap();
        let expected = [
            (4, true, Source::Register(Register::X1)),
            (4, true, Source::Register(Register::X2)),
            (8, false, Source::Register(Register::X30)),
            (2, false, Source::Constant(u64::MAX - 2)),
            (4, false, Source::Constant(0x1234)),
            (1, false, memory(Register::Sp, 16)),
            (2, false, memory(Register::X15, 0)),
            (8, true, memory(Register::X29, -8)),
            (8, false, Source::Register(Register::Sp)),
        ]
        .map(|(width, signed, source)| Argument {
            width,
            signed,
            source,
        });
        assert_eq!(found, expected);
        for text in [
            "0@x0",
            "3@x0",
            "8@w0",
            "8@x31",
            "8@x01",
            "8@x+1",
            "8@xzr",
            "8@d0",
            "8@[w0]",
            "8@[x0",
            "8@x0]",
            "8@[x0, x1]",
            "8@[x0, x1, lsl 3]",
            "8@[]",
            "4@",
            "4@#",
            "x0",
        ] {
            assert!(argument(text).is_none(), "{text}");
        }
    }

    #[test]
    fn an_open_bracket_is_an_error() {
        let site = UsdtSite {
            provider: "sample",
            name: "run",
            arguments: "8@[x0, 8 8@x1",
            offset: 8,
            semaphore: None,
        };
        assert!(site.aarch64_arguments().is_err());
    }
}
