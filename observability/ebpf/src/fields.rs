//! Parts of a map value that belong to Linux: timers, queued work and locks.
//! Those for objects of a program and of the kernel are in [`crate::objects`].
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

    /// [`List`](crate::List).
    List = 6,

    /// [`ListNode`](crate::ListNode).
    ListNode = 7,

    /// [`Tree`](crate::Tree).
    Tree = 8,

    /// [`TreeNode`](crate::TreeNode).
    TreeNode = 9,

    /// [`RefCount`](crate::RefCount).
    RefCount = 10,

    /// [`Kept`](crate::Kept), other than of a [`PerCpu`](crate::PerCpu).
    Kept = 11,

    /// [`Kept`](crate::Kept) of a [`PerCpu`](crate::PerCpu).
    KeptPerCpu = 12,

    /// [`Untracked`](crate::Untracked).
    Untracked = 13,

    /// [`UserPage`](crate::UserPage).
    UserPage = 14,

    /// [`RcuCallback`].
    RcuCallback = 15,
}

impl FieldKind {
    /// Every kind.
    #[cfg(feature = "elf")]
    pub(crate) const ALL: [Self; 15] = [
        Self::SpinLock,
        Self::ResilientLock,
        Self::Timer,
        Self::Work,
        Self::TaskWork,
        Self::List,
        Self::ListNode,
        Self::Tree,
        Self::TreeNode,
        Self::RefCount,
        Self::Kept,
        Self::KeptPerCpu,
        Self::Untracked,
        Self::UserPage,
        Self::RcuCallback,
    ];

    /// The C structure by whose name Linux finds the part, or the tag on the
    /// target of a pointer.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SpinLock => "bpf_spin_lock",
            Self::ResilientLock => "bpf_res_spin_lock",
            Self::Timer => "bpf_timer",
            Self::Work => "bpf_wq",
            Self::TaskWork => "bpf_task_work",
            Self::List => "bpf_list_head",
            Self::ListNode => "bpf_list_node",
            Self::Tree => "bpf_rb_root",
            Self::TreeNode => "bpf_rb_node",
            Self::RefCount => "bpf_refcount",
            Self::Kept => "kptr",
            Self::KeptPerCpu => "percpu_kptr",
            Self::Untracked => "kptr_untrusted",
            Self::UserPage => "uptr",
            Self::RcuCallback => "bpf_rcu_head",
        }
    }

    /// Bytes of that structure or pointer.
    #[must_use]
    pub const fn size(self) -> u32 {
        match self {
            Self::SpinLock | Self::ResilientLock | Self::RefCount => 4,
            Self::TaskWork | Self::Kept | Self::KeptPerCpu | Self::Untracked | Self::UserPage => 8,
            Self::Timer | Self::Work | Self::List | Self::Tree => 16,
            Self::ListNode => 24,
            Self::TreeNode => 32,
            Self::RcuCallback => 48,
        }
    }

    /// Whether it is a pointer and not a structure.
    pub(crate) const fn is_pointer(self) -> bool {
        matches!(
            self,
            Self::Kept | Self::KeptPerCpu | Self::Untracked | Self::UserPage
        )
    }

    /// Whether it starts a list or a tree.
    pub(crate) const fn is_root(self) -> bool {
        matches!(self, Self::List | Self::Tree)
    }

    /// Whether a value can have several.
    const fn repeats(self) -> bool {
        self.is_pointer() || self.is_root() || matches!(self, Self::ListNode | Self::TreeNode)
    }

    /// Whether an object of a program can have it.
    #[cfg(any(feature = "elf", target_arch = "bpf", doc))]
    pub(crate) const fn fits_objects(self) -> bool {
        !matches!(
            self,
            Self::Timer | Self::Work | Self::TaskWork | Self::UserPage | Self::RcuCallback
        )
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

            // Those of the above that can have a lock.
            Self::List | Self::Tree => matches!(map, 1 | 2),
            Self::Kept | Self::KeptPerCpu | Self::Untracked => {
                matches!(map, 1 | 2 | 5 | 6 | 9 | 10 | 24 | 28 | 29 | 32 | 35)
            }
            Self::UserPage => map == 29,
            Self::RcuCallback => map == 2,

            // Only objects have these.
            Self::ListNode | Self::TreeNode | Self::RefCount => false,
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

    /// Name of the type that a list, a tree or a pointer is for. Otherwise
    /// [`Name::NONE`].
    pub target: Name,

    /// Offset of the node in the objects of a list or tree, where
    /// [`u32::MAX`] stands for the only node. For a [`UserPage`] the size of
    /// its type. Otherwise zero.
    ///
    /// [`UserPage`]: crate::UserPage
    pub detail: u32,
}

