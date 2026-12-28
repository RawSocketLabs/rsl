//! The host's view of an arena.

use std::io;
use std::marker::PhantomData;
use std::os::fd::AsFd;
use std::sync::atomic::{Ordering, fence};
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::arena::{LIMIT, ROOT};
use crate::mapping::{Mapping, page_size};
use crate::sys::{self, invalid};
use crate::{ArenaPtr, Integer, Plain, Word};

use super::maps::{MapData, impl_map};

/// `BPF_MAP_TYPE_ARENA`.
pub(super) const ARENA: u32 = 33;

/// What a map descriptor knows about its arena.
#[derive(Debug, Default)]
pub(super) struct State {
    /// The pages, from the load until an [`Arena`] takes them.
    pages: Mutex<Option<Mapping>>,

    /// Size of the value at the start as the object declares it, or zero.
    root: OnceLock<u32>,
}

impl State {
    /// Note what the object says about the value at the start.
    pub(super) fn declared(&self, root: u32) {
        let _ = self.root.set(root);
    }

    /// Keep the pages of a new arena.
    pub(super) fn keep(&self, pages: Mapping) {
        *self.pages.lock().unwrap_or_else(PoisonError::into_inner) = Some(pages);
    }
}

/// The size of the value at the start, if the loader has to choose the
/// address of this arena. An object can also bring its own address, which is
/// never this low.
pub(super) fn placeless(kind: u32, extra: u64) -> Option<u32> {
    u32::try_from(extra).ok().filter(|_| kind == ARENA)
}

/// Room for a new arena in the memory of this process.
///
/// Programs know only the low half of an address, so the start has to be
/// [`ROOT`] above a multiple of 4 GiB.
pub(super) fn reserve(pages: u32) -> io::Result<Mapping> {
    let len = u64::from(pages) * page_size()? as u64;
    if len > LIMIT {
        return Err(invalid("an arena has at most 4 GiB less 64 KiB"));
    }
    let wide = |n: u64| usize::try_from(n).map_err(|_| invalid("arenas need a 64-bit machine"));
    Mapping::reserve(wide(len)?, wide(1 << 32)?, ROOT as usize)
}

/// Put the pages of a new arena into the room for it, and give the value at
/// the start memory. A program would find nothing there otherwise.
pub(super) fn open(map: &MapData, pages: Mapping, root: u32) -> io::Result<()> {
    let pages = pages.replace(map)?;
    pages.populate(0, root as usize)?;
    map.arena().keep(pages);
    map.arena().declared(root);
    Ok(())
}

/// Accept an arena that another load made and pinned, if programs of this
/// crate find its start.
pub(super) fn reuse(map: &MapData, root: u32) -> io::Result<()> {
    if root != 0 {
        // Take the address while it is free. If it is not, only an attempt to
        // open the arena fails, and says why.
        let address = address(map)?;
        if let Ok(pages) = pages_at(map, address) {
            map.arena().keep(pages);
        }
    }
    map.arena().declared(root);
    Ok(())
}

/// Map an arena at the address that it has everywhere.
fn pages_at(map: &MapData, address: u64) -> io::Result<Mapping> {
    let address = usize::try_from(address).map_err(|_| invalid("arena address"))?;
    let len = map.spec().layout.max_entries as usize * page_size()?;
    Mapping::at(map, address, len).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => io::Error::new(
            error.kind(),
            "this process already uses the address of the arena, maybe with another `Arena`",
        ),
        _ => error,
    })
}

/// Where another load put the arena.
fn address(map: &MapData) -> io::Result<u64> {
    let address = sys::info::<96>(map.as_fd(), 88)?.0.wide(80);
    if address % (1 << 32) == ROOT.into() {
        Ok(address)
    } else {
        Err(invalid("another loader chose the address of the arena"))
    }
}

