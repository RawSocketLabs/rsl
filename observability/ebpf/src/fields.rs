//! Parts of a map value that belong to Linux: timers, queued work and locks.
//!
//! Put one into a struct and use the struct as the value of a map. The host
//! can use the same struct, and reads zeros in the place of each such part.
//!
//! ```
//! use rsl_ebpf::{Plain, SpinLock, Timer};
//!
//! #[derive(Clone, Copy, Default, Plain)]
//! #[repr(C)]
//! struct Session {
//!     idle: Timer,
//!     packets: u64,
//!     bytes: u32,
//!     lock: SpinLock,
//! }
//! ```
//!
//! A value of these types is only a placeholder that a program can copy. The
//! real one is in the map, and `Slot::parts` of the producer finds it there.

use core::fmt;
use core::marker::PhantomData;

use crate::Plain;

/// What Linux keeps in a part of a map value.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u32)]
pub enum FieldKind {
    /// [`SpinLock`].
    SpinLock = 1,

    /// [`ResilientLock`].
    ResilientLock = 2,

    /// [`Timer`].
    Timer = 3,

    /// [`Work`].
    Work = 4,

    /// [`TaskWork`].
    TaskWork = 5,
}

impl FieldKind {
    /// Every kind.
    #[cfg(feature = "elf")]
    pub(crate) const ALL: [Self; 5] = [
        Self::SpinLock,
        Self::ResilientLock,
        Self::Timer,
        Self::Work,
        Self::TaskWork,
    ];

    /// The C structure by whose name Linux finds the part.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SpinLock => "bpf_spin_lock",
            Self::ResilientLock => "bpf_res_spin_lock",
            Self::Timer => "bpf_timer",
            Self::Work => "bpf_wq",
            Self::TaskWork => "bpf_task_work",
        }
    }

    /// Bytes of that structure.
    #[must_use]
    pub const fn size(self) -> u32 {
        match self {
            Self::SpinLock | Self::ResilientLock => 4,
            Self::TaskWork => 8,
            Self::Timer | Self::Work => 16,
        }
    }

    /// Whether Linux accepts the part in the values of this kind of map.
    const fn fits(self, map: u32) -> bool {
        match self {
            // Hash, array, storage of the four kinds of owner, and the older
            // storage of a cgroup.
            Self::SpinLock | Self::ResilientLock => {
                matches!(map, 1 | 2 | 19 | 24 | 28 | 29 | 32 | 35)
            }

            // Hash with and without removal of old keys, and array.
            Self::Timer | Self::Work | Self::TaskWork => matches!(map, 1 | 2 | 9 | 35),
        }
    }
}

/// One part of a map value that belongs to Linux.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Field {
    /// Bytes from the start of the value.
    pub offset: u32,

    /// What it is.
    pub kind: FieldKind,
}

/// Linux finds at most this many in one value.
const MAX: usize = 11;

/// All parts of a map value that belong to Linux, in the order of their
/// offsets.
#[derive(Clone, Copy)]
pub struct Fields {
    /// The first `len` are in use, and the others are all the same.
    items: [Field; MAX],

    /// Number of parts.
    len: usize,
}

impl Fields {
    /// A value that is only data.
    pub const NONE: Self = Self {
        items: [Field {
            offset: 0,
            kind: FieldKind::SpinLock,
        }; MAX],
        len: 0,
    };

    /// A value that is itself one such part.
    const fn one(kind: FieldKind) -> Self {
        Self::NONE.push(Field { offset: 0, kind })
    }

    const fn push(mut self, field: Field) -> Self {
        assert!(self.len < MAX, "Linux allows 11 special fields in a value");
        assert!(
            field.offset % if field.kind.size() < 8 { 4 } else { 8 } == 0,
            "a timer, a lock or work is not aligned"
        );
        let mut i = 0;
        while i < self.len {
            let other = self.items[i];
            assert!(
                other.kind as u32 != field.kind as u32,
                "Linux allows one timer, one work of each kind and one lock in a value"
            );
            assert!(
                other.kind as u32 + field.kind as u32 != 3,
                "Linux allows only one kind of lock in a value"
            );
            assert!(
                other.offset + other.kind.size() <= field.offset,
                "special fields overlap or are not in order"
            );
            i += 1;
        }
        self.items[self.len] = field;
        self.len += 1;
        self
    }

    /// Add those of a member at this offset, for `#[derive(Plain)]`.
    ///
    /// # Panics
    ///
    /// Refuses what Linux refuses, such as two timers in one value.
    #[doc(hidden)]
    #[must_use]
    pub const fn with(mut self, offset: usize, member: Self) -> Self {
        assert!(offset <= u32::MAX as usize);
        let mut i = 0;
        while i < member.len {
            let mut field = member.items[i];
            #[allow(clippy::cast_possible_truncation, reason = "checked above")]
            {
                field.offset += offset as u32;
            }
            self = self.push(field);
            i += 1;
        }
        self
    }

    /// The parts, in the order of their offsets.
    #[must_use]
    pub const fn as_slice(&self) -> &[Field] {
        self.items.split_at(self.len).0
    }

