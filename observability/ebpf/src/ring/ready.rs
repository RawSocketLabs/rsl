use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::time::Duration;

fn millis(timeout: Duration) -> i32 {
    i32::try_from(timeout.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX)
}

/// Wait once for any ring or notification descriptor. Each returned flag
/// corresponds to the input at the same index. A disabled slot (`None`)
/// is always false. A timeout returns all false. No heap allocation is
/// needed on success.
///
/// The timeout rounds up to milliseconds, capped at `i32::MAX`. A signal
/// returns [`io::ErrorKind::Interrupted`] so the caller can check for stop.
/// A hangup or descriptor error fails the whole wait, even with readable
/// data. Use only for sources where these indicate a broken observation.
///
/// # Errors
///
/// Reports a failed or interrupted poll, a hangup or an invalid descriptor.
pub fn wait<const N: usize>(
    sources: [Option<BorrowedFd<'_>>; N],
    timeout: Duration,
) -> io::Result<[bool; N]> {
    let mut slots = sources.map(|fd| libc::pollfd {
        fd: fd.map_or(-1, |fd| fd.as_raw_fd()),
        events: libc::POLLIN,
        revents: 0,
    });

    // SAFETY: All N pollfds are initialized. Enabled descriptors are
    // borrowed for the call and poll ignores negative descriptors.
    if unsafe { libc::poll(slots.as_mut_ptr(), N as _, millis(timeout)) } < 0 {
        return Err(io::Error::last_os_error());
    }
    for (index, slot) in slots.iter().enumerate() {
        if slot.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            // Preserve pending()'s diagnostic for a single descriptor.
            if N == 1 {
                return Err(io::Error::other("capture ring poll failed"));
            }
            return Err(io::Error::other(format!(
                "ring wait slot {index} failed (events {:#x})",
                slot.revents
            )));
        }
    }
    Ok(slots.map(|s| s.revents & libc::POLLIN != 0))
}

/// Sample readiness without mapping or consuming a ring. Interruption
/// conservatively counts as pending work. Closed descriptors are errors.
///
/// # Errors
///
/// Reports a failed poll, hangup or invalid descriptor. An interruption returns
/// `Ok(true)`.
pub fn pending(fd: impl AsFd) -> io::Result<bool> {
    match wait([Some(fd.as_fd())], Duration::ZERO) {
        Ok([ready]) => Ok(ready),
        Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(true),
        Err(e) => Err(e),
    }
}

/// Edge-triggered notification for a ring drained on a timer. Waiting on
/// this descriptor lets the loop sleep even when the ring still holds
/// unread records. Notifications can coalesce. Keep a timer for records
/// submitted without a wakeup.
#[derive(Debug)]
pub struct Wakeup(OwnedFd);

impl Wakeup {
    /// Register one source. Keep the source open while using this watch.
    ///
    /// # Errors
    ///
    /// Returns the OS error if the event queue cannot be created or the descriptor cannot
    /// be registered.
    pub fn new(source: BorrowedFd<'_>) -> io::Result<Self> {
        Self::register(source, libc::EPOLLIN)
    }

    /// Watch a user ring, in which a program makes room when it takes records
    /// out. Unlike the ring's own descriptor, this one sleeps while there is
    /// some room but too little for the next record. The first notification
    /// can come at once.
    ///
    /// # Errors
    ///
    /// As for [`Self::new`].
    pub fn for_room(ring: BorrowedFd<'_>) -> io::Result<Self> {
        Self::register(ring, libc::EPOLLOUT)
    }

    /// Watch for new occurrences of one kind of event.
    fn register(source: BorrowedFd<'_>, events: i32) -> io::Result<Self> {
        // SAFETY: No pointer arguments.
        let fd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: epoll_create1 returned a new, owned descriptor.
        let epoll = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut event = libc::epoll_event {
            events: u32::from_ne_bytes((events | libc::EPOLLET).to_ne_bytes()),
            u64: 0,
        };

        // SAFETY: Both descriptors are live. The kernel copies the event.
        let added = unsafe {
            libc::epoll_ctl(
                epoll.as_raw_fd(),
                libc::EPOLL_CTL_ADD,
                source.as_raw_fd(),
                &raw mut event,
            )
        };
        if added < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(epoll))
    }

    /// Clear a pending notification before draining. Returns false if
    /// none was queued. Never blocks or consumes a ring record.
    ///
    /// # Errors
    ///
    /// Reports a failed or interrupted wait, a hangup or a source error.
    pub fn acknowledge(&self) -> io::Result<bool> {
        let mut event = libc::epoll_event { events: 0, u64: 0 };

        // SAFETY: One writable event slot, one registered source.
        let n = unsafe { libc::epoll_wait(self.0.as_raw_fd(), &raw mut event, 1, 0) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if event.events & (libc::EPOLLERR | libc::EPOLLHUP) as u32 != 0 {
            return Err(io::Error::other("ring wakeup source failed"));
        }
        Ok(n != 0)
    }
}

impl AsFd for Wakeup {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    #[test]
    fn timeout_never_rounds_to_an_infinite_or_early_wait() {
        assert_eq!(millis(Duration::ZERO), 0);
        assert_eq!(millis(Duration::from_nanos(1)), 1);
        assert_eq!(millis(Duration::from_millis(200)), 200);
        assert_eq!(millis(Duration::from_nanos(1_000_001)), 2);
        assert_eq!(millis(Duration::MAX), i32::MAX);
    }

    #[test]
    fn readiness_is_local_to_one_wait_and_preserves_disabled_slots() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        let sample = |a: &UnixStream, b: &UnixStream| {
            wait([Some(a.as_fd()), None, Some(b.as_fd())], Duration::ZERO).unwrap()
        };
        assert_eq!(sample(&a, &b), [false; 3]);
        a.write_all(b"x").unwrap();
        assert_eq!(sample(&a, &b), [false, false, true]);
        assert_eq!(wait([None, None], Duration::ZERO).unwrap(), [false; 2]);
        b.write_all(b"y").unwrap();
        assert_eq!(sample(&a, &b), [true, false, true]);
        b.read_exact(&mut [0]).unwrap();
        assert_eq!(sample(&a, &b), [true, false, false]);
    }

    #[test]
    fn terminal_flags_fail_the_wait_even_if_data_is_readable() {
        let (mut a, b) = UnixStream::pair().unwrap();
        let wake = Wakeup::new(b.as_fd()).unwrap();
        a.write_all(b"x").unwrap();
        drop(a);
        let error = wait([None, Some(b.as_fd())], Duration::ZERO).unwrap_err();
        assert!(error.to_string().contains("slot 1"));
        let error = pending(&b).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(error.to_string(), "capture ring poll failed");
        assert!(wake.acknowledge().is_err());
    }

    #[test]
    fn a_notification_can_be_cleared_while_the_ring_is_unread() {
        let (mut a, b) = UnixStream::pair().unwrap();
        let wake = Wakeup::new(b.as_fd()).unwrap();
        assert!(!wake.acknowledge().unwrap());
        for _ in 0..2 {
            a.write_all(b"x").unwrap();
            assert_eq!(
                wait([Some(wake.as_fd())], Duration::from_secs(1)).unwrap(),
                [true]
            );
            assert!(wake.acknowledge().unwrap());
            assert!(pending(&b).unwrap());
            assert!(!pending(&wake).unwrap());
        }
    }
}
