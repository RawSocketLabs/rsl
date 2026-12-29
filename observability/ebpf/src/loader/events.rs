//! Read a ring of one record type without unsafe code. A fresh, unpinned
//! ring removed from its object has no other consumer.

use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

use super::{Event, Object, RingMap, TakeError};
use crate::ring::{self, Fault, Reader};
use crate::{Plain, WrongSize};

/// A record could not be returned as the requested type.
#[derive(Debug, thiserror::Error)]
pub enum EventError {
    /// The shared ring state is inconsistent. Further reads of [`Events`]
    /// fail too. `Recent` goes on with the records that come next.
    #[error("reading the ring: {0}")]
    Ring(#[from] Fault),

    /// The kernel sent a record of another size. Reading can continue
    /// with the next record.
    #[error("decoding a ring record: {0}")]
    Size(#[from] WrongSize),
}

/// The only reader of a ring whose records are all of type `T`.
///
/// [`Self::read`] returns records by value and acknowledges each one when
/// the next is requested. Use [`RingMap::reader`] to borrow records in
/// place, look ahead or acknowledge a whole batch at once.
///
/// `Events<[u8]>` reads records of different sizes, each as borrowed bytes.
/// For a ring made with `Ring::overwriting` use [`Recent`](super::Recent).
///
/// ```no_run
/// use std::time::Duration;
/// use rsl_ebpf::{Plain, loader::{Events, Object}};
///
/// #[derive(Clone, Copy, Debug, Plain)]
/// #[repr(C)]
/// struct Latency {
///     thread: u64,
///     nanos: u64,
/// }
///
/// fn print(object: &mut Object) -> Result<(), Box<dyn std::error::Error>> {
///     let mut events: Events<Latency> = object.events("EVENTS")?;
///     loop {
///         events.wait(Duration::from_secs(1))?;
///         while let Some(latency) = events.read()? {
///             println!("{latency:?}");
///         }
///     }
/// }
/// ```
#[derive(Debug)]
pub struct Events<T: ?Sized> {
    /// Pollable descriptor of the same ring.
    ring: RingMap,

    /// Sole consumer of that ring.
    reader: Reader,

    /// Records are produced by value and never stored here.
    record: PhantomData<fn() -> *const T>,
}

impl<T: Plain> Events<T> {
    /// Take the next record, or `None` when no committed record is waiting.
    ///
    /// The record stays in the ring until the next call. One that fails to
    /// decode is skipped by the next call.
    ///
    /// # Errors
    ///
    /// Reports inconsistent ring state or a record of another size.
    pub fn read(&mut self) -> Result<Option<T>, EventError> {
        next(&mut self.reader)
    }
}

impl Events<[u8]> {
    /// Take the next record, or `None` when no committed record is waiting.
    ///
    /// The bytes are in the ring, and the next call gives their place back.
    ///
    /// # Errors
    ///
    /// Reports inconsistent ring state.
    pub fn read(&mut self) -> Result<Option<&[u8]>, EventError> {
        bytes(&mut self.reader)
    }
}

impl<T: ?Sized> Events<T> {
    /// Sleep until a record may be ready. Returns false after the timeout
    /// or a signal, so the caller can check whether to stop.
    ///
    /// Drain with [`Self::read`] until it returns `None` before waiting
    /// again. An unacknowledged record counts as ready.
    ///
    /// # Errors
    ///
    /// Reports a failed poll.
    pub fn wait(&self, timeout: Duration) -> io::Result<bool> {
        sleep(self.as_fd(), timeout)
    }
}

/// The ring descriptor, for an existing event loop or [`ring::wait`].
impl<T: ?Sized> AsFd for Events<T> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.ring.as_fd()
    }
}

/// Wait for one ring. A signal counts as a timeout.
pub(super) fn sleep(ring: BorrowedFd<'_>, timeout: Duration) -> io::Result<bool> {
    match ring::wait([Some(ring)], timeout) {
        Ok([ready]) => Ok(ready),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(false),
        Err(error) => Err(error),
    }
}

/// Acknowledge what the previous call consumed, then consume one record.
fn next<T: Plain>(reader: &mut Reader) -> Result<Option<T>, EventError> {
    reader.publish();
    let Some(record) = reader.read()? else {
        // Skipped discards occupy space even when nothing follows them.
        reader.publish();
        return Ok(None);
    };
    record.consume();
    Ok(Some(T::decode(record.data())?))
}

