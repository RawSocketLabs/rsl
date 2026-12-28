//! Loops that the verifier checks once.

use core::ops::ControlFlow;
use core::ptr::{NonNull, null_mut};

use super::raw;

/// Run a closure for the numbers from zero up to `times`, until it breaks.
/// Returns how often it ran.
///
/// The verifier follows an ordinary loop turn by turn, which limits its
/// length. Its work for this closure does not grow with the number of turns.
/// Use it for long loops and for those with a limit that is known only at run
/// time.
///
/// ```ignore
/// let mut sum = 0u64;
/// let turns = repeat(1000, |index| {
///     sum += u64::from(index);
///     if sum > 5000 { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
/// });
/// ```
///
/// # Errors
///
/// Returns the helper's negative Linux error for more than 2²³ turns.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
#[inline(always)]
pub fn repeat<F>(times: u32, mut step: F) -> Result<u32, i64>
where
    F: FnMut(u32) -> ControlFlow<()>,
{
    // The verifier wants the address of stack memory or null. A closure
    // without captures has no memory.
    let state = if size_of::<F>() == 0 {
        null_mut()
    } else {
        (&raw mut step).cast()
    };

    // SAFETY: The callback has the signature that this helper calls, and gets
    // the state above, which outlives the synchronous call.
    let turns = unsafe { raw::r#loop(times, turn::<F> as *mut _, state, 0) };

    // When the verifier puts the loop into the program itself, it leaves only
    // the low half of an error. No number of turns has the sign bit there.
    let turns = turns as i32;
    if turns < 0 {
        Err(turns.into())
    } else {
        Ok(turns.unsigned_abs())
    }
}

/// Run a closure of [`repeat`] once. Linux stops after a nonzero result.
extern "C" fn turn<F>(index: u64, state: *mut F) -> u64
where
    F: FnMut(u32) -> ControlFlow<()>,
{
    let state = if size_of::<F>() == 0 {
        NonNull::dangling().as_ptr()
    } else {
        state
    };

    // SAFETY: Only `repeat` passes this function on, with its own closure,
    // and nothing else uses the closure during the call.
    let step = unsafe { &mut *state };
    #[allow(clippy::cast_possible_truncation)]
    u64::from(step(index as u32).is_break())
}