impl Field {
    /// A part that refers to no type.
    pub(crate) const fn new(offset: u32, kind: FieldKind) -> Self {
        Self {
            offset,
            kind,
            target: Name::NONE,
            detail: 0,
        }
    }

    /// Whether its record has a name and a detail.
    const fn has_target(&self) -> bool {
        self.kind.is_pointer() || self.kind.is_root()
    }
}

/// Bytes for a [`Name`].
const NAME: usize = 48;

/// Words of a record for a name.
pub(crate) const NAME_WORDS: usize = NAME / 4;

/// Name of a type for Linux, a C identifier of up to 47 bytes.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub struct Name([u8; NAME]);

impl Name {
    /// No name.
    pub const NONE: Self = Self([0; NAME]);

    /// A type of the kernel by its own name, such as `task_struct`.
    ///
    /// # Panics
    ///
    /// The name must be a C identifier of up to 47 bytes.
    #[must_use]
    pub const fn kernel(name: &str) -> Self {
        let name = name.as_bytes();
        assert!(!name.is_empty() && name.len() < NAME && !name[0].is_ascii_digit());
        let mut bytes = [0; NAME];
        let mut i = 0;
        while i < name.len() {
            assert!(name[i] == b'_' || name[i].is_ascii_alphanumeric());
            bytes[i] = name[i];
            i += 1;
        }
        Self(bytes)
    }

    /// A Rust type, for `#[derive(Plain)]`. `place` is where its source is,
    /// and tells types with the same name apart.
    #[doc(hidden)]
    #[must_use]
    pub const fn rust(name: &str, place: &str) -> Self {
        /// Room in front of an underscore and sixteen digits.
        const READABLE: usize = NAME - 18;

        let name = name.as_bytes();
        let mut bytes = [0; NAME];
        let mut len = 0;
        while len < name.len() && len < READABLE {
            let byte = name[len];
            bytes[len] = if byte.is_ascii_alphanumeric() {
                byte
            } else {
                b'_'
            };
            len += 1;
        }
        bytes[len] = b'_';

        // FNV-1a over both, with a separator that neither can contain.
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let place = place.as_bytes();
        let mut i = 0;
        while i <= name.len() + place.len() {
            let byte = if i < name.len() {
                name[i]
            } else if i == name.len() {
                0
            } else {
                place[i - name.len() - 1]
            };
            hash = (hash ^ byte as u64).wrapping_mul(0x0100_0000_01b3);
            i += 1;
        }
        let mut digit = 0;
        while digit < 16 {
            bytes[len + 1 + digit] = b"0123456789abcdef"[(hash >> 60) as usize];
            hash <<= 4;
            digit += 1;
        }
        Self(bytes)
    }

    /// Whether this is a name from [`Self::rust`].
    #[cfg(feature = "loader")]
    fn is_rust(&self) -> bool {
        let name = self.as_str().as_bytes();
        name.len() > 17
            && name[name.len() - 17] == b'_'
            && name[name.len() - 16..].iter().all(u8::is_ascii_hexdigit)
    }

    /// The bytes in front of the first zero.
    const fn len(&self) -> usize {
        let mut len = 0;
        while len < NAME && self.0[len] != 0 {
            len += 1;
        }
        len
    }

    /// Whether this is [`Self::NONE`].
    #[must_use]
    pub const fn is_none(&self) -> bool {
        self.0[0] == 0
    }

    /// The name, empty for none.
    #[must_use]
    pub const fn as_str(&self) -> &str {
        match core::str::from_utf8(self.0.split_at(self.len()).0) {
            Ok(name) => name,
            Err(_) => "",
        }
    }