/// As [`next`], for a record of any size that stays in the ring.
fn bytes(reader: &mut Reader) -> Result<Option<&[u8]>, EventError> {
    reader.publish();
    if reader.read()?.is_none() {
        reader.publish();
        return Ok(None);
    }

    // This is the same record again. The compiler does not accept a borrow
    // that only one of the two cases returns.
    let record = reader.read()?;
    Ok(record.map(|record| {
        record.consume();
        record.data()
    }))
}

impl Object {
    /// Take a ring together with its only reader.
    ///
    /// `T` must be the type the kernel program sends. Only its size can be
    /// checked, for each record as it is read. Use `[u8]` for a `Ring<[u8]>`.
    ///
    /// # Errors
    ///
    /// Reports an absent map, another map kind or a failed mapping. Rejects
    /// a ring loaded with a pin path, since other processes can read it.
    /// Use [`RingMap::reader`] there. A rejected map stays in the object.
    pub fn events<T: Event + ?Sized>(&mut self, name: &str) -> Result<Events<T>, TakeError> {
        let map = self
            .map(name)
            .ok_or_else(|| TakeError::Missing(name.into()))?;
        if self.pinned.contains(name) {
            let reason = "a pinned ring can have other readers";
            let error = io::Error::new(io::ErrorKind::InvalidInput, reason);
            return Err(TakeError::Invalid(name.into(), error));
        }
        let ring =
            RingMap::try_from(map.clone()).map_err(|e| TakeError::Invalid(name.into(), e))?;

        // SAFETY: This load created the ring and never gave it a path.
        // Removing it below leaves no second way to reach this function.
        // Any other reader comes from an unsafe call, whose caller has to
        // exclude this one.
        let reader = unsafe { ring.reader() }.map_err(|e| TakeError::Invalid(name.into(), e))?;
        self.maps.remove(name);
        Ok(Events {
            ring,
            reader,
            record: PhantomData,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapping;
    use crate::testing;

    fn page() -> u32 {
        u32::try_from(mapping::page_size().unwrap()).unwrap()
    }

    #[test]
    fn one_record_per_call_never_fills_the_ring() {
        let (mut producer, mut reader) = testing::ring(page()).unwrap();
        for value in 0..u64::from(page()) {
            producer.reserve(&value.to_ne_bytes()).unwrap().submit();
            assert_eq!(next::<u64>(&mut reader).unwrap(), Some(value));
        }
        assert_eq!(next::<u64>(&mut reader).unwrap(), None);
        assert_eq!(reader.published(), reader.producer());
    }

    #[test]
    fn a_record_is_acknowledged_only_by_the_following_call() {
        let (mut producer, mut reader) = testing::ring(page()).unwrap();
        for value in [1u64, 2] {
            producer.reserve(&value.to_ne_bytes()).unwrap().submit();
        }
        assert_eq!(next::<u64>(&mut reader).unwrap(), Some(1));
        assert_eq!(reader.published(), 0);
        assert_eq!(next::<u64>(&mut reader).unwrap(), Some(2));
        assert_eq!(reader.published(), 16);
    }

    #[test]
    fn bytes_have_the_size_of_their_record() {
        let (mut producer, mut reader) = testing::ring(page()).unwrap();
        for record in [&[1u8; 3][..], &[2; 9]] {
            producer.reserve(record).unwrap().submit();
        }
        assert_eq!(bytes(&mut reader).unwrap(), Some(&[1u8; 3][..]));
        assert_eq!(bytes(&mut reader).unwrap(), Some(&[2u8; 9][..]));
        assert_eq!(bytes(&mut reader).unwrap(), None);
        assert_eq!(reader.published(), reader.producer());
    }

    #[test]
    fn a_wrong_size_is_reported_once_and_discards_are_released() {
        let (mut producer, mut reader) = testing::ring(page()).unwrap();
        producer.reserve(&[1; 4]).unwrap().submit();
        producer.reserve(&7u64.to_ne_bytes()).unwrap().submit();
        drop(producer.reserve(&[0; 8]).unwrap());
        assert!(matches!(
            next::<u64>(&mut reader),
            Err(EventError::Size(WrongSize {
                expected: 8,
                actual: 4
            }))
        ));
        assert_eq!(next::<u64>(&mut reader).unwrap(), Some(7));
        assert_eq!(next::<u64>(&mut reader).unwrap(), None);
        assert_eq!(reader.published(), reader.producer());
    }
}
