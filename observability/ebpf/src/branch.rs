//! Branches that a processor recorded just before an event.
//!
//! Ask for them with `Sampling::branches`, and read them in the program with
//! `Context::branches` or `producer::branch_snapshot`. The host can decode a
//! [`Branch`] from an event like any other value.

use crate::Plain;

/// One branch. Some processors also report branches of a path that they
/// guessed wrong and gave up.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct Branch {
    /// Address of the branch instruction, or zero if unknown.
    pub from: u64,

    /// Address where the program went on, or zero if unknown.
    pub to: u64,

    /// All other fields of `perf_branch_entry`, in the bit order of the
    /// machine's C compiler. The methods decode the most useful ones.
    pub details: u64,
}

// SAFETY: Three integers of 64 bits have no padding, and Linux defines this
// layout for programs and the host alike.
unsafe impl Plain for Branch {}

impl Branch {
    /// A place for a record that is still empty.
    pub const EMPTY: Self = Self {
        from: 0,
        to: 0,
        details: 0,
    };

    /// Bits of a field. C gives the first one the lowest bits on a
    /// little-endian machine, and the highest on a big-endian one.
    const fn field(self, start: u32, width: u32) -> u64 {
        let shift = if cfg!(target_endian = "big") {
            64 - start - width
        } else {
            start
        };
        (self.details >> shift) & ((1 << width) - 1)
    }

    /// Whether the processor guessed wrong where the program would go on.
    /// `None` if it did not record that.
    #[inline]
    #[must_use]
    pub const fn mispredicted(self) -> Option<bool> {
        match (self.field(0, 1), self.field(1, 1)) {
            (0, 0) => None,
            (wrong, _) => Some(wrong == 1),
        }
    }

    /// Processor cycles since the branch before this one, or zero if the
    /// processor did not count them.
    #[inline]
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub const fn cycles(self) -> u16 {
        self.field(4, 16) as u16
    }

    /// Kind of the branch as a number of Linux, `PERF_BR_*`. Zero if
    /// unknown. Some processors give it only with `Branches::KINDS`.
    #[inline]
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub const fn kind(self) -> u8 {
        self.field(20, 4) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_have_the_places_of_the_c_compiler() {
        let little = Branch {
            details: 1 | 0x1234 << 4 | 5 << 20,
            ..Branch::EMPTY
        };
        let big = Branch {
            details: 1 << 63 | 0x1234 << 44 | 5 << 40,
            ..Branch::EMPTY
        };
        let branch = if cfg!(target_endian = "big") {
            big
        } else {
            little
        };
        assert_eq!(branch.mispredicted(), Some(true));
        assert_eq!((branch.cycles(), branch.kind()), (0x1234, 5));
        assert_eq!(Branch::EMPTY.mispredicted(), None);
    }

    #[test]
    fn a_right_guess_differs_from_no_answer() {
        let bit = if cfg!(target_endian = "big") { 62 } else { 1 };
        let branch = Branch {
            details: 1 << bit,
            ..Branch::EMPTY
        };
        assert_eq!(branch.mispredicted(), Some(false));
    }
}