/// The memory of a `producer::Arena<T>`, which this process shares with the
/// programs that use it.
///
/// ```no_run
/// use rsl_ebpf::loader::{Arena, Object, take};
/// use rsl_ebpf::{ArenaPtr, Plain};
///
/// # #[derive(Clone, Copy, Plain)]
/// # #[repr(C)]
/// # struct Root { first: ArenaPtr<Node>, count: u64 }
/// # #[derive(Clone, Copy, Plain)]
/// # #[repr(C)]
/// # struct Node { next: ArenaPtr<Node>, value: u64 }
/// # fn sum(object: &mut Object) -> Result<u64, Box<dyn std::error::Error>> {
/// let heap: Arena<Root> = take(object, "HEAP")?;
/// let mut sum = 0;
/// let mut at = heap.root().first;
/// while let Some(node) = heap.get(at) {
///     sum += node.value;
///     at = node.next;
/// }
/// # Ok(sum)
/// # }
/// ```
///
/// A program can make a list that never ends. Limit the steps if you do not
/// trust it.
///
/// Values are copied, and never borrowed, because programs can change them at
/// any time. A copy of an [`Integer`] or an [`ArenaPtr`] is always one that
/// somebody wrote. A larger one can mix old and new bytes. To hand over a
/// finished value, write it first and then its address with [`Self::swap`] or
/// [`Self::compare_exchange`].
///
/// # Memory
///
/// Using a place without memory gives it a page, which the programs then
/// cannot allocate. So a pointer to something that a program has freed reads
/// as zeros and costs a page. Linux stops the process with a signal if it has
/// no page to give, if a C program declared the arena with
/// `BPF_F_SEGV_ON_FAULT`, or, from Linux 7.2, if a function of the kernel used
/// a place there without memory for a program.
/// [`Self::populate`] reports most of these as errors.
///
/// Linux does not store how large the value at the start is. If an object uses
/// an arena that an earlier version of it has pinned, that value must not have
/// grown: its new end may belong to something else.
///
/// # One for each process
///
/// The arena has the same address in every process, so a process can have
/// one `Arena` for each map. A process made by `fork` alone does not have the
/// memory and must not use or drop the `Arena`. One that starts another
/// program is fine.
#[derive(Debug)]
pub struct Arena<T> {
    /// The pages. They make this type `Send` and not `Sync`, so that a copy
    /// competes only with programs and other processes.
    pages: Mapping,

    /// Keeps the arena itself.
    map: MapData,

    /// The value at the start is copied and never borrowed.
    root: PhantomData<fn() -> T>,
}

impl_map!(Arena<T>, map);

impl<T: Plain> TryFrom<MapData> for Arena<T> {
    type Error = io::Error;

    /// Open the arena. Fails if this process already has an `Arena` for the
    /// map or something else at its address, or if another loader chose an
    /// address that programs of this crate do not expect.
    fn try_from(map: MapData) -> io::Result<Self> {
        const { assert!(size_of::<T>() != 0 && T::FIELDS.is_empty() && align_of::<T>() <= 8) };

        let layout = map.spec().layout;
        if layout.kind != ARENA {
            return Err(invalid("expected an arena"));
        }
        let len = layout.max_entries as usize * page_size()?;
        let root = map.arena().root.get().copied().unwrap_or_default();
        if size_of::<T>() > len || (root != 0 && root as usize != size_of::<T>()) {
            return Err(invalid("the arena starts with a value of another size"));
        }
        let kept = map
            .arena()
            .pages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let pages = if let Some(pages) = kept {
            pages
        } else {
            pages_at(&map, address(&map)?)?
        };
        Ok(Self {
            pages,
            map,
            root: PhantomData,
        })
    }
}

impl<T: Plain> Arena<T> {
    /// Copy the value at the start.
    ///
    /// # Panics
    ///
    /// Never, because opening the arena checked its size.
    #[must_use]
    pub fn root(&self) -> T {
        self.get(self.root_ptr())
            .expect("invariant: the arena has room for its root")
    }

    /// The pointer to the value at the start.
    #[must_use]
    pub fn root_ptr(&self) -> ArenaPtr<T> {
        ArenaPtr::from_address(self.start())
    }
}

impl<T> Arena<T> {
    /// The first address.
    fn start(&self) -> u64 {
        self.pages.as_ptr() as u64
    }

