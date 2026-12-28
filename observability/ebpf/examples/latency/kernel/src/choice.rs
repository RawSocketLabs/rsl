//! A choice between many cases, for a program and for the host that checks
//! its results.

/// Number of cases, one more than `choose` knows.
pub const CASES: u32 = 17;

/// Every case differs from the others in more than a constant, so LLVM can
/// neither compute the result nor look it up.
#[inline]
pub fn choose(case: u64, state: &mut u64) -> u64 {
    match case {
        0 => 5,
        1 => *state,
        2 => state.wrapping_add(8),
        3 => state.wrapping_mul(3),
        4 => {
            *state = 9;
            1
        }
        5 => *state ^ 7,
        6 => {
            *state &= 3;
            *state
        }
        7 => {
            *state = 0;
            44
        }
        8 => *state / 3,
        9 => *state % 5,
        10 => *state | 1,
        11 => state.wrapping_sub(6),
        12 => *state << 3,
        13 => *state >> 2,
        14 => !*state,
        15 => state.swap_bytes(),
        _ => 0,
    }
}