    /// Whether the value is only data.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether the value has a part of this kind.
    #[must_use]
    pub const fn has(&self, kind: FieldKind) -> bool {
        let mut i = 0;
        while i < self.len {
            if self.items[i].kind as u32 == kind as u32 {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Whether Linux accepts all parts in the values of this kind of map.
    pub(crate) const fn fit(&self, map: u32) -> bool {
        let mut i = 0;
        while i < self.len {
            if !self.items[i].kind.fits(map) {
                return false;
            }
            i += 1;
        }
        true
    }

    /// Words of [`Self::record`].
    pub(crate) const fn words(&self) -> usize {
        1 + 2 * self.len
    }

    /// The form in the object: a mark, then offset and kind of each part.
    pub(crate) const fn record<const N: usize>(&self) -> [u32; N] {
        assert!(N == self.words());
        let mut words = [MARK; N];
        let mut i = 0;
        while i < self.len {
            words[1 + 2 * i] = self.items[i].offset;
            words[2 + 2 * i] = self.items[i].kind as u32;
            i += 1;
        }
        words
    }

    /// Read a record of an object, which anyone can have written.
    #[cfg(feature = "elf")]
    pub(crate) fn parse(words: &[u32], width: u32) -> Option<Self> {
        let (&MARK, pairs) = words.split_first()? else {
            return None;
        };
        if pairs.len() % 2 != 0 || pairs.len() / 2 > MAX {
            return None;
        }
        let fields = pairs.chunks_exact(2).map(|pair| {
            let mut kinds = FieldKind::ALL.into_iter();
            Some(Field {
                offset: pair[0],
                kind: kinds.find(|&kind| kind as u32 == pair[1])?,
            })
        });
        let fields = Self::collect(fields.collect::<Option<alloc::vec::Vec<_>>>()?)?;
        let fits = |field: &Field| field.offset + field.kind.size() <= width;
        fields.as_slice().iter().all(fits).then_some(fields)
    }

    /// Check parts of which nothing is known yet.
    #[cfg(feature = "elf")]
    pub(crate) fn collect(parts: impl IntoIterator<Item = Field>) -> Option<Self> {
        let mut fields = Self::NONE;
        let mut end = 0;
        for field in parts {
            if field.offset < end || fields.has(field.kind) || fields.len == MAX {
                return None;
            }
            end = field.offset.checked_add(field.kind.size())?;
            fields.items[fields.len] = field;
            fields.len += 1;
        }
        Some(fields)
    }
}

/// Section with a record for each map, and the prefix of the symbols in it.
#[cfg(feature = "elf")]
pub(crate) const SECTION: &str = "maps.fields";
#[cfg(feature = "elf")]
pub(crate) const PREFIX: &str = "__rsl_fields_";

/// First word of a record, version one.
const MARK: u32 = 0x4c53_4601;

impl PartialEq for Fields {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for Fields {}

impl Default for Fields {
    fn default() -> Self {
        Self::NONE
    }
}

impl fmt::Debug for Fields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}

mod sealed {
    pub trait Sealed {}
}

/// The clock that a [`Timer`] follows.
pub trait Clock: sealed::Sealed + Copy + 'static {
    /// Linux number of the clock.
    #[doc(hidden)]
    const ID: u64;
}

macro_rules! clocks {
    ($($(#[$doc:meta])* $name:ident = $id:literal;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug)]
        pub enum $name {}

        impl sealed::Sealed for $name {}

        impl Clock for $name {
            const ID: u64 = $id;
        }
    )*};
}

clocks! {
    /// Time since the machine started, without the time it slept. The
    /// producer reads it with `monotonic_ns`.
    Monotonic = 1;

    /// Time since the machine started, with the time it slept. The producer
    /// reads it with `boot_ns`.
    Boottime = 7;

    /// Time since 1970, which jumps when someone sets the clock.
    Realtime = 0;
}

/// Calls a function of the program at a later time. Needs Linux 5.15.
///
/// It stops without a call when its entry is deleted or replaced, and when
/// nothing outside of the kernel holds the map any more. A program that stays
/// attached after its loader has ended therefore needs the map pinned.
///
/// Kprobes, tracepoints, raw tracepoints and perf event programs cannot use a
/// map that has one before Linux 6.8. A kernel with `PREEMPT_RT` has none.
#[repr(transparent)]
pub struct Timer<C = Monotonic>(
    #[allow(dead_code, reason = "only Linux reads it, at its place in a map")] [u64; 2],
    PhantomData<C>,
);

/// Calls a function of the program soon, in a kernel thread where it can
/// sleep. Needs Linux 6.10.
///
/// It ends with its entry and its map, as a [`Timer`] does.
#[derive(Clone, Copy, Debug, Default)]
#[repr(transparent)]
pub struct Work([u64; 2]);

/// Calls a function of the program in the context of a thread, before that
/// thread continues in user space. The function can sleep, so it can read
/// memory of the thread that is not present. Needs Linux 6.18.
///
/// It ends with its entry and its map, as a [`Timer`] does.
#[derive(Clone, Copy, Debug, Default)]
#[repr(transparent)]
pub struct TaskWork(u64);

/// Lets one CPU at a time change the value around it. Needs Linux 5.1.
///
/// While a program holds it, it can call no helper and take no second lock.
/// Kprobes, tracepoints, raw tracepoints, perf event programs and socket
/// filters cannot use a map that has one. [`ResilientLock`] is the one for
/// all of these except socket filters.
#[derive(Clone, Copy, Debug, Default)]
#[repr(transparent)]
pub struct SpinLock(u32);

/// A [`SpinLock`] for all programs but socket filters, of which one can hold
/// several. Linux reports a deadlock or a long wait as an error. Needs Linux 6.15.
#[derive(Clone, Copy, Debug, Default)]
#[repr(transparent)]
pub struct ResilientLock(u32);

impl<C> Timer<C> {
    /// A place for a timer.
    #[must_use]
    pub const fn new() -> Self {
        Self([0; 2], PhantomData)
    }
}

impl<C> Clone for Timer<C> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<C> Copy for Timer<C> {}

impl<C> Default for Timer<C> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<C> fmt::Debug for Timer<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Timer")
    }
}

// SAFETY: The type is two integers and a marker without size.
unsafe impl<C: Clock> Plain for Timer<C> {
    const FIELDS: Fields = Fields::one(FieldKind::Timer);
}

macro_rules! places {
    ($($name:ident: $what:literal, $empty:expr;)*) => {$(
        impl $name {
            #[doc = concat!("A place for ", $what, ".")]
            #[must_use]
            pub const fn new() -> Self {
                Self($empty)
            }
        }

        // SAFETY: The type is a transparent wrapper around integers.
        unsafe impl Plain for $name {
            const FIELDS: Fields = Fields::one(FieldKind::$name);
        }

        const _: () = assert!(size_of::<$name>() == FieldKind::$name.size() as usize);
    )*};
}

places! {
    Work: "work", [0; 2];
    TaskWork: "work", 0;
    SpinLock: "a lock", 0;
    ResilientLock: "a lock", 0;
}

const _: () = assert!(size_of::<Timer>() == FieldKind::Timer.size() as usize);

#[cfg(test)]
mod tests {
    extern crate self as rsl_ebpf;
    extern crate std;

