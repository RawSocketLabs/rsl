//! Many entries with one system call.

use std::fmt;
use std::io;
use std::marker::PhantomData;
use std::os::fd::AsFd;

use super::MapData;
use super::percpu::Packed;
use crate::Plain;
use crate::sys::batch::{self, Read};
use crate::sys::invalid;

/// Bytes to ask for at once, unless one entry is larger or that is too many
/// entries.
const CHUNK: usize = 256 * 1024;

/// Kinds of maps that Linux walks from key to key.
const PREFIX: u32 = 11;
const RESIZABLE: u32 = 35;

/// An error after some of several entries were handled.
///
/// It converts into an [`io::Error`] for callers that do not need the number.
#[derive(Debug, thiserror::Error)]
#[error("stopped after {done} entries")]
pub struct BatchError {
    /// Entries at the start of the list that were handled.
    pub done: usize,

    /// Why the next one was not.
    #[source]
    pub source: io::Error,
}

impl From<BatchError> for io::Error {
    fn from(error: BatchError) -> Self {
        error.source
    }
}

/// Allocate zeroed entries.
fn room(count: usize, width: usize) -> io::Result<Vec<u8>> {
    let bytes = count.checked_mul(width);
    Ok(vec![0; bytes.ok_or_else(|| invalid("too many entries"))?])
}

/// What an answer of the kernel means for the walk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    /// This many entries arrived, and others may follow.
    More(u32),

    /// These are the last ones.
    Last(u32),

    /// The next group of entries, which Linux copies as a whole, does not fit.
    Grow,

    /// After these entries, look at the map from its start again.
    Restart(u32),

    /// This many entries arrived before an error.
    Failed(u32),

    /// These entries are more than the map can hold, so the walk goes round.
    Endless(u32),
}

/// Decides how a walk goes on. It does no I/O.
#[derive(Clone, Copy, Debug)]
struct Course {
    /// What the walk copies is gone from the map.
    remove: bool,

    /// Changes of the map can move the walk back, or end it too early. This
    /// is so where Linux continues at a key and not at a place.
    unstable: bool,

    /// Entries that the map can hold.
    most: u64,

    /// Entries that arrived.
    total: u64,
}

impl Course {
    fn new(map: &MapData, remove: bool) -> Self {
        let layout = &map.0.layout;
        Self {
            remove,
            unstable: matches!(layout.kind, PREFIX | RESIZABLE),
            most: layout.max_entries.into(),
            total: 0,
        }
    }

    /// Linux sets `count` after some errors, and leaves it alone after others.
    fn next(&mut self, error: Option<i32>, count: u32) -> Step {
        let step = match error {
            // Without progress there is nothing to wait for.
            None if count == 0 => Step::Last(0),

            // Before Linux 6.14, a prefix map or array says EINTR if entries
            // vanish while it looks for the next one.
            None | Some(libc::EINTR) => Step::More(count),
            Some(libc::ENOENT) => Step::Last(count),
            Some(libc::ENOSPC) => Step::Grow,
            Some(libc::EAGAIN) if self.remove => Step::Restart(0),

            // The lock of a group was not free, or the buffer in the kernel
            // could not grow. Earlier groups are complete.
            Some(libc::ENOMEM | libc::EBUSY | libc::EDEADLK | libc::ETIMEDOUT) => {
                Step::Failed(count)
            }
            Some(_) => Step::Failed(0),
        };
        if let Step::More(count) | Step::Last(count) = step {
            self.total += u64::from(count);
        }
        match step {
            // A map that shrinks says that it ends while it has entries. The
            // limit is for programs that fill it again.
            Step::Last(count @ 1..) | Step::More(count) if self.unstable && self.remove => {
                if self.total >= self.most {
                    Step::Last(count)
                } else if matches!(step, Step::Last(_)) {
                    Step::Restart(count)
                } else {
                    step
                }
            }

            // Entries can be in the old and the new table of a growing map.
            Step::More(count) if self.unstable && self.total > 2 * self.most => {
                Step::Endless(count)
            }
            _ => step,
        }
    }
}

/// Bytes of one entry.
#[derive(Clone, Copy, Debug)]
pub(super) struct Widths {
    /// Of a key.
    pub key: usize,

