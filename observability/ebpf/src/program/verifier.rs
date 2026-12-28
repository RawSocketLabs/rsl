//! Settings for the check that Linux makes before a program can run.

use std::ops::{BitAnd, BitOr};

/// How much the verifier writes about a program that it accepts. If it refuses
/// one, it says why without being asked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Detail {
    /// How many instructions it looked at, and how much stack each function
    /// needs.
    Summary,

    /// Also every step with what it knows about the registers. This can be many
    /// megabytes.
    Steps,
}

/// Settings for the check that Linux makes before a program can run, for
/// [`Program::verifier`](super::Program::verifier).
///
/// ```no_run
/// use rsl_ebpf::program::{Detail, Verifier};
/// # use rsl_ebpf::program::{Program, ProgramError};
/// # fn load(program: &mut Program) -> Result<(), ProgramError> {
/// program
///     .verifier(Verifier::new().strict_alignment().log(Detail::Summary))
///     .load()?;
/// eprintln!("{}", program.verifier_log());
/// # Ok(()) }
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Verifier {
    /// `BPF_F_*` of `BPF_PROG_LOAD`.
    flags: u32,

    /// What to write about a program without a mistake.
    log: Option<Detail>,
}

impl Verifier {
    /// Check as usual and write nothing about a good program.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            flags: 0,
            log: None,
        }
    }

    fn with(mut self, flag: u32) -> Self {
        self.flags = self.flags.bitor(flag);
        self
    }

    fn without(mut self, flag: u32) -> Self {
        self.flags = self.flags.bitand(!flag);
        self
    }

    /// Keep the log of a program that Linux accepts, for
    /// [`Program::verifier_log`](super::Program::verifier_log). Of a log of
    /// more than 256 MiB, only the end is kept.
    #[must_use]
    pub const fn log(mut self, detail: Detail) -> Self {
        self.log = Some(detail);
        self
    }

    /// Refuse memory access at addresses that are not a multiple of its size,
    /// as machines without such access do. A program that passes here is
    /// portable in this respect.
    #[must_use]
    pub fn strict_alignment(self) -> Self {
        self.without(1 << 1).with(1)
    }

    /// Accept memory access at any address, also on a machine where Linux
    /// expects alignment. The program can then fail while it runs. Of this and
    /// [`strict_alignment`](Self::strict_alignment) the last call counts.
    #[must_use]
    pub fn any_alignment(self) -> Self {
        self.without(1).with(1 << 1)
    }

    /// Fill the upper halves of registers with random bits wherever the
    /// verifier believes that nothing reads them. This is for tests of the
    /// verifier and of compilers.
    #[must_use]
    pub fn random_upper_halves(self) -> Self {
        self.with(1 << 2)
    }

    /// Compare the state with earlier ones more often than usual. This is for
    /// tests of the verifier.
    #[must_use]
    pub fn frequent_states(self) -> Self {
        self.with(1 << 3)
    }

    /// Refuse a program for which the verifier's knowledge about a register
    /// contradicts itself. Otherwise Linux forgets that knowledge and goes on.
    /// This is for tests of the verifier. Needs Linux 6.8.
    #[must_use]
    pub fn consistent_bounds(self) -> Self {
        self.with(1 << 7)
    }

    /// Flags for `BPF_PROG_LOAD`.
    pub(crate) const fn flags(self) -> u32 {
        self.flags
    }

    /// Whether to keep the log of a good program.
    pub(crate) const fn is_logged(self) -> bool {
        self.log.is_some()
    }

    /// `BPF_LOG_LEVEL1`, `BPF_LOG_LEVEL2` and `BPF_LOG_STATS`. The first one
    /// shows the steps to a mistake.
    pub(crate) const fn level(self) -> u32 {
        match self.log {
            None => 1,
            Some(Detail::Summary) => 5,
            Some(Detail::Steps) => 6,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_become_the_flags_and_levels_of_linux() {
        let all = Verifier::new()
            .strict_alignment()
            .any_alignment()
            .random_upper_halves()
            .frequent_states()
            .consistent_bounds();
        assert_eq!(all.flags(), 0b1000_1110);
        assert_eq!(all.strict_alignment().flags(), 0b1000_1101);
        assert_eq!((all.level(), all.is_logged()), (1, false));
        assert_eq!(all.log(Detail::Summary).level(), 5);
        assert_eq!(all.log(Detail::Steps).level(), 6);
        assert!(all.log(Detail::Steps).is_logged());
    }
}
