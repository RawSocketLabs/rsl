//! Values in hash maps and arrays: copy them, change them in place, walk
//! over all of them.

use core::ffi::c_void;
use core::ops::ControlFlow;
use core::ptr::{NonNull, null_mut};

use super::{
    Array, ArrayOfMaps, Counters, HashMap, HashOfMaps, InnerMap, LruHashMap, LruPerCpuHashMap,
    PerCpuArray, PerCpuHashMap, PrefixMap, ResizableHashMap,
};
use crate::Plain;
use crate::maps::{Prefix, Update};
use crate::producer::helpers::status;
use crate::producer::raw;
use crate::{Integer, Word};

/// Address of a map for a helper.
#[inline(always)]
pub(in crate::producer) const fn map<T>(map: &'static T) -> *mut c_void {
    (&raw const *map).cast_mut().cast()
}

/// Address of a value that a helper reads, for one it declares without
/// `const`.
#[inline(always)]
pub(in crate::producer) const fn input<T: Plain>(value: &T) -> *mut c_void {
    (&raw const *value).cast_mut().cast()
}

/// The place of a value inside a map, or in memory of the kernel that the
/// program may change. It is valid until the program ends.
///
/// Other CPUs and the host can use a place in a map at any time. If another
/// program deletes the key meanwhile, Linux can give the place to another
/// key, so keep a slot only for a short while.
///
/// An iterator over the elements of a map takes `Option<Slot<V>>` as the
/// argument for a value: see [`Argument`](crate::producer::Argument).
///
/// ```ignore
/// if let Some(bytes) = BYTES.slot(&pid) {
///     bytes.add(len);
/// }
/// ```
#[repr(transparent)]
pub struct Slot<V>(NonNull<V>);

impl<V> Clone for Slot<V> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<V> Copy for Slot<V> {}

impl<V: Plain> Slot<V> {
    /// A result of a lookup, unless it is null.
    ///
    /// # Safety
    ///
    /// The pointer must be null, or refer to a `V` in a map for the rest of
    /// this run, or be one whose every access the verifier checks.
    #[inline(always)]
    pub(in crate::producer) unsafe fn new(pointer: *mut c_void) -> Option<Self> {
        NonNull::new(pointer.cast()).map(Self)
    }

    /// A result that is never null.
    ///
    /// # Safety
    ///
    /// The pointer must refer to a `V` for the rest of this run, in a map or
    /// in memory that the kernel lets the program change.
    #[inline(always)]
    pub(in crate::producer) unsafe fn known(pointer: *mut c_void) -> Self {
        // SAFETY: The caller promises a valid pointer.
        Self(unsafe { NonNull::new_unchecked(pointer.cast()) })
    }

    /// The place behind a pointer that something else owns.
    #[inline(always)]
    pub(in crate::producer) const fn shared(pointer: &NonNull<V>) -> &Self {
        // SAFETY: The slot is a transparent wrapper around the pointer.
        unsafe { &*(&raw const *pointer).cast::<Self>() }
    }

    /// The address for direct access.
    #[inline(always)]
    #[must_use]
    pub const fn as_ptr(self) -> *mut V {
        self.0.as_ptr()
    }

    /// The place of each member of a struct. The result has the same members,
    /// and each one is a [`Slot`]. This is the only way to a timer, work or a
    /// lock in a map.
    ///
    /// ```ignore
    /// let session = SESSIONS.slot(&id)?.parts();
    /// session.packets.add(1);
    /// session.idle.start(5_000_000_000)?;
    /// ```
    ///
    /// Every struct with `#[derive(Plain)]` has it, unless it is `packed`.
    #[inline(always)]
    #[must_use]
    pub fn parts(self) -> V::Parts
    where
        V: Split,
    {
        V::split(self)
    }