    /// One word of a record, with the first byte lowest in any byte order.
    pub(crate) const fn word(&self, i: usize) -> u32 {
        let at = i * 4;
        u32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    /// A name that Linux knows, `None` if it is longer than ours.
    #[cfg(any(feature = "loader", all(test, feature = "elf")))]
    pub(crate) fn read(name: &[u8]) -> Option<Self> {
        let mut bytes = [0; NAME];
        bytes.get_mut(..name.len())?.copy_from_slice(name);
        Some(Self(bytes)).filter(|name| name.len() < NAME)
    }

    /// Read the words of an object, which anyone can have written.
    #[cfg(feature = "elf")]
    pub(crate) fn parse(words: &[u32]) -> Option<Self> {
        let words: &[u32; NAME_WORDS] = words.try_into().ok()?;
        let mut bytes = [0; NAME];
        for (to, word) in bytes.chunks_exact_mut(4).zip(words) {
            to.copy_from_slice(&word.to_le_bytes());
        }
        let name = Self(bytes);
        let (name_bytes, rest) = bytes.split_at(name.len());
        let valid = !rest.is_empty()
            && rest.iter().all(|&byte| byte == 0)
            && !name_bytes.first()?.is_ascii_digit()
            && name_bytes
                .iter()
                .all(|&byte| byte == b'_' || byte.is_ascii_alphanumeric());
        valid.then_some(name)
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(f)
    }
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
        items: [Field::new(0, FieldKind::SpinLock); MAX],
        len: 0,
    };

    /// A value that is itself one such part.
    pub(crate) const fn one(kind: FieldKind) -> Self {
        Self::NONE.push(Field::new(0, kind))
    }

    /// A value that is itself a part which refers to a type.
    pub(crate) const fn to(kind: FieldKind, target: Name, detail: u32) -> Self {
        assert!(!target.is_none(), "this type has no name for Linux");
        Self::NONE.push(Field {
            offset: 0,
            kind,
            target,
            detail,
        })
    }

