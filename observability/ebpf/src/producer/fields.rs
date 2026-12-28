//! Timers, queued work and locks at their place in a map.
//!
//! The types themselves are in [`crate::fields`]. A program can use one only
//! through its [`Slot`], which [`Slot::parts`] gives.

use core::ffi::c_void;

use super::helpers::status;
use super::maps::access::{input, map};
use super::maps::{Array, HashMap, LruHashMap, Map, ResizableHashMap, Slot};
use super::{KernelPtr, raw};
use crate::Plain;
use crate::fields::{
    Clock, FieldKind, RcuCallback, ResilientLock, SpinLock, TaskWork, Timer, Work,
};

// The last argument of a function with `aux` belongs to the verifier. Kernels
// before 7.0 count it. Later ones have a function without it and ignore what is
// in the register.
unsafe extern "C" {
    fn bpf_wq_init(work: *mut c_void, map: *mut c_void, flags: u32) -> i32;
    fn bpf_wq_set_callback(
        work: *mut c_void,
        callback: Callback,
        flags: u32,
        aux: *mut c_void,
    ) -> i32;
    fn bpf_wq_start(work: *mut c_void, flags: u32) -> i32;
    fn bpf_task_work_schedule_signal(
        task: *mut c_void,
        work: *mut c_void,
        map: *mut c_void,
        callback: Callback,
        aux: *mut c_void,
    ) -> i32;
    fn bpf_task_work_schedule_resume(
        task: *mut c_void,
        work: *mut c_void,
        map: *mut c_void,
        callback: Callback,
        aux: *mut c_void,
    ) -> i32;
    fn bpf_call_rcu(head: *mut c_void, map: *mut c_void, callback: Callback) -> i32;
    fn bpf_call_rcu_tasks_trace(head: *mut c_void, map: *mut c_void, callback: Callback) -> i32;
    fn bpf_res_spin_lock(lock: *mut c_void) -> i32;
    fn bpf_res_spin_unlock(lock: *mut c_void);
    fn bpf_res_spin_lock_irqsave(lock: *mut c_void, state: *mut u64) -> i32;
    fn bpf_res_spin_unlock_irqrestore(lock: *mut c_void, state: *mut u64);
    fn bpf_local_irq_save(state: *mut u64);
    fn bpf_local_irq_restore(state: *mut u64);
    fn bpf_preempt_disable();
    fn bpf_preempt_enable();
}

/// What the kernel calls later, with a map and the address of a key and of
/// its value.
type Callback = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> u64;

/// A map whose values can contain a timer or work.
pub trait Entries: Map + Sized + 'static {
    /// Finds a value.
    type Key: Plain;

    /// Contains the timer or work.
    type Value: Plain;
}

macro_rules! entries {
    ($(($($generic:tt)*) $name:ty, $key:ty;)*) => {$(
        impl<$($generic)* V: Plain> Entries for $name {
            type Key = $key;
            type Value = V;
        }
    )*};
}

entries! {
    (K: Plain,) HashMap<K, V>, K;
    (K: Plain,) LruHashMap<K, V>, K;
    (K: Plain,) ResizableHashMap<K, V>, K;
    () Array<V>, u32;
}