    /// The place of a member.
    ///
    /// # Safety
    ///
    /// V has a member of type M at this offset, which is aligned for it.
    #[doc(hidden)]
    #[inline(always)]
    #[must_use]
    pub const unsafe fn member<M: Plain>(self, offset: usize) -> Slot<M> {
        // SAFETY: The caller promises a place inside of the value.
        Slot(unsafe { self.0.cast::<u8>().add(offset).cast() })
    }

    /// Copy the value.
    ///
    /// # Safety
    ///
    /// Nothing else may change the value during the copy. For an integer use
    /// [`Self::get`].
    #[inline(always)]
    #[must_use]
    pub unsafe fn read(self) -> V {
        const { data::<V>() };

        // SAFETY: The slot refers to a V, and the caller excludes changes.
        unsafe { self.as_ptr().read_volatile() }
    }

    /// Replace the value in place.
    ///
    /// # Safety
    ///
    /// Nothing else may use the value during the copy. For an integer use
    /// [`Self::set`].
    #[inline(always)]
    pub unsafe fn write(self, value: V) {
        const { data::<V>() };

        // SAFETY: The slot refers to a V, and the caller excludes others.
        unsafe { self.as_ptr().write_volatile(value) }
    }
}

/// Refuse to copy a value with a part that belongs to Linux.
pub(in crate::producer) const fn data<V: Plain>() {
    assert!(
        V::FIELDS.is_empty(),
        "a program cannot copy a timer, lock, list or pointer in a value: use `slot(…).parts()`"
    );
}

/// A struct whose members have places of their own. `#[derive(Plain)]`
/// implements it for [`Slot::parts`].
pub trait Split: Plain {
    /// The same members, each one a [`Slot`].
    type Parts: Copy;

    #[doc(hidden)]
    fn split(slot: Slot<Self>) -> Self::Parts;

    /// ID of the type in the information that Linux has about the program.
    #[doc(hidden)]
    fn id() -> u64;
}

impl<V: Plain, const N: usize> Slot<[V; N]> {
    /// The place of an element. The verifier refuses an index that is not a
    /// constant for a part that belongs to Linux.
    #[inline(always)]
    #[must_use]
    pub fn at(self, index: usize) -> Option<Slot<V>> {
        if index < N {
            // SAFETY: The element is inside of the array.
            Some(unsafe { self.member(index * size_of::<V>()) })
        } else {
            None
        }
    }
}

impl<V: Word> Slot<V> {
    /// Copy the integer.
    #[inline(always)]
    #[must_use]
    pub fn get(self) -> V {
        // SAFETY: The load is one aligned access to an integer. Whatever a
        // concurrent writer leaves there is still a valid one.
        unsafe { self.as_ptr().read_volatile() }
    }

    /// Store an integer. This can undo a change that another CPU makes
    /// between your [`Self::get`] and this.
    #[inline(always)]
    pub fn set(self, value: V) {
        // SAFETY: The store is one aligned access, and every value is valid
        // for whoever reads it.
        unsafe { self.as_ptr().write_volatile(value) }
    }

    /// Store a value and return the one before, in one step that no other CPU
    /// can interrupt. Needs Linux 5.12.
    ///
    /// Whoever reads the new value with this function or with
    /// [`Self::compare_exchange`] also sees everything that this program
    /// wrote before.
    #[inline(always)]
    #[must_use = "use `set` if the value before does not matter"]
    pub fn swap(self, value: V) -> V {
        // SAFETY: The slot refers to an aligned value.
        unsafe { V::swap(self.as_ptr(), value) }
    }

    /// Store a value if the place still has the expected one, in one step.
    /// Needs Linux 5.12.
    ///
    /// ```ignore
    /// // Put a node in front of a list in an arena.
    /// let before = root.first.get();
    /// place.next.set(before);
    /// root.first.compare_exchange(before, node).is_ok()
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the value that is there instead. The place keeps it.
    #[inline(always)]
    pub fn compare_exchange(self, expected: V, value: V) -> Result<V, V> {
        // SAFETY: As for `swap`.
        let before = unsafe { V::exchange(self.as_ptr(), expected, value) };
        if before == expected {
            Ok(before)
        } else {
            Err(before)
        }
    }
}