    /// Why Linux would refuse one more part.
    const fn refusal(&self, field: &Field) -> Option<&'static str> {
        let align = if field.kind.size() < 8 { 4 } else { 8 };
        if self.len == MAX {
            return Some("Linux allows 11 special fields in a value");
        }
        if field.offset % align != 0 {
            return Some("a part that belongs to Linux is not aligned");
        }
        let mut i = 0;
        while i < self.len {
            let other = &self.items[i];
            if other.kind as u32 == field.kind as u32 && !field.kind.repeats() {
                return Some(
                    "Linux allows one timer, one work of each kind and one lock in a value",
                );
            }
            if other.kind as u32 + field.kind as u32 == 3 {
                return Some("Linux allows only one kind of lock in a value");
            }
            if other.offset + other.kind.size() > field.offset {
                return Some("special fields overlap or are not in order");
            }
            i += 1;
        }
        None
    }

    const fn push(mut self, field: Field) -> Self {
        if let Some(reason) = self.refusal(&field) {
            panic!("{}", reason);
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

    /// Whether a list or a tree has the lock that Linux requires for it.
    ///
    /// Linux 7.3 accepts a `ResilientLock` too, but then cannot free what is
    /// left in the list: it warns and leaks the objects.
    pub(crate) const fn locked(&self) -> bool {
        self.has(FieldKind::SpinLock) || !(self.has(FieldKind::List) || self.has(FieldKind::Tree))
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
        self.locked()
    }

    /// Whether the value has a list, a tree, or a pointer to an object of a
    /// program. A map with such a part works only with programs that use the
    /// very same type information.
    ///
    /// A type of a program has a name of its own from the derive, which ends
    /// with a hash.
    #[cfg(feature = "loader")]
    pub(crate) fn has_own_types(&self) -> bool {
        self.as_slice().iter().any(|field| {
            field.kind.is_root()
                || field.kind.is_pointer()
                    && !matches!(field.kind, FieldKind::UserPage)
                    && field.target.is_rust()
        })
    }

    /// Whether a map with these parts has those of a declaration at the same
    /// places. What a list or a tree contains does not count, and it can be
    /// absent from the map if no program uses it.
    #[cfg(feature = "loader")]
    pub(crate) fn matches(&self, declared: &Self) -> bool {
        let mut parts = self.as_slice().iter().peekable();
        for wanted in declared.as_slice() {
            let same = |part: &&Field| {
                *part == wanted
                    || wanted.kind.is_root()
                        && (part.kind, part.offset) == (wanted.kind, wanted.offset)
            };
            if parts.next_if(same).is_none() && !wanted.kind.is_root() {
                return false;
            }
        }
        parts.next().is_none()
    }

    /// Offset of a node. The only one of this kind if `chosen` is
    /// [`usize::MAX`].
    #[cfg(any(target_arch = "bpf", doc, test))]
    pub(crate) const fn node(&self, kind: FieldKind, chosen: usize) -> Option<u32> {
        let mut found = None;
        let mut i = 0;
        while i < self.len {
            let field = &self.items[i];
            if field.kind as u32 == kind as u32 {
                if field.offset as usize == chosen {
                    return Some(field.offset);
                }
                if chosen == usize::MAX {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(field.offset);
                }
            }
            i += 1;
        }
        found
    }

    /// Words of [`Self::record`].
    pub(crate) const fn words(&self) -> usize {
        let mut words = 1;
        let mut i = 0;
        while i < self.len {
            words += if self.items[i].has_target() {
                3 + NAME_WORDS
            } else {
                2
            };
            i += 1;
        }
        words
    }

    /// The form in the object: a mark, then offset and kind of each part, and
    /// then the detail and the name if it refers to a type.
    pub(crate) const fn record<const N: usize>(&self) -> [u32; N] {
        assert!(N == self.words());
        let mut words = [0; N];
        self.write(&mut words, 0);
        words
    }

    /// Write [`Self::record`] into these words.
    pub(crate) const fn write(&self, words: &mut [u32], mut at: usize) {
        words[at] = MARK;
        at += 1;
        let mut i = 0;
        while i < self.len {
            let field = &self.items[i];
            words[at] = field.offset;
            words[at + 1] = field.kind as u32;
            at += 2;
            if field.has_target() {
                words[at] = field.detail;
                let mut word = 0;
                while word < NAME_WORDS {
                    words[at + 1 + word] = field.target.word(word);
                    word += 1;
                }
                at += 1 + NAME_WORDS;
            }
            i += 1;
        }
    }

    /// Read a record of an object, which anyone can have written.
    #[cfg(feature = "elf")]
    pub(crate) fn parse(words: &[u32], width: u32) -> Option<Self> {
        let (&MARK, mut words) = words.split_first()? else {
            return None;
        };
        let mut fields = Self::NONE;
        while !words.is_empty() {
            let (&[offset, kind], rest) = words.split_first_chunk()?;
            let mut kinds = FieldKind::ALL.into_iter();
            let mut field = Field::new(offset, kinds.find(|&known| known as u32 == kind)?);
            words = rest;
            if field.has_target() {
                let (&detail, rest) = words.split_first()?;
                let (name, rest) = rest.split_at_checked(NAME_WORDS)?;
                field.detail = detail;
                field.target = Name::parse(name)?;
                words = rest;
            }
            if offset.checked_add(field.kind.size())? > width {
                return None;
            }
            fields = fields.accept(field)?;
        }
        Some(fields)
    }

    /// Add a part of which nothing is known yet.
    #[cfg(feature = "elf")]
    pub(crate) fn accept(mut self, field: Field) -> Option<Self> {
        field.offset.checked_add(field.kind.size())?;
        if self.refusal(&field).is_some() {
            return None;
        }
        self.items[self.len] = field;
        self.len += 1;
        Some(self)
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

/// Calls a function of the program once all programs that run now are done
/// with what they read (after an RCU grace period). Only an array can have
/// it, and not one inside another map. Needs Linux 7.4.
///
/// Use it to reuse memory that others may still read: take it out of sight,
/// then change it in the function. The function cannot sleep.
#[derive(Clone, Copy, Debug, Default)]
#[repr(transparent)]
pub struct RcuCallback([u64; 6]);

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

    #[inline(always)]
    unsafe fn fill(_: *mut Self, _: &Self) {}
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

            #[inline(always)]
            unsafe fn fill(_: *mut Self, _: &Self) {}
        }

        const _: () = assert!(size_of::<$name>() == FieldKind::$name.size() as usize);
    )*};
}

pub(crate) use places;

places! {
    Work: "work", [0; 2];
    TaskWork: "work", 0;
    RcuCallback: "a function to call", [0; 6];
    SpinLock: "a lock", 0;
    ResilientLock: "a lock", 0;
}