    use std::panic::catch_unwind;

    use super::*;

    #[derive(Clone, Copy, Plain)]
    #[repr(C)]
    struct Inner {
        count: u32,
        lock: SpinLock,
    }

    #[derive(Clone, Copy, Plain)]
    #[repr(C)]
    struct Outer {
        before: [u64; 3],
        timer: Timer<Boottime>,
        inner: Inner,
    }

    fn list(fields: &Fields) -> std::vec::Vec<(u32, FieldKind)> {
        fields
            .as_slice()
            .iter()
            .map(|f| (f.offset, f.kind))
            .collect()
    }

    #[test]
    fn a_derived_value_knows_where_its_fields_are() {
        let fields = Outer::FIELDS;
        assert_eq!(
            list(&fields),
            [(24, FieldKind::Timer), (44, FieldKind::SpinLock)]
        );
        assert!(<[u64; 4]>::FIELDS.is_empty());
        assert!(fields.has(FieldKind::Timer) && !fields.has(FieldKind::Work));
    }

    #[test]
    fn a_value_has_only_what_linux_accepts() {
        let timer = Timer::<Monotonic>::FIELDS;
        for (first, second, offset) in [
            (timer, timer, 16),
            (SpinLock::FIELDS, ResilientLock::FIELDS, 8),
            (timer, SpinLock::FIELDS, 8),
            (timer, Work::FIELDS, 20),
        ] {
            assert!(catch_unwind(|| first.with(offset, second)).is_err());
        }
        assert!(timer.fit(1) && timer.fit(9) && !timer.fit(5) && !timer.fit(29));
        let both = Outer::FIELDS;
        assert!(both.fit(1) && !both.fit(9) && !both.fit(29));
        assert!(SpinLock::FIELDS.fit(29));
    }

    #[cfg(feature = "elf")]
    #[test]
    fn a_record_survives_and_damage_is_refused() {
        let fields = Outer::FIELDS;
        let words = fields.record::<5>();
        assert_eq!(Fields::parse(&words, 48), Some(fields));
        assert_eq!(Fields::parse(&[MARK], 0), Some(Fields::NONE));
        assert_eq!(Fields::parse(&words, 47), None, "beyond the value");
        for cut in [0, 2, 4] {
            assert_eq!(Fields::parse(&words[..cut], 48), None);
        }
        for bad in [
            [MARK ^ 1, 24, 3, 44, 1],
            [MARK, 24, 3, 44, 9],
            [MARK, 24, 3, 32, 1],
            [MARK, 0, 3, 24, 3],
            [MARK, 0, 3, u32::MAX, 1],
        ] {
            assert_eq!(Fields::parse(&bad, 48), None, "{bad:?}");
        }
    }
}