    /// From one value to the next.
    pub value: usize,

    /// Room for a value, larger if the kernel might use more CPUs than known.
    pub room: usize,
}

impl Widths {
    /// A map with one value for each key.
    pub(super) const fn plain(key: usize, value: usize) -> Self {
        Self {
            key,
            value,
            room: value,
        }
    }
}

/// Fetch the entries of a map group by group.
struct Walk<'a> {
    /// Its kind and widths were checked.
    map: &'a MapData,

    /// Sizes of its entries.
    widths: Widths,

    /// Entries to ask for.
    capacity: u32,

    /// Where to continue. `None` at the start.
    from: Option<Vec<u8>>,

    /// Copied keys for the current batch.
    keys: Vec<u8>,

    /// Copied values for the current batch.
    values: Vec<u8>,

    /// Entries currently stored in the buffers.
    filled: usize,

    /// Entries from the current batch already yielded to the caller.
    seen: usize,

    /// No request follows.
    ended: bool,

    /// What ended the walk, until the caller has seen it.
    error: Option<io::Error>,

    /// How to go on.
    course: Course,

    /// Take the lock of each value.
    locked: bool,
}

impl<'a> Walk<'a> {
    fn new(map: &'a MapData, widths: Widths, remove: bool) -> Self {
        let fit = CHUNK / (widths.key + widths.room);
        let fit = u32::try_from(fit.clamp(1, 4096)).expect("at most 4096");
        Self {
            map,
            widths,
            capacity: fit.min(map.0.layout.max_entries).max(1),
            from: None,
            keys: Vec::new(),
            values: Vec::new(),
            filled: 0,
            seen: 0,
            ended: false,
            error: None,
            course: Course::new(map, remove),
            locked: false,
        }
    }

    /// Ask for the next group.
    fn fetch(&mut self) -> io::Result<()> {
        let count = self.capacity as usize;
        if self.keys.len() != count * self.widths.key {
            self.keys = room(count, self.widths.key)?;
            self.values = room(count, self.widths.room)?;
        }
        let mut next = vec![0; self.widths.key.max(8)];
        let mut request = Read {
            from: self.from.as_deref(),
            next: &mut next,
            keys: &mut self.keys,
            values: &mut self.values,
            count: self.capacity,
            locked: self.locked,
            remove: self.course.remove,
        };

        // SAFETY: The caller of `new` checked the kind and widths of the map,
        // and `room` and `next` follow from them.
        let (result, count) = unsafe { batch::read(self.map.as_fd(), &mut request) };
        let error = result.err();
        let number = error
            .as_ref()
            .map(|error| error.raw_os_error().unwrap_or(0));
        self.seen = 0;
        self.filled = 0;
        match self.course.next(number, count.min(self.capacity)) {
            Step::More(count) => {
                self.filled = count as usize;
                if count > 0 {
                    self.from = Some(next);
                }
            }
            Step::Last(count) => {
                self.filled = count as usize;
                self.ended = true;
            }
            Step::Grow if self.capacity / 2 <= self.map.0.layout.max_entries => {
                self.capacity = self.capacity.saturating_mul(2);
            }
            Step::Restart(count) => {
                self.filled = count as usize;
                self.from = None;
            }
            Step::Endless(count) => {
                self.filled = count as usize;
                self.ended = true;
                self.error = Some(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "the map changes too fast to read all of it",
                ));
            }
            Step::Failed(count) => {
                self.filled = count as usize;
                self.ended = true;
                self.error = error;
            }
            Step::Grow => return Err(error.expect("a full buffer is an error")),
        }
        Ok(())
    }

    /// The next key and value.
    fn entry(&mut self) -> Option<io::Result<(&[u8], &[u8])>> {
        while self.seen == self.filled {
            if self.ended {
                return self.error.take().map(Err);
            }
            if let Err(error) = self.fetch() {
                self.ended = true;
                return Some(Err(error));
            }
        }
        let at = self.seen;
        self.seen += 1;
        let Widths { key, value, .. } = self.widths;
        let keys = &self.keys[at * key..][..key];
        Some(Ok((keys, &self.values[at * value..][..value])))
    }
}

