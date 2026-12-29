//! Send records of one type to a program without unsafe code.

use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsFd, BorrowedFd};
use std::time::{Duration, Instant};

use super::{Event, Object, TakeError, UserRingMap};
use crate::Plain;
use crate::ring::{Fault, Room, Wakeup, Writer, wait};

/// The only writer of a `UserRing`, whose records a program takes out.
///
/// Linux does not run a program for a new record. Run one yourself if none
/// runs often enough.
///
/// ```no_run
/// use rsl_ebpf::loader::{Object, Sender};
///
/// fn watch(object: &mut Object, threads: &[u64]) -> Result<(), Box<dyn std::error::Error>> {
///     let mut requests: Sender<u64> = object.sender("REQUESTS")?;
///     for thread in threads {
///         if !requests.send(thread)? {
///             return Err("the program is behind".into());
///         }
///     }
///     let update = object.program_mut("update").ok_or("missing program")?;
///     update.load()?;
///     update.fd()?.run(&mut [])?;
///     Ok(())
/// }
/// ```
#[derive(Debug)]
pub struct Sender<T: ?Sized> {
    /// Pollable descriptor of the same ring.
    ring: UserRingMap,

    /// Sole producer of that ring.
    writer: Writer,

    /// Fires when a program took records out.
    wakeup: Wakeup,

    /// Records are copied into the ring and never stored here.
    record: PhantomData<fn(*const T)>,
}

impl<T: Plain> Sender<T> {
    /// Copy a record into the ring. Returns false while there is no room.
    ///
    /// # Errors
    ///
    /// Reports a record that can never fit and inconsistent ring state.
    #[must_use = "a record is not sent while the ring is full"]
    pub fn send(&mut self, record: &T) -> Result<bool, Fault> {
        copy(&mut self.writer, record.as_bytes())
    }

    /// Sleep until there is room for one record. Returns false after the
    /// timeout or a signal.
    ///
    /// # Errors
    ///
    /// Reports a failed wait, a record that can never fit and inconsistent
    /// ring state.
    pub fn wait(&self, timeout: Duration) -> io::Result<bool> {
        self.sleep(size_of::<T>(), timeout)
    }
}

impl Sender<[u8]> {
    /// Copy a record into the ring. Returns false while there is no room.
    ///
    /// # Errors
    ///
    /// Reports a record that can never fit and inconsistent ring state.
    #[must_use = "a record is not sent while the ring is full"]
    pub fn send(&mut self, record: &[u8]) -> Result<bool, Fault> {
        copy(&mut self.writer, record)
    }

    /// Take room for a record of `len` bytes to fill in place. `None` while
    /// there is too little.
    ///
    /// # Errors
    ///
    /// As for [`Self::send`].
    pub fn reserve(&mut self, len: usize) -> Result<Option<Room<'_>>, Fault> {
        self.writer.reserve(len)
    }

    /// Sleep until there is room for a record of `len` bytes. Returns false
    /// after the timeout or a signal.
    ///
    /// # Errors
    ///
    /// Reports a failed wait, a record that can never fit and inconsistent
    /// ring state.
    pub fn wait(&self, len: usize, timeout: Duration) -> io::Result<bool> {
        self.sleep(len, timeout)
    }
}

impl<T: ?Sized> Sender<T> {
    fn sleep(&self, len: usize, timeout: Duration) -> io::Result<bool> {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            // This comes before the look at the ring, so a program that takes
            // records out after it always ends the wait.
            self.wakeup.acknowledge()?;
            if self.writer.fits(len).map_err(io::Error::other)? {
                return Ok(true);
            }
            let left =
                deadline.map_or(timeout, |end| end.saturating_duration_since(Instant::now()));
            match wait([Some(self.wakeup.as_fd())], left) {
                Ok([true]) => {}
                Ok([false]) => return Ok(false),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(false),
                Err(error) => return Err(error),
            }
        }
    }

    /// Bytes that no program has taken yet, with eight more for each record
    /// and padding to a multiple of eight.
    ///
    /// # Errors
    ///
    /// Reports inconsistent ring state.
    pub fn unread(&self) -> Result<usize, Fault> {
        self.writer.unread()
    }
}

/// The ring descriptor. It is writable unless records fill the ring to the last
/// byte, which says little about the next record. In an event loop use
/// [`Wakeup::for_room`].
impl<T: ?Sized> AsFd for Sender<T> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.ring.as_fd()
    }
}

fn copy(writer: &mut Writer, record: &[u8]) -> Result<bool, Fault> {
    let Some(mut room) = writer.reserve(record.len())? else {
        return Ok(false);
    };
    room.copy_from_slice(record);
    room.commit();
    Ok(true)
}

impl Object {
    /// Take a `UserRing` together with its only writer.
    ///
    /// `T` must be the type that the program receives, which nothing can
    /// check. Use `[u8]` for a `UserRing<[u8]>`.
    ///
    /// # Errors
    ///
    /// Reports an absent map, another map kind or a failed mapping. Rejects a
    /// ring loaded with a pin path, since other processes can write to it. Use
    /// [`UserRingMap::writer`] there. A rejected map stays in the object.
    pub fn sender<T: Event + ?Sized>(&mut self, name: &str) -> Result<Sender<T>, TakeError> {
        let map = self
            .map(name)
            .ok_or_else(|| TakeError::Missing(name.into()))?;
        if self.pinned.contains(name) {
            let reason = "a pinned ring can have other writers";
            let error = io::Error::new(io::ErrorKind::InvalidInput, reason);
            return Err(TakeError::Invalid(name.into(), error));
        }
        let ring =
            UserRingMap::try_from(map.clone()).map_err(|e| TakeError::Invalid(name.into(), e))?;

        // SAFETY: This load created the ring and never gave it a path.
        // Removing it below leaves no second way to reach this function. Any
        // other writer comes from an unsafe call, whose caller has to exclude
        // this one.
        let writer = unsafe { ring.writer() }.map_err(|e| TakeError::Invalid(name.into(), e))?;
        let wakeup =
            Wakeup::for_room(ring.as_fd()).map_err(|e| TakeError::Invalid(name.into(), e))?;
        self.maps.remove(name);
        Ok(Sender {
            ring,
            writer,
            wakeup,
            record: PhantomData,
        })
    }
}