/// The kernel function for a closure.
#[inline(always)]
const fn callback<M, F>(_: F) -> Callback
where
    M: Entries,
    F: Fn(&'static M, M::Key, Slot<M::Value>) + Copy + 'static,
{
    const {
        assert!(
            size_of::<F>() == 0,
            "the closure runs later, so it cannot use variables from around it"
        );
    }
    run::<M, F>
}

/// Run a closure of [`callback`] once.
extern "C" fn run<M, F>(map: *mut c_void, key: *mut c_void, value: *mut c_void) -> u64
where
    M: Entries,
    F: Fn(&'static M, M::Key, Slot<M::Value>) + Copy + 'static,
{
    // SAFETY: Only `callback` names this function, for a closure that exists
    // and has no size, and which holds no borrow that could have ended. The
    // kernel passes the map whose timer or work this is,
    // and the verifier has compared that with the map that `prepare` got. So
    // the key and the value have the types of M, and stay valid for the call.
    // No method of a map reads its declaration.
    unsafe {
        let step = core::ptr::NonNull::<F>::dangling().as_ref();
        step(
            &*map.cast::<M>(),
            key.cast::<M::Key>().read_volatile(),
            Slot::known(value),
        );
    }

    // Linux has no other result for these.
    0
}

/// Start at a time and not after a time.
const ABSOLUTE: u64 = 1;

/// Stay on the CPU that starts the timer.
const PINNED: u64 = 2;

impl<C: Clock> Slot<Timer<C>> {
    /// Choose what the timer calls, and set it up if it is new.
    ///
    /// `map` has to be the one that contains this timer. The verifier refuses
    /// any other. The closure gets that map, the key and the value of the
    /// timer, and no variables from around it. An `Array` has the index as
    /// its key.
    ///
    /// ```ignore
    /// let session = SESSIONS.slot(&id)?.parts();
    /// session.idle.prepare(&SESSIONS, |sessions, id, _| {
    ///     let _ = sessions.delete(&id);
    /// })?;
    /// session.idle.start(30_000_000_000)?;
    /// ```
    ///
    /// The closure cannot sleep. To run again it starts the timer again.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, such as `EPERM` when nothing
    /// outside of the kernel holds the map.
    #[inline(always)]
    pub fn prepare<M, F>(self, entries: &'static M, step: F) -> Result<(), i64>
    where
        M: Entries,
        F: Fn(&'static M, M::Key, Slot<M::Value>) + Copy + 'static,
    {
        let timer = self.as_ptr().cast();

        // SAFETY: The verifier accepts only a timer inside a value of this
        // map. The clock is a part of the type, so a timer that is already
        // set up has the right one.
        unsafe {
            ready(raw::timer_init(timer, map(entries), C::ID))?;
            status(raw::timer_set_callback(
                timer,
                callback::<M, F>(step) as *mut c_void,
            ))
        }
    }

    /// Call the closure after this many nanoseconds. A timer that already
    /// runs starts anew.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, such as `EINVAL` without
    /// [`Self::prepare`].
    #[inline(always)]
    pub fn start(self, nanos: u64) -> Result<(), i64> {
        self.schedule(nanos, 0)
    }

    /// Call the closure when the clock of the timer has this value. Needs
    /// Linux 6.4.
    ///
    /// # Errors
    ///
    /// As [`Self::start`].
    #[inline(always)]
    pub fn start_at(self, nanos: u64) -> Result<(), i64> {
        self.schedule(nanos, ABSOLUTE)
    }

    /// [`Self::start`], with the call on this CPU. Needs Linux 6.7.
    ///
    /// # Errors
    ///
    /// As [`Self::start`].
    #[inline(always)]
    pub fn start_here(self, nanos: u64) -> Result<(), i64> {
        self.schedule(nanos, PINNED)
    }

    #[inline(always)]
    fn schedule(self, nanos: u64, flags: u64) -> Result<(), i64> {
        // SAFETY: The verifier accepts only a timer inside a map.
        status(unsafe { raw::timer_start(self.as_ptr().cast(), nanos, flags) })
    }

    /// Stop the timer and wait for a call that is in progress. Returns
    /// whether it was set. This also takes the closure away, so call
    /// [`Self::prepare`] again before the next start.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error: `EINVAL` without
    /// [`Self::prepare`], `EDEADLK` in the closure of the timer itself or of
    /// one that cancels this one, and `EOPNOTSUPP` with interrupts off.
    #[inline(always)]
    pub fn cancel(self) -> Result<bool, i64> {
        // SAFETY: The verifier accepts only a timer inside a map.
        let stopped = unsafe { raw::timer_cancel(self.as_ptr().cast()) };
        if stopped < 0 {
            Err(stopped)
        } else {
            Ok(stopped != 0)
        }
    }
}

/// Accept that something is already set up.
#[inline(always)]
const fn ready(result: i64) -> Result<(), i64> {
    /// `EBUSY`.
    const BUSY: i64 = -16;

    if result < 0 && result != BUSY {
        Err(result)
    } else {
        Ok(())
    }
}

impl Slot<Work> {
    /// Choose what the work calls, and set it up if it is new. See
    /// [`Slot::<Timer>::prepare`](Slot#method.prepare) for the parameters.
    ///
    /// The closure can sleep.
    ///
    /// # Errors
    ///
    /// Returns the function's negative Linux error, such as `EPERM` when
    /// nothing outside of the kernel holds the map.
    #[inline(always)]
    pub fn prepare<M, F>(self, entries: &'static M, step: F) -> Result<(), i64>
    where
        M: Entries,
        F: Fn(&'static M, M::Key, Slot<M::Value>) + Copy + 'static,
    {
        let work = self.as_ptr().cast();

        // SAFETY: The verifier accepts only work inside a value of this map.
        unsafe {
            ready(bpf_wq_init(work, map(entries), 0).into())?;
            let step = callback::<M, F>(step);
            status(bpf_wq_set_callback(work, step, 0, core::ptr::null_mut()).into())
        }
    }

    /// Call the closure soon. Work that already waits runs once.
    ///
    /// # Errors
    ///
    /// Returns the function's negative Linux error, such as `EINVAL` without
    /// [`Self::prepare`].
    #[inline(always)]
    pub fn start(self) -> Result<(), i64> {
        // SAFETY: The verifier accepts only work inside a map.
        status(unsafe { bpf_wq_start(self.as_ptr().cast(), 0) }.into())
    }
}

macro_rules! schedules {
    ($($(#[$doc:meta])* $name:ident = $function:ident;)*) => {
        impl Slot<TaskWork> {$(
            $(#[$doc])*
            ///
            /// `entries` has to be the map that contains this work. The closure
            /// gets that map, the key and the value, and no variables from
            /// around it. It can sleep.
            ///
            /// # Errors
            ///
            /// Returns the function's negative Linux error: `EBUSY` while the
            /// work already waits or runs, and when nothing outside of the
            /// kernel holds the map.
            #[inline(always)]
            pub fn $name<T, M, F>(
                self,
                task: KernelPtr<T>,
                entries: &'static M,
                step: F,
            ) -> Result<(), i64>
            where
                M: Entries,
                F: Fn(&'static M, M::Key, Slot<M::Value>) + Copy + 'static,
            {
                // SAFETY: The verifier accepts only work inside a value of
                // this map and a task that it knows.
                status(
                    unsafe {
                        $function(
                            task.address() as *mut c_void,
                            self.as_ptr().cast(),
                            map(entries),
                            callback::<M, F>(step),
                            core::ptr::null_mut(),
                        )
                    }
                    .into(),
                )
            }
        )*}
    };
}

schedules! {
    /// Run the closure in this thread as soon as possible, which interrupts
    /// a system call that waits, as a signal does.
    on_signal = bpf_task_work_schedule_signal;

    /// Run the closure in this thread when it next returns to user space.
    on_resume = bpf_task_work_schedule_resume;
}

macro_rules! after_readers {
    ($($(#[$doc:meta])* $name:ident = $function:ident;)*) => {
        impl Slot<RcuCallback> {$(
            $(#[$doc])*
            ///
            /// `entries` has to be the map that contains this field. The
            /// closure gets that map, the key and the value, and no variables
            /// from around it. It cannot sleep. It can ask for another call.
            ///
            /// # Errors
            ///
            /// Returns the function's negative Linux error: `EBUSY` while a
            /// call is still due, `EPERM` when nothing outside of the kernel
            /// holds the map, and `EBADF` when the program is going away.
            #[inline(always)]
            pub fn $name<M, F>(self, entries: &'static M, step: F) -> Result<(), i64>
            where
                M: Entries,
                F: Fn(&'static M, M::Key, Slot<M::Value>) + Copy + 'static,
            {
                // SAFETY: The verifier accepts only a field inside a value of
                // this map.
                status(
                    unsafe {
                        $function(self.as_ptr().cast(), map(entries), callback::<M, F>(step))
                    }
                    .into(),
                )
            }
        )*}
    };
}

after_readers! {
    /// Run the closure once every program that cannot sleep and that runs now
    /// has ended.
    call = bpf_call_rcu;

    /// Run the closure once every program that runs now has ended, also those
    /// that can sleep. This can take longer.
    call_after_sleepers = bpf_call_rcu_tasks_trace;
}

impl Slot<SpinLock> {
    /// Hold the lock during a closure. It protects what all users of the map
    /// agree on, usually the other members of the same value.
    ///
    /// ```ignore
    /// let account = ACCOUNTS.slot(&id)?.parts();
    /// account.lock.with(|| {
    ///     account.packets.set(account.packets.get() + 1);
    ///     account.bytes.set(account.bytes.get() + length);
    /// });
    /// ```
    ///
    /// The verifier refuses a call of a helper or a loop without a fixed end
    /// in the closure.
    #[inline(always)]
    pub fn with<R>(self, section: impl FnOnce() -> R) -> R {
        // SAFETY: The verifier accepts only a lock inside a map. The calls
        // are a pair around code that cannot unwind.
        unsafe { raw::spin_lock(self.as_ptr().cast()) };
        let result = section();

        // SAFETY: The lock was taken above.
        unsafe { raw::spin_unlock(self.as_ptr().cast()) };
        result
    }
}

impl Slot<ResilientLock> {
    /// Hold the lock during a closure, which does not run after an error.
    ///
    /// # Errors
    ///
    /// Returns `EDEADLK` if waiting could never end, and `ETIMEDOUT` after a
    /// quarter of a second.
    #[inline(always)]
    pub fn with<R>(self, section: impl FnOnce() -> R) -> Result<R, i64> {
        // SAFETY: The verifier accepts only a lock inside a map. The calls
        // are a pair around code that cannot unwind.
        status(unsafe { bpf_res_spin_lock(self.as_ptr().cast()) }.into())?;
        let result = section();

        // SAFETY: The lock was taken above.
        unsafe { bpf_res_spin_unlock(self.as_ptr().cast()) };
        Ok(result)
    }

    /// [`Self::with`], with interrupts of this CPU off. For a lock that a
    /// program in an interrupt also takes, such as one in a perf event.
    ///
    /// # Errors
    ///
    /// As [`Self::with`].
    #[inline(always)]
    pub fn with_irqs_off<R>(self, section: impl FnOnce() -> R) -> Result<R, i64> {
        let mut state = 0u64;
        let state = &raw mut state;

        // SAFETY: As above, and the word of stack is for this pair alone.
        status(unsafe { bpf_res_spin_lock_irqsave(self.as_ptr().cast(), state) }.into())?;
        let result = section();

        // SAFETY: The lock was taken above with the same state.
        unsafe { bpf_res_spin_unlock_irqrestore(self.as_ptr().cast(), state) };
        Ok(result)
    }
}

/// Keep interrupts of this CPU off during a closure, which cannot sleep.
/// Needs Linux 6.14.
#[inline(always)]
pub fn irqs_off<R>(section: impl FnOnce() -> R) -> R {
    let mut state = 0u64;
    let state = &raw mut state;

    // SAFETY: The word of stack is for this pair alone, and the calls are
    // around code that cannot unwind.
    unsafe { bpf_local_irq_save(state) };
    let result = section();

    // SAFETY: The state is the one from above.
    unsafe { bpf_local_irq_restore(state) };
    result
}

/// Keep the program on the CPU without a pause during a closure, which cannot
/// sleep. Needs Linux 6.10.
#[inline(always)]
pub fn no_preempt<R>(section: impl FnOnce() -> R) -> R {
    // SAFETY: The calls are a pair around code that cannot unwind.
    unsafe { bpf_preempt_disable() };
    let result = section();

    // SAFETY: The section was started above.
    unsafe { bpf_preempt_enable() };
    result
}

/// Copy a whole value under its [`SpinLock`] (`BPF_F_LOCK`).
const LOCK: u64 = 4;

/// # Safety
///
/// The key has the type of the map's keys.
#[inline(always)]
unsafe fn replace<M, K: Plain, V: Plain>(
    entries: &'static M,
    key: &K,
    value: &V,
) -> Result<(), i64> {
    const {
        assert!(
            V::FIELDS.has(FieldKind::SpinLock),
            "only a value with a `SpinLock` can be updated under its lock"
        );
    }

    // SAFETY: The helper reads one key and one value, whose bytes are all
    // initialized.
    status(unsafe { raw::map_update_elem(map(entries), input(key), input(value), LOCK) })
}

macro_rules! locked {
    ($($name:ident: $timer:literal;)*) => {$(
        impl<K: Plain, V: Plain> $name<K, V> {
            /// Replace a value while holding its [`SpinLock`], so that nobody
            /// who takes the lock sees a mixture. A new key gets the value too.
            ///
            #[doc = $timer]
            /// To change single members use [`Slot::parts`].
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error.
            #[inline(always)]
            pub fn update_locked(&'static self, key: &K, value: &V) -> Result<(), i64> {
                // SAFETY: The key and the value are those of the map.
                unsafe { replace(self, key, value) }
            }
        }
    )*};
}

locked! {
    HashMap: "A timer in the value keeps running, unlike with `update`.";
    ResizableHashMap: "This stops a timer in the value, as `update` does.";
}

impl<V: Plain> Array<V> {
    /// Replace a value while holding its [`SpinLock`], so that nobody who
    /// takes the lock sees a mixture.
    ///
    /// This stops a timer in the value, as [`Self::set`] does. To change
    /// single members use [`Slot::parts`].
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error.
    #[inline(always)]
    pub fn set_locked(&'static self, index: u32, value: &V) -> Result<(), i64> {
        // SAFETY: The index and the value are those of the map.
        unsafe { replace(self, &index, value) }
    }
}
