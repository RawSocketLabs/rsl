//! Queues, filters and tables of programs and cgroups.

use super::access::{input, map};
use super::{BloomFilter, Cgroups, ProgramTable, Queue, Stack};
use crate::Plain;
use crate::producer::context::{Context, SkBuff};
use crate::producer::helpers::{fill, status};
use crate::producer::raw;

/// Make room by removing the oldest value (`BPF_EXIST`).
const REPLACE: u64 = 2;

/// Answer of the helpers for a map without a value (`-ENOENT`).
const EMPTY: i64 = -2;

/// Tell a map without a value from a failure.
#[inline(always)]
fn present<T>(result: Result<T, i64>) -> Result<Option<T>, i64> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(EMPTY) => Ok(None),
        Err(error) => Err(error),
    }
}

macro_rules! lines {
    ($($name:ident, $first:literal, $lost:literal;)*) => {$(
        impl<T: Plain> $name<T> {
            /// Add a value.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, `-E2BIG` if there is
            /// no room.
            #[inline(always)]
            pub fn push(&'static self, value: &T) -> Result<(), i64> {
                // SAFETY: The helper reads one value of the declared size.
                status(unsafe { raw::map_push_elem(map(self), input(value), 0) })
            }

            #[doc = concat!("Add a value. If there is no room, ", $lost, " is lost.")]
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error.
            #[inline(always)]
            pub fn push_replacing(&'static self, value: &T) -> Result<(), i64> {
                // SAFETY: The helper reads one value of the declared size.
                status(unsafe { raw::map_push_elem(map(self), input(value), REPLACE) })
            }

            #[doc = concat!("Remove ", $first, ". `None` if there is no value.")]
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, `-EBUSY` if the
            /// program interrupted another user of the map on this CPU.
            #[inline(always)]
            pub fn pop(&'static self) -> Result<Option<T>, i64> {
                // SAFETY: The helper writes one value of the declared size or
                // fails.
                present(unsafe { fill(|to, _| raw::map_pop_elem(map(self), to)) })
            }

            #[doc = concat!("Copy ", $first, " and leave it. `None` if there is no value.")]
            ///
            /// # Errors
            ///
            /// As for [`Self::pop`].
            #[inline(always)]
            pub fn peek(&'static self) -> Result<Option<T>, i64> {
                // SAFETY: As for `pop`.
                present(unsafe { fill(|to, _| raw::map_peek_elem(map(self), to)) })
            }
        }
    )*};
}

lines! {
    Queue, "the oldest value", "the oldest value";
    Stack, "the newest value", "the oldest value";
}

impl<T: Plain> BloomFilter<T> {
    /// Add a value to the set.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error.
    #[inline(always)]
    pub fn insert(&'static self, value: &T) -> Result<(), i64> {
        // SAFETY: The helper reads one value of the declared size.
        status(unsafe { raw::map_push_elem(map(self), input(value), 0) })
    }

    /// Was this value added? `false` is certain. `true` is wrong for a small
    /// share of the values that were not added.
    #[inline(always)]
    #[must_use]
    pub fn contains(&'static self, value: &T) -> bool {
        // SAFETY: For this kind of map the helper only reads the value.
        unsafe { raw::map_peek_elem(map(self), input(value)) == 0 }
    }
}

impl ProgramTable {
    /// Continue with the program at this index and do not come back. The
    /// next program gets the same context and an empty stack.
    ///
    /// It returns only if there is no program at the index, or after 33 such
    /// steps in a row.
    ///
    /// # Safety
    ///
    /// Call it from the entry function, or from functions with
    /// `#[inline(always)]`. In a function of its own, Linux ends only that
    /// function after the next program, and its caller goes on with a result
    /// that nobody set. This is fine only if the function returns nothing or
    /// a type like `u64` for which every value is valid.
    ///
    /// ```ignore
    /// // SAFETY: This is the entry function.
    /// unsafe { NEXT.jump(&ctx, 0) };
    /// ```
    #[inline(always)]
    pub unsafe fn jump<Kind>(&'static self, context: &Context<'_, Kind>, index: u32) {
        // SAFETY: The helper takes the live context, and Linux lets the host
        // store only programs that accept the same context. The caller
        // answers for a return into another function.
        unsafe { raw::tail_call(context.handle(), map(self), index) };
    }
}

/// Tell the answers of the helpers for cgroups apart.
#[inline(always)]
const fn answer(code: i64) -> Result<bool, i64> {
    if code < 0 { Err(code) } else { Ok(code == 1) }
}

impl Cgroups {
    /// Is the current thread in this cgroup or below it?
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, for example for an empty
    /// place.
    #[inline(always)]
    pub fn contains_current(&'static self, index: u32) -> Result<bool, i64> {
        // SAFETY: The helper takes a number and checks it.
        answer(unsafe { raw::current_task_under_cgroup(map(self), index) })
    }

    /// Does the packet belong to a socket in this cgroup or below it? Only
    /// for traffic control and route programs, and useful for packets that
    /// leave.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, for example for an empty
    /// place or a packet without a socket.
    #[inline(always)]
    pub fn contains(&'static self, packet: &SkBuff<'_>, index: u32) -> Result<bool, i64> {
        // SAFETY: The helper takes the live context and a number it checks.
        answer(unsafe { raw::skb_under_cgroup(packet.handle(), map(self), index) })
    }
}