impl<V: Integer> Slot<V> {
    /// Add in one step that no other CPU can interrupt. The result wraps
    /// around.
    #[inline(always)]
    pub fn add(self, amount: V) {
        // SAFETY: The slot refers to an integer in a map.
        unsafe { V::add(self.as_ptr(), amount) }
    }

    /// [`Self::add`] that returns the value before, for example to give out
    /// numbers. Needs Linux 5.12.
    #[inline(always)]
    #[must_use = "use `add` if the value before does not matter"]
    pub fn fetch_add(self, amount: V) -> V {
        // SAFETY: As for `add`.
        unsafe { V::fetch_add(self.as_ptr(), amount) }
    }
}

/// Look up the place for a key.
///
/// # Safety
///
/// The map must have keys of type K and values of type V.
#[inline(always)]
unsafe fn find<K: Plain, V: Plain>(map: *mut c_void, key: &K) -> Option<Slot<V>> {
    // SAFETY: The caller states the types. The verifier checks the map and
    // the length of the key, and tracks the nullable result.
    unsafe { Slot::new(raw::map_lookup_elem(map, input(key))) }
}

/// Run a closure for each entry until it breaks.
///
/// # Safety
///
/// The map must have keys of type K and values of type V.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
#[inline(always)]
unsafe fn walk<K, V, F>(map: *mut c_void, mut step: F) -> Result<u32, i64>
where
    K: Plain,
    V: Plain,
    F: FnMut(K, Slot<V>) -> ControlFlow<()>,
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
    let count = unsafe { raw::for_each_map_elem(map, visit::<K, V, F> as *mut _, state, 0) };
    if count < 0 {
        Err(count)
    } else {
        Ok(count as u32)
    }
}

/// Run a closure of [`walk`] once. Linux stops after a nonzero result.
extern "C" fn visit<K, V, F>(
    _: *mut c_void,
    key: *const K,
    value: *mut c_void,
    state: *mut F,
) -> u64
where
    K: Plain,
    V: Plain,
    F: FnMut(K, Slot<V>) -> ControlFlow<()>,
{
    let state = if size_of::<F>() == 0 {
        NonNull::dangling().as_ptr()
    } else {
        state
    };

    // SAFETY: Only `walk` passes this function on, with its own closure, and
    // nothing else uses the closure during the call. The helper passes the
    // entry's key and value, whose types the caller of `walk` stated.
    let (step, key, slot) = unsafe { (&mut *state, key.read_volatile(), Slot::new(value)) };
    slot.map_or(0, |slot| u64::from(step(key, slot).is_break()))
}

