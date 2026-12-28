//! Loops that the verifier checks once, and a way out of nested calls.

use core::arch::asm;
use core::mem::ManuallyDrop;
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

/// Run a closure that [`unwind`] can leave. Returns its result as `Ok`, or
/// the value given to `unwind` as `Err`.
///
/// ```ignore
/// let answer = catch(|| {
///     let header = parse(&ctx);
///     if header.version != 4 {
///         // SAFETY: Nothing here has a destructor.
///         unsafe { unwind(WRONG_VERSION) }
///     }
///     header.length
/// });
/// ```
///
/// Prefer `Result` and `?`, which work everywhere. This saves passing a result
/// through many levels. Needs Linux 7.4 on x86-64 or ARM64. Elsewhere Linux
/// refuses the program.
#[inline(always)]
pub fn catch<F: FnOnce() -> u64>(section: F) -> Result<u64, u64> {
    let mut section = ManuallyDrop::new(section);
    let state: *mut F = if size_of::<F>() == 0 {
        null_mut()
    } else {
        (&raw mut section).cast()
    };
    let (value, unwound): (u64, u64);

    // SAFETY: `enter` has the C calling convention: it takes the state in r1,
    // returns in r0 and may change r1 to r5. The state outlives the call and
    // is not used after it. The instruction after the call is where Linux
    // continues if a function unwinds. An ordinary return continues there too,
    // and passes over it.
    unsafe {
        asm!(
            "call {enter}",
            ".byte 0xe5, {register}",
            ".2byte 1",
            ".4byte 0",
            "goto +1",
            "r6 = 1",
            enter = sym enter::<F>,
            register = const UNWIND,
            inout("r1") state => _,
            inout("r6") 0u64 => unwound,
            lateout("r0") value,
            lateout("r2") _,
            lateout("r3") _,
            lateout("r4") _,
            lateout("r5") _,
        );
    }
    if unwound == 0 { Ok(value) } else { Err(value) }
}

/// Run the closure of [`catch`].
#[inline(never)]
extern "C" fn enter<F: FnOnce() -> u64>(state: *mut F) -> u64 {
    let state = if size_of::<F>() == 0 {
        NonNull::dangling().as_ptr()
    } else {
        state
    };

    // SAFETY: Only `catch` calls this, once, with its own closure, which it
    // does not drop or use again.
    let section = unsafe { state.read() };
    section()
}

/// Leave the closure of the nearest [`catch`] with this value.
///
/// Call it in the closure itself or in functions that are inlined there. The
/// verifier refuses the program if there is an ordinary call in between, or if
/// a helper called the closure, as [`repeat`] does. Without any `catch` around it,
/// this ends the program with the value as its result.
///
/// # Safety
///
/// No destructors run, and no code after this in the closure. So nothing that
/// is alive in the closure may depend on them, such as a lock or a reference
/// that has to be released. The verifier finds what belongs to Linux, but not
/// what belongs to the program.
#[inline(always)]
pub unsafe fn unwind(value: u64) -> ! {
    // LLVM follows whatever never returns with a call of `__bpf_trap`, and
    // Linux refuses instructions that nothing leads to. So this is a loop, and
    // the jump past the exit leads back to its start. The verifier knows that
    // the jump is never taken, and Linux removes it.
    loop {
        // SAFETY: The last instruction leaves this function, and the caller
        // vouches for what it skips.
        unsafe {
            asm!(
                "{never} = 1",
                "if {never} == 0 goto +1",
                ".byte 0x95, {register}, 0, 0, 0, 0, 0, 0",
                never = out(reg) _,
                register = const UNWIND,
                in("r0") value,
            );
        }
    }
}

/// The source register that makes a jump or an exit one of unwinding, in the
/// byte that has both registers.
const UNWIND: u8 = if cfg!(target_endian = "little") {
    0x10
} else {
    0x01
};