const _: () = assert!(size_of::<Timer>() == FieldKind::Timer.size() as usize);
const _: () = assert!(size_of::<RcuCallback>() == FieldKind::RcuCallback.size() as usize);

#[cfg(test)]
mod tests {
    extern crate self as rsl_ebpf;
    extern crate std;

    use std::panic::catch_unwind;

    use core::mem::offset_of;

    use super::*;
    use crate::{Kept, List, ListNode, Owned, RefCount, Task, Tree, TreeNode};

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

    #[derive(Clone, Copy, Plain)]
    #[repr(C)]
    struct Job {
        node: ListNode,
        by_age: TreeNode,
        next: Kept<Owned<Job>>,
        refs: RefCount,
        cost: u32,
    }

    #[derive(Clone, Copy, Plain)]
    #[repr(C)]
    struct Backlog {
        jobs: [List<Job>; 2],
        tree: Tree<Job, { offset_of!(Job, by_age) }>,
        task: Kept<Task>,
        lock: SpinLock,
        spare: u32,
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
        for map in 0..=40 {
            assert_eq!(RcuCallback::FIELDS.fit(map), map == 2, "{map}");
        }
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

    #[test]
    fn lists_and_pointers_name_their_type() {
        let fields = Backlog::FIELDS;
        let details: std::vec::Vec<_> = fields
            .as_slice()
            .iter()
            .map(|f| (f.offset, f.kind, f.target, f.detail))
            .collect();
        assert_eq!(
            details,
            [
                (0, FieldKind::List, Job::NAME, u32::MAX),
                (16, FieldKind::List, Job::NAME, u32::MAX),
                (32, FieldKind::Tree, Job::NAME, 24),
                (48, FieldKind::Kept, Name::kernel("task_struct"), 0),
                (56, FieldKind::SpinLock, Name::NONE, 0),
            ]
        );
        assert!(fields.fit(1) && fields.fit(2) && !fields.fit(9) && !fields.fit(29));
        assert!(!<List<Job>>::FIELDS.fit(1), "a list needs a lock");
        assert!(<Kept<Task>>::FIELDS.fit(9) && !Job::FIELDS.fit(1));
        let name = Job::NAME.as_str();
        assert!(name.starts_with("Job_") && name.len() == 20, "{name}");
        assert_ne!(Name::rust("Job", "a"), Name::rust("Job", "b"));
        assert_ne!(Name::rust("ab", "c"), Name::rust("a", "bc"));
        assert_eq!(Name::rust(&"x".repeat(90), "").as_str().len(), 47);
    }

    #[test]
    fn a_node_is_found_by_its_offset_or_as_the_only_one() {
        let job = Job::FIELDS;
        let two = ListNode::FIELDS.with(24, ListNode::FIELDS);
        let any = usize::MAX;
        assert_eq!(job.node(FieldKind::ListNode, any), Some(0));
        assert_eq!(job.node(FieldKind::TreeNode, any), Some(24));
        assert_eq!(job.node(FieldKind::TreeNode, 24), Some(24));
        assert_eq!(job.node(FieldKind::TreeNode, 0), None);
        assert_eq!(two.node(FieldKind::ListNode, any), None, "which one?");
        assert_eq!(two.node(FieldKind::ListNode, 24), Some(24));
    }

    #[cfg(feature = "elf")]
    #[test]
    fn a_record_with_names_survives_and_bad_names_are_refused() {
        const WORDS: usize = Backlog::FIELDS.words();
        let words = Backlog::FIELDS.record::<WORDS>();
        assert_eq!(Fields::parse(&words, 64), Some(Backlog::FIELDS));
        for cut in 1..WORDS {
            let whole = Fields::parse(&words[..cut], 64);
            assert!(whole.is_none_or(|fields| fields != Backlog::FIELDS));
        }

        // The first name starts at the fifth word: a hole, a digit, no name,
        // no end, and a byte that is not a letter.
        for (at, word) in [
            (4, 0x4a00_4a4a),
            (4, 0x3030_3030),
            (4, 0),
            (15, u32::MAX),
            (5, 0x2e2e_2e2e),
        ] {
            let mut bad = words;
            bad[at] = word;
            assert_eq!(Fields::parse(&bad, 64), None, "{at}");
        }
    }
}