/// The entries of a hash or prefix map, from `entries` or `drain`.
///
/// It copies groups of entries, so it needs far fewer system calls than a walk
/// with `next_key`. The order is unspecified. Entries that a program adds or
/// removes meanwhile can be missing.
#[must_use = "an iterator copies nothing until it is used"]
pub struct Entries<'a, K, V> {
    /// Raw entries.
    walk: Walk<'a>,

    /// How to find the values of the CPUs.
    packed: Option<&'a Packed>,

    /// Give a value its type.
    decode: fn(Option<&Packed>, &[u8]) -> V,

    /// Keys exist only in the kernel.
    key: PhantomData<fn() -> K>,
}

impl<'a, K: Plain, V: Plain> Entries<'a, K, V> {
    /// The caller has checked that the map has these types.
    pub(super) fn plain(map: &'a MapData, remove: bool) -> Self {
        let widths = Widths::plain(size_of::<K>(), size_of::<V>());
        Self {
            walk: Walk::new(map, widths, remove),
            packed: None,
            decode: |_, bytes| V::decode(bytes).expect("checked width"),
            key: PhantomData,
        }
    }

    /// Hold the [`SpinLock`](crate::SpinLock) of each value during its copy.
    /// So no value is one that a program is about to change. A value without a
    /// lock then gives `EINVAL`.
    pub fn locked(mut self) -> Self {
        self.walk.locked = true;
        self
    }
}

impl<'a, K: Plain, V: Plain> Entries<'a, K, Vec<V>> {
    /// As [`Self::plain`], for a map with a value for each CPU.
    pub(super) fn per_cpu(map: &'a MapData, packed: &'a Packed, remove: bool) -> Self {
        Self {
            walk: Walk::new(map, packed.widths(size_of::<K>()), remove),
            packed: Some(packed),
            decode: |packed, bytes| packed.expect("set above").unpack(bytes),
            key: PhantomData,
        }
    }
}

impl<K: Plain, V> Iterator for Entries<'_, K, V> {
    type Item = io::Result<(K, V)>;

    fn next(&mut self) -> Option<Self::Item> {
        let (packed, decode) = (self.packed, self.decode);
        self.walk.entry().map(|entry| {
            let (key, value) = entry?;
            Ok((
                K::decode(key).expect("checked width"),
                decode(packed, value),
            ))
        })
    }
}

impl<K, V> fmt::Debug for Entries<'_, K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entries")
            .field("map", &self.walk.map)
            .field("remove", &self.walk.course.remove)
            .finish_non_exhaustive()
    }
}

/// Insert or replace entries, or remove keys if there is no `values`. `locked`
/// takes the lock of each value that is replaced.
///
/// # Safety
/// `keys` and `values` must have `count` entries in the layout of this map.
unsafe fn write(
    map: &MapData,
    keys: &[u8],
    values: Option<&[u8]>,
    count: usize,
    locked: bool,
) -> Result<(), BatchError> {
    let failed = |source| BatchError { done: 0, source };
    if count == 0 {
        return Ok(());
    }
    let entries = u32::try_from(count).map_err(|_| failed(invalid("too many entries")))?;

    // SAFETY: The caller promises the same.
    let (result, done) = unsafe { batch::write(map.as_fd(), keys, values, entries, locked) };

    // An error before the first entry leaves the number as it was.
    result.map_err(|source| BatchError {
        done: if done < entries { done as usize } else { 0 },
        source,
    })
}

/// The bytes of several keys.
fn bytes<'a, T: Plain>(items: impl ExactSizeIterator<Item = &'a T>) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(items.len() * size_of::<T>());
    for item in items {
        bytes.extend_from_slice(item.as_bytes());
    }
    bytes
}

/// Insert or replace entries of a map with these types, while holding the lock
/// of each replaced value if `locked`.
pub(super) fn update<K: Plain, V: Plain>(
    map: &MapData,
    entries: &[(K, V)],
    locked: bool,
) -> Result<(), BatchError> {
    let keys = bytes(entries.iter().map(|(key, _)| key));
    let values = bytes(entries.iter().map(|(_, value)| value));

    // SAFETY: The caller has checked these widths, and both lists have every
    // entry.
    unsafe { write(map, &keys, Some(&values), entries.len(), locked) }
}