    /// Bytes in the arena, with and without memory.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.pages.byte_len()
    }

    /// Distance of a range from the start, if it is inside of the arena.
    fn offset<V>(&self, pointer: ArenaPtr<V>, len: usize) -> Option<usize> {
        let offset = usize::try_from(pointer.address().checked_sub(self.start())?).ok()?;
        let end = offset.checked_add(len)?;
        (end <= self.byte_len()).then_some(offset)
    }

    /// The place of a value, aligned and inside of the arena.
    fn place<V>(&self, pointer: ArenaPtr<V>) -> Option<*mut V> {
        let offset = self.offset(pointer, size_of::<V>())?;

        // SAFETY: The mapping has all bytes of the range.
        let place = unsafe { self.pages.as_ptr().add(offset) }.cast::<V>();
        place.is_aligned().then_some(place)
    }

    /// Copy the value behind a pointer. `None` if the pointer is null, not
    /// aligned or outside of the arena.
    #[must_use]
    pub fn get<V: Plain>(&self, pointer: ArenaPtr<V>) -> Option<V> {
        let place = self.place(pointer)?;

        // SAFETY: The place is aligned and mapped while self exists. Any
        // bytes are a V. Only programs and other processes can write there
        // meanwhile, for which volatile access is enough.
        let value = unsafe { place.read_volatile() };

        // What is behind an address in the value was written before it.
        fence(Ordering::Acquire);
        Some(value)
    }

    /// Replace the value behind a pointer. Returns false if the pointer is
    /// null, not aligned or outside of the arena.
    #[must_use = "nothing was written if this is false"]
    pub fn set<V: Plain>(&self, pointer: ArenaPtr<V>, value: &V) -> bool {
        let Some(place) = self.place(pointer) else {
            return false;
        };
        fence(Ordering::Release);

        // SAFETY: As for `get`.
        unsafe { place.write_volatile(*value) };
        true
    }

    /// Store an integer or a pointer and return the one before, in one step.
    /// `None` for a bad pointer, as in [`Self::get`].
    #[must_use = "nothing was written if this is `None`"]
    pub fn swap<W: Word>(&self, pointer: ArenaPtr<W>, value: W) -> Option<W> {
        // SAFETY: The place is aligned and mapped while self exists.
        self.place(pointer)
            .map(|place| unsafe { W::swap(place, value) })
    }

    /// Add to an integer in one step and return the value before. The result
    /// wraps around. `None` for a bad pointer, as in [`Self::get`].
    #[must_use = "nothing was written if this is `None`"]
    pub fn fetch_add<W: Integer>(&self, pointer: ArenaPtr<W>, amount: W) -> Option<W> {
        // SAFETY: As for `swap`.
        self.place(pointer)
            .map(|place| unsafe { W::fetch_add(place, amount) })
    }

    /// Store an integer or a pointer if the place still has the expected one,
    /// in one step. The inner result is an error with the value that is there
    /// instead. `None` for a bad pointer, as in [`Self::get`].
    #[must_use = "the value may not have been stored"]
    pub fn compare_exchange<W: Word>(
        &self,
        pointer: ArenaPtr<W>,
        expected: W,
        value: W,
    ) -> Option<Result<W, W>> {
        // SAFETY: As for `swap`.
        let before = self
            .place(pointer)
            .map(|place| unsafe { W::exchange(place, expected, value) })?;
        Some(if before == expected {
            Ok(before)
        } else {
            Err(before)
        })
    }

    /// Give memory to the pages of `count` values from this place on. Those
    /// that have it stay as they are.
    ///
    /// Only this process needs to do so, and only to learn about a problem
    /// here instead of through a signal. A program can free the pages again.
    ///
    /// # Errors
    ///
    /// Returns an error for a range outside of the arena and if Linux has no
    /// memory to give. Needs Linux 5.14.
    pub fn populate<V>(&self, pointer: ArenaPtr<V>, count: usize) -> io::Result<()> {
        let range = count
            .checked_mul(size_of::<V>())
            .and_then(|len| Some((self.offset(pointer, len)?, len)));
        let (offset, len) = range.ok_or_else(|| invalid("range outside of the arena"))?;
        self.pages.populate(offset, len)
    }
}
