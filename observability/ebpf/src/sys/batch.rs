//! Commands that handle many entries of a map at once.

use std::io;
use std::os::fd::BorrowedFd;

use super::Buffer;

/// An error number that Linux has for itself, without a name in user space.
const ENOTSUPP: i32 = 524;

/// Hold the lock of each value during its copy (`BPF_F_LOCK`).
const LOCK: u64 = 4;

/// Bytes of the attributes for these commands.
const SIZE: usize = 56;

/// Attributes with what all of these commands need.
fn attributes(map: BorrowedFd<'_>, keys: *const u8, count: u32) -> Buffer<SIZE> {
    let mut attr = Buffer([0; SIZE]);
    attr.put64(16, keys as u64);
    attr.put(32, count);
    attr.fd(36, map);
    attr
}

/// Name the error for a kind of map without these commands.
fn explain(error: io::Error) -> io::Error {
    match error.raw_os_error() {
        Some(ENOTSUPP) => io::Error::new(
            io::ErrorKind::Unsupported,
            "this kind of map has no such operation for many entries",
        ),
        _ => error,
    }
}

/// Where to read entries to.
pub(crate) struct Read<'a> {
    /// Where the previous call stopped, or `None` for the start.
    pub from: Option<&'a [u8]>,

    /// Where this call stops.
    pub next: &'a mut [u8],

    /// Room for `count` keys.
    pub keys: &'a mut [u8],

    /// Room for `count` values.
    pub values: &'a mut [u8],

    /// Entries that fit.
    pub count: u32,

    /// Take the lock of each value.
    pub locked: bool,

    /// Remove the entries.
    pub remove: bool,
}

/// Copy entries. Returns the result and the number that Linux left in the
/// attributes, which has a meaning only for some errors.
///
/// # Safety
/// `keys` and `values` must have room for `count` entries as this map copies
/// them. `from` and `next` need the width of a key and at least 4 bytes.
pub(crate) unsafe fn read(map: BorrowedFd<'_>, read: &mut Read<'_>) -> (io::Result<()>, u32) {
    let mut attr = attributes(map, read.keys.as_mut_ptr(), read.count);
    if let Some(from) = read.from {
        attr.put64(0, from.as_ptr() as u64);
    }
    attr.put64(8, read.next.as_mut_ptr() as u64);
    attr.put64(24, read.values.as_mut_ptr() as u64);
    attr.put64(40, if read.locked { LOCK } else { 0 });
    let command = if read.remove { 25 } else { 24 };

    // SAFETY: BPF_MAP_LOOKUP_BATCH and BPF_MAP_LOOKUP_AND_DELETE_BATCH write
    // at most `count` entries, and the caller has checked their sizes.
    let result = unsafe { attr.call(command) };
    (result.map(|_| ()).map_err(explain), attr.word(32))
}

/// Insert or replace entries, or remove them if there are no values. The
/// number is as for [`read`].
///
/// # Safety
/// `keys` and `values` must have `count` entries in the layout of this map.
pub(crate) unsafe fn write(
    map: BorrowedFd<'_>,
    keys: &[u8],
    values: Option<&[u8]>,
    count: u32,
) -> (io::Result<()>, u32) {
    let mut attr = attributes(map, keys.as_ptr(), count);
    let command = match values {
        Some(values) => {
            attr.put64(24, values.as_ptr() as u64);
            26
        }
        None => 27,
    };

    // SAFETY: BPF_MAP_UPDATE_BATCH and BPF_MAP_DELETE_BATCH read `count`
    // entries, and the caller has checked their sizes.
    let result = unsafe { attr.call(command) };
    (result.map(|_| ()).map_err(explain), attr.word(32))
}