/// Insert or replace entries of a map with a value of this type for each CPU.
pub(super) fn update_per_cpu<K: Plain, V: Plain>(
    map: &MapData,
    packed: &Packed,
    entries: &[(K, Vec<V>)],
) -> Result<(), BatchError> {
    let failed = |source| BatchError { done: 0, source };
    let Widths {
        value, room: wide, ..
    } = packed.widths(0);
    let keys = bytes(entries.iter().map(|(key, _)| key));

    // The entries are close together, and the rest is for CPUs that `/sys`
    // does not name.
    let mut values = room(entries.len(), wide).map_err(failed)?;
    for (out, (_, list)) in values.chunks_exact_mut(value).zip(entries) {
        let list = packed.pack(list).map_err(failed)?;
        out.copy_from_slice(&list[..value]);
    }

    // SAFETY: The caller has checked these widths, and the values have room
    // for every CPU that Linux can use.
    unsafe { write(map, &keys, Some(&values), entries.len(), false) }
}

/// Remove keys of this type.
pub(super) fn delete<K: Plain>(map: &MapData, keys: &[K]) -> Result<(), BatchError> {
    // SAFETY: The caller has checked the width of a key.
    unsafe { write(map, &bytes(keys.iter()), None, keys.len(), false) }
}

/// The error for a list that does not fit an array.
pub(super) fn check_length(map: &MapData, length: usize) -> io::Result<()> {
    if length == map.0.layout.max_entries as usize {
        Ok(())
    } else {
        Err(invalid("expected one value for each index"))
    }
}

/// Pair values with their indexes in an array.
pub(super) fn indexed<V: Clone>(values: &[V]) -> Vec<(u32, V)> {
    (0..).zip(values.iter().cloned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn course(remove: bool, unstable: bool) -> Course {
        Course {
            remove,
            unstable,
            most: 10,
            total: 0,
        }
    }

    #[test]
    fn an_answer_decides_how_the_walk_goes_on() {
        let step = |error, count| course(false, false).next(error, count);
        assert_eq!(step(None, 7), Step::More(7));
        assert_eq!(step(None, 0), Step::Last(0), "no endless walk");
        assert_eq!(step(Some(libc::ENOENT), 3), Step::Last(3));
        assert_eq!(step(Some(libc::ENOSPC), 0), Step::Grow);
        assert_eq!(step(Some(libc::EINTR), 0), Step::More(0));
        assert_eq!(step(Some(libc::EAGAIN), 0), Step::Failed(0));

        // Removed entries must reach the caller, whatever happens later.
        for error in [libc::ENOMEM, libc::EBUSY, libc::EDEADLK, libc::ETIMEDOUT] {
            assert_eq!(step(Some(error), 5), Step::Failed(5), "{error}");
        }

        // This error comes before Linux writes the number.
        assert_eq!(step(Some(libc::EINVAL), 16), Step::Failed(0));
        assert_eq!(step(Some(0), 16), Step::Failed(0), "not from Linux");
    }

    #[test]
    fn a_shrinking_map_is_emptied_from_its_start_again() {
        let mut course = course(true, true);
        assert_eq!(course.next(None, 4), Step::More(4));
        assert_eq!(course.next(Some(libc::EAGAIN), 0), Step::Restart(0));
        assert_eq!(course.next(Some(libc::ENOENT), 2), Step::Restart(2));
        assert_eq!(course.next(Some(libc::ENOENT), 0), Step::Last(0));

        // Programs that fill the map again cannot keep the walk alive.
        assert_eq!(course.next(None, 4), Step::Last(4));
    }

    #[test]
    fn a_walk_that_goes_round_ends() {
        let mut keys = course(false, true);
        assert_eq!(keys.next(None, 10), Step::More(10));
        assert_eq!(keys.next(None, 10), Step::More(10));
        assert_eq!(keys.next(None, 1), Step::Endless(1));

        // Other hash maps go from bucket to bucket.
        let mut buckets = course(false, false);
        for _ in 0..5 {
            assert_eq!(buckets.next(None, 10), Step::More(10));
        }
    }

    #[test]
    fn entries_that_overflow_memory_are_refused() {
        assert!(room(usize::MAX, 2).is_err());
        assert_eq!(room(3, 2).unwrap(), [0; 6]);
    }
}