macro_rules! keyed {
    (($($generic:tt)*) $name:ty, $key:ty, $missing:literal) => {
        impl<$($generic)* V: Word> $name {
            #[doc = concat!("Copy an integer value, returning `None` for ", $missing, ".")]
            ///
            /// The value is current when read. Another CPU can replace it, or delete
            /// the key and reuse its slot for a different key, before you act on it.
            /// Linux does not promise that its own copy into the map is atomic, so a
            /// read during a write can also mix bytes of the old and new value.
            /// Use a key that only this program writes, such as the current thread.
            /// For a struct value see [`Self::lookup`].
            #[inline(always)]
            #[must_use]
            pub fn get(&'static self, key: &$key) -> Option<V> {
                self.slot(key).map(Slot::get)
            }
        }

        impl<$($generic)* V: Plain> $name {
            #[doc = concat!("Copy a value of any size, returning `None` for ", $missing, ".")]
            /// No reference into kernel memory escapes the operation.
            ///
            /// # Safety
            ///
            /// For the duration of the copy exclude all concurrent mutation,
            /// replacement or deletion of this key, including by nested hooks or
            /// userspace. Volatile access does not synchronize writers.
            #[inline(always)]
            #[must_use]
            pub unsafe fn lookup(&'static self, key: &$key) -> Option<V> {
                const { data::<V>() };

                // SAFETY: The caller excludes concurrent changes.
                self.slot(key).map(|slot| unsafe { slot.read() })
            }

            #[doc = concat!("Find the place of a value, to change it there. `None` for ", $missing, ".")]
            #[inline(always)]
            #[must_use]
            pub fn slot(&'static self, key: &$key) -> Option<Slot<V>> {
                // SAFETY: The declaration of this map has these types.
                unsafe { find(map(self), key) }
            }

            /// Store a value. [`Update::Any`] inserts or replaces it. The other
            /// modes require the key to be absent or present.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, including a full map.
            #[inline(always)]
            pub fn update(&'static self, key: &$key, value: &V, mode: Update) -> Result<(), i64> {
                // SAFETY: The helper synchronously reads one key and one value, whose
                // bytes are all initialized. The kernel validates the update mode.
                status(unsafe {
                    raw::map_update_elem(map(self), input(key), input(value), mode as u64)
                })
            }

            /// Remove a key.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, including a missing key.
            #[inline(always)]
            pub fn delete(&'static self, key: &$key) -> Result<(), i64> {
                // SAFETY: The helper reads exactly one key from the caller.
                status(unsafe { raw::map_delete_elem(map(self), input(key)) })
            }
        }
    };
}

keyed!((K: Plain,) HashMap<K, V>, K, "a missing key");
keyed!((K: Plain,) LruHashMap<K, V>, K, "a missing key");
keyed!((K: Plain,) ResizableHashMap<K, V>, K, "a missing key");
keyed!((K: Plain,) PerCpuHashMap<K, V>, K, "a missing key");
keyed!((K: Plain,) LruPerCpuHashMap<K, V>, K, "a missing key");
keyed!((const N: usize,) PrefixMap<N, V>, Prefix<N>, "an address without a matching prefix");

macro_rules! indexed {
    ($($name:ident)*) => {$(
        impl<V: Word> $name<V> {
            /// Copy an integer, returning `None` for an index out of range.
            /// For a struct value see [`Self::lookup`].
            #[inline(always)]
            #[must_use]
            pub fn get(&'static self, index: u32) -> Option<V> {
                self.slot(index).map(Slot::get)
            }
        }

        impl<V: Plain> $name<V> {
            /// Copy a value of any size, returning `None` for an index out of
            /// range.
            ///
            /// # Safety
            ///
            /// Nothing else may change the value during the copy.
            #[inline(always)]
            #[must_use]
            pub unsafe fn lookup(&'static self, index: u32) -> Option<V> {
                const { data::<V>() };

                // SAFETY: The caller excludes concurrent changes.
                self.slot(index).map(|slot| unsafe { slot.read() })
            }

            /// Find the place of a value, to change it there. `None` for an
            /// index out of range.
            #[inline(always)]
            #[must_use]
            pub fn slot(&'static self, index: u32) -> Option<Slot<V>> {
                // SAFETY: The declaration of this map has these types.
                unsafe { find(map(self), &index) }
            }

            /// Replace a value of any size.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error for an index out of
            /// range.
            #[inline(always)]
            pub fn set(&'static self, index: u32, value: &V) -> Result<(), i64> {
                // SAFETY: The helper synchronously reads the index and the
                // value, whose bytes are all initialized.
                status(unsafe {
                    raw::map_update_elem(map(self), input(&index), input(value), 0)
                })
            }
        }
    )*};
}

indexed!(Array PerCpuArray);

