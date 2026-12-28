//! Operands of USDT notes, as far as the processors agree on them.

/// One scalar argument in the provider's note, on a processor with registers `R`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Argument<R> {
    /// Value width in bytes. Valid widths are 1, 2, 4 and 8.
    pub width: u8,

    /// Whether the provider expects sign extension.
    pub signed: bool,

    /// Where to obtain the value at this site.
    pub source: Source<R>,
}

/// Where an argument is. If the argument is narrower than its register, it is
/// in the low bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Source<R> {
    /// A literal, represented by its two's complement bits.
    Constant(u64),

    /// Low bits of a general-purpose register.
    Register(R),

    /// An address relative to a register. Reading it requires a separate
    /// checked user-memory helper. This is never a direct context load.
    Memory {
        /// Address register.
        base: R,

        /// Signed displacement in bytes.
        displacement: i32,
    },
}

impl<R> Argument<R> {
    /// Read the size in front of the operand. `source` reads the rest for
    /// the width that it gets.
    pub(super) fn parse(
        text: &str,
        source: impl Fn(&str, u8) -> Option<Source<R>>,
    ) -> Option<Self> {
        let (size, operand) = text.split_once('@')?;
        let bytes = size.parse::<i8>().ok()?;
        let width = bytes.unsigned_abs();
        if !matches!(width, 1 | 2 | 4 | 8) {
            return None;
        }
        Some(Self {
            width,
            signed: bytes < 0,
            source: source(operand, width)?,
        })
    }
}

impl<R> Source<R> {
    /// A number.
    pub(super) fn constant(literal: &str) -> Option<Self> {
        let value = if let Some(hex) = literal.strip_prefix("0x") {
            u64::from_str_radix(hex, 16).ok()?
        } else if literal.starts_with('-') {
            u64::from_ne_bytes(literal.parse::<i64>().ok()?.to_ne_bytes())
        } else {
            literal.parse().ok()?
        };
        Some(Self::Constant(value))
    }

    /// An address such as `-8(%rbp)`, or `None` if it is not one.
    pub(super) fn address(operand: &str, register: impl Fn(&str, u8) -> Option<R>) -> Option<Self> {
        let (offset, base) = operand.strip_suffix(')')?.split_once('(')?;
        let displacement = if offset.is_empty() {
            0
        } else {
            offset.parse().ok()?
        };
        let base = register(base, 8)?;
        Some(Self::Memory { base, displacement })
    }
}
