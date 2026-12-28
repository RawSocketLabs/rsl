//! Checks inside a guest test's programs. A program notes zero when all of
//! them passed, and otherwise the line of the first one that failed with the
//! error above it.

use crate::notes::note;

/// The first failure of a program.
pub type Checked = Result<(), u64>;

/// Get the value of an option. Comparing the whole option instead lets LLVM
/// read the missing value, which the verifier refuses.
macro_rules! some {
    ($option:expr) => {
        match $option {
            Some(value) => value,
            None => return Err(line!().into()),
        }
    };
}

macro_rules! check {
    ($condition:expr) => {
        if !$condition {
            return Err(line!().into());
        }
    };
}

/// Get the value of a helper's result.
macro_rules! good {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(code) => return Err(u64::from(line!()) | code.cast_unsigned() << 32),
        }
    };
}

/// Note zero, or the line of the failed check with the error above it.
pub fn done(slot: u32, checked: Checked) {
    note(slot, checked.err().unwrap_or(0));
}