macro_rules! walked {
    ($(($($generic:tt)*) $name:ty, $key:ty;)*) => {$(
        impl<$($generic)* V: Plain> $name {
            /// Run a closure for each entry, in no particular order, until it
            /// breaks. Returns how many entries it saw. On a map with a value
            /// for each CPU it sees those of the current one.
            ///
            /// The closure can delete its own entry. Entries that come or go
            /// meanwhile can be missed or seen twice.
            ///
            /// ```ignore
            /// let old = monotonic_ns() - 1_000_000_000;
            /// STARTED.for_each(|thread, at| {
            ///     if at.get() < old {
            ///         let _ = STARTED.delete(&thread);
            ///     }
            ///     ControlFlow::Continue(())
            /// })?;
            /// ```
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error.
            #[inline(always)]
            pub fn for_each<F>(&'static self, step: F) -> Result<u32, i64>
            where
                F: FnMut($key, Slot<V>) -> ControlFlow<()>,
            {
                // SAFETY: The declaration of this map has these types.
                unsafe { walk(map(self), step) }
            }
        }
    )*};
}

walked! {
    (K: Plain,) HashMap<K, V>, K;
    (K: Plain,) LruHashMap<K, V>, K;
    (K: Plain,) ResizableHashMap<K, V>, K;
    (K: Plain,) PerCpuHashMap<K, V>, K;
    (K: Plain,) LruPerCpuHashMap<K, V>, K;
    () Array<V>, u32;
    () PerCpuArray<V>, u32;
}

macro_rules! remote {
    ($(($($generic:tt)*) $name:ty, $key:ty;)*) => {$(
        impl<$($generic)* V: Plain> $name {
            /// Find the place of the value for another CPU. `None` for a
            /// missing key and for a CPU that this machine cannot have.
            /// Needs Linux 5.19 or later.
            #[inline(always)]
            #[must_use]
            pub fn slot_on(&'static self, cpu: u32, key: &$key) -> Option<Slot<V>> {
                // SAFETY: The declaration of this map has these types. The
                // helper checks the CPU number.
                unsafe { Slot::new(raw::map_lookup_percpu_elem(map(self), input(key), cpu)) }
            }
        }
    )*};
}

remote! {
    (K: Plain,) PerCpuHashMap<K, V>, K;
    (K: Plain,) LruPerCpuHashMap<K, V>, K;
    () PerCpuArray<V>, u32;
}

impl Counters {
    /// Add one to this CPU's slot. A missing index returns false.
    /// This is a wrapping load and store. Use only for non-reentrant
    /// observation as nesting can lose increments.
    #[inline(always)]
    #[must_use]
    pub fn increment(&'static self, index: u32) -> bool {
        // SAFETY: Each value of this map is a u64.
        let Some(slot) = (unsafe { find::<u32, u64>(map(self), &index) }) else {
            return false;
        };

        // BPF execution stays on this CPU and userspace has read-only access.
        slot.set(slot.get().wrapping_add(1));
        true
    }
}

/// Look up a map inside a map.
///
/// # Safety
///
/// The outer map must have keys of type K and maps of type M.
#[inline(always)]
unsafe fn inner<K: Plain, M: InnerMap>(map: *mut c_void, key: &K) -> Option<&'static M> {
    // SAFETY: The caller states the types. A program can use the result only
    // as an address for a helper, and it stays valid for this run.
    //
    // The result does not point to a declaration, so this holds only while no
    // method of an `InnerMap` reads a field through `self`. Keep it that way.
    unsafe { raw::map_lookup_elem(map, input(key)).cast::<M>().as_ref() }
}

impl<M: InnerMap> ArrayOfMaps<M> {
    /// The map at this index, unless it is empty or out of range.
    #[inline(always)]
    #[must_use]
    pub fn get(&'static self, index: u32) -> Option<&'static M> {
        // SAFETY: The declaration of this map has these types.
        unsafe { inner(map(self), &index) }
    }
}

impl<K: Plain, M: InnerMap> HashOfMaps<K, M> {
    /// The map with this key. A program cannot put one in.
    #[inline(always)]
    #[must_use]
    pub fn get(&'static self, key: &K) -> Option<&'static M> {
        // SAFETY: The declaration of this map has these types.
        unsafe { inner(map(self), key) }
    }
}
