//! Read the newest records of a ring that programs overwrite.

use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

use super::events::sleep;
use super::maps::mismatch;
use super::{Event, EventError, MapData, Object, TakeError, take};
use crate::Plain;
use crate::maps::{Mismatch, RING_OVERWRITE};
use crate::ring::recent::Copier;
use crate::uapi::MapType;

/// Reader of a ring made with `Ring::overwriting`, which keeps the newest
/// records and never refuses one because the host is slow. Needs Linux 6.19.
///
/// [`Self::read`] copies each record, since programs do not wait for a
/// reader. Records that were overwritten first are left out, and
/// [`Self::missed`] counts their bytes. Reading does not free anything, so
/// the host can start at the moment when something interesting happened:
///
/// ```no_run
/// use rsl_ebpf::{Plain, loader::{Object, Recent}};
///
/// #[derive(Clone, Copy, Debug, Plain)]
/// #[repr(C)]
/// struct Step {
///     thread: u64,
///     line: u64,
/// }
///
/// fn explain(object: &mut Object) -> Result<(), Box<dyn std::error::Error>> {
///     let mut steps: Recent<Step> = object.recent("STEPS")?;
///     // … wait for a failure, and stop the program by dropping its link …
///     while let Some(step) = steps.read()? {
///         println!("{step:?}");
///     }
///     println!("{} older bytes are gone", steps.missed());
///     Ok(())
/// }
/// ```
///
/// While a program goes on writing, that loop may have no end.
///
/// `Recent<[u8]>` reads records of different sizes.
///
/// A ring can have several readers, also in different processes after a pin.
/// Each has its own position and gets every record that it is in time for. A
/// new one starts where the last [`Self::read`] of any reader ended. Linux
/// wakes only for that position too, so [`Self::wait`] can sleep through a
/// record once another reader calls [`Self::read`]. With several readers, use
/// a short timeout and read after it in any case. The same goes for polling
/// the descriptor.
///
/// Linux does not order its writes for this reader on machines that reorder
/// them, such as those with Arm. A record that is overwritten at the very
/// moment of copying it could come out damaged there. If that hits its size,
/// reads can fail or return wrong records until the reader is past it. On x86
/// neither can happen.
#[derive(Debug)]
pub struct Recent<T: ?Sized> {
    /// Pollable descriptor of the same ring.
    map: MapData,

    /// Copies records out of the ring.
    copier: Copier,

    /// The last record.
    record: Vec<u8>,

    /// Records are produced by value and never stored here.
    kind: PhantomData<fn() -> *const T>,
}

impl<T: ?Sized> TryFrom<MapData> for Recent<T> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        let layout = map.spec().layout;
        if layout.kind != MapType::RingBuf.number() {
            return Err(mismatch(Mismatch::Kind));
        }
        if layout.flags & RING_OVERWRITE == 0 {
            return Err(mismatch(Mismatch::Flags));
        }

        // SAFETY: Linux says that this is an overwriting ring of that size.
        let copier = unsafe { Copier::map(&map, layout.max_entries) }?;
        Ok(Self {
            map,
            copier,
            record: Vec::new(),
            kind: PhantomData,
        })
    }
}

impl<T: Plain> Recent<T> {
    /// Copy the oldest record that is left and was not read yet, or `None`
    /// when no finished one is waiting. Also `None` if programs write so fast
    /// that they overwrote each of many records during its copy. Then
    /// [`Self::wait`] returns at once.
    ///
    /// # Errors
    ///
    /// Reports inconsistent ring state or a record of another size, which
    /// the next call skips.
    pub fn read(&mut self) -> Result<Option<T>, EventError> {
        if !self.copier.next(&mut self.record)? {
            return Ok(None);
        }
        Ok(Some(T::decode(&self.record)?))
    }
}

impl Recent<[u8]> {
    /// Copy the oldest record that is left and was not read yet, or `None`
    /// when no finished one is waiting. Also `None` if programs write so fast
    /// that they overwrote each of many records during its copy. Then
    /// [`Self::wait`] returns at once.
    ///
    /// # Errors
    ///
    /// Reports inconsistent ring state.
    pub fn read(&mut self) -> Result<Option<&[u8]>, EventError> {
        let found = self.copier.next(&mut self.record)?;
        Ok(found.then_some(self.record.as_slice()))
    }
}

impl<T: ?Sized> Recent<T> {
    /// Bytes that were overwritten before this reader came to them, with
    /// the header of each record and what a program gave back unused.
    #[must_use]
    pub fn missed(&self) -> u64 {
        self.copier.missed()
    }

    /// The map itself, for example to pin it.
    #[must_use]
    pub fn map(&self) -> &MapData {
        &self.map
    }

    /// Sleep until a record may be ready. Returns false after the timeout
    /// or a signal, so the caller can check whether to stop.
    ///
    /// Drain with [`Self::read`] until it returns `None` before waiting
    /// again.
    ///
    /// # Errors
    ///
    /// Reports a failed poll.
    pub fn wait(&self, timeout: Duration) -> io::Result<bool> {
        sleep(self.as_fd(), timeout)
    }
}

/// The ring descriptor, for an existing event loop or
/// [`ring::wait`](crate::ring::wait).
impl<T: ?Sized> AsFd for Recent<T> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.map.as_fd()
    }
}

impl Object {
    /// Take a ring that programs overwrite, together with a reader.
    ///
    /// `T` must be the type the program sends. Only its size can be checked,
    /// for each record as it is read. Use `[u8]` for a `Ring<[u8]>`.
    ///
    /// # Errors
    ///
    /// Reports an absent map, another kind of map or ring, or a failed
    /// mapping. A rejected map stays in the object.
    pub fn recent<T: Event + ?Sized>(&mut self, name: &str) -> Result<Recent<T>, TakeError> {
        take(self, name)
    }
}
