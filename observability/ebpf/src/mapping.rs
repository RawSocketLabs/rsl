//! Shared BPF map pages. A mapping owns an address range, never a Rust
//! reference to memory another CPU may mutate. The ring or application
//! protocol must establish when dereferencing an address is sound.

use core::ops::Range;
use core::ptr::NonNull;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};

pub(crate) fn page_size() -> io::Result<usize> {
    // SAFETY: Linux sysconf takes a single selector.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let n = usize::try_from(n).map_err(|_| io::Error::other("invalid page size"))?;
    if n < 8 || !n.is_power_of_two() {
        return Err(io::Error::other("invalid page size"));
    }
    Ok(n)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid BPF mapping range")
}

/// A shared view that unmaps itself on drop. It may outlive the descriptor.
#[derive(Debug)]
pub struct Mapping {
    /// First byte of the requested view.
    pub(crate) ptr: NonNull<u8>,

    /// Length of the requested view in bytes.
    pub(crate) len: usize,

    /// Bytes from the page boundary to the requested view, needed for unmapping.
    prefix: usize,
}

// SAFETY: Moving ownership neither moves the mapping nor dereferences it.
unsafe impl Send for Mapping {}

impl Mapping {
    /// The first byte of the requested range. Dereferencing this raw pointer
    /// requires the caller to prove lifetime, alignment, permissions, bounds
    /// and synchronization with all other readers and writers.
    #[must_use]
    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    /// Size of the requested range, excluding page padding.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.len
    }

    pub(crate) fn new(
        fd: BorrowedFd<'_>,
        len: usize,
        prot: i32,
        offset: usize,
    ) -> io::Result<Self> {
        let page = page_size()?;
        let prefix = offset % page;
        let start = libc::off_t::try_from(offset - prefix).map_err(|_| invalid())?;
        let span = len.checked_add(prefix).ok_or_else(invalid)?;
        if len == 0
            || span > isize::MAX as usize
            || offset
                .checked_add(len - 1)
                .is_none_or(|end| libc::off_t::try_from(end).is_err())
        {
            return Err(invalid());
        }

        // SAFETY: A new shared mapping at a kernel-chosen address. Only the
        // enclosing pages are mapped. No references to their data are made.
        let base = unsafe {
            libc::mmap(
                core::ptr::null_mut(),
                span,
                prot,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                start,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let Some(base) = NonNull::new(base.cast::<u8>()) else {
            // SAFETY: The mapping succeeded but address zero cannot back a Rust reference.
            unsafe { libc::munmap(base, span) };
            return Err(io::Error::other("BPF map at address zero"));
        };

        // SAFETY: prefix < span, and the entire span was mapped above.
        let ptr = unsafe { base.add(prefix) };
        Ok(Self { ptr, len, prefix })
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: Reconstruct the exact address and size returned by mmap.
        unsafe {
            libc::munmap(
                self.ptr.sub(self.prefix).as_ptr().cast(),
                self.len + self.prefix,
            )
        };
    }
}

/// Sparse views into an mmapable Linux BPF array. A request stays inside
/// one value, excluding the kernel's padding between array elements.
#[derive(Debug)]
pub struct Array {
    /// Backing file or map whose pages can be mapped on demand.
    fd: OwnedFd,

    /// Number of array elements.
    entries: u32,

    /// Bytes per value before kernel padding.
    value: usize,
}

impl Array {
    /// Verify the kernel descriptor before opening any pages. Both the
    /// element size and the number of entries must match the consumer ABI.
    ///
    /// # Errors
    ///
    /// Fails if the kernel cannot describe or duplicate the map, or if its type, flags,
    /// dimensions or widths differ from the requested layout.
    #[cfg(feature = "aya")]
    pub fn from_map(map: &aya::maps::MapData, entries: u32, value: usize) -> io::Result<Self> {
        use crate::maps::{Capacity, Layout, Spec};
        use aya_obj::generated::{BPF_F_MMAPABLE, bpf_map_type};

        let info = map.info().map_err(io::Error::other)?;
        let actual = Spec::try_from(&info).map_err(io::Error::other)?;
        let expected = Layout {
            kind: bpf_map_type::BPF_MAP_TYPE_ARRAY as u32,
            key_size: u32::BITS / 8,
            value_size: u32::try_from(value).map_err(|_| invalid())?,
            max_entries: entries,
            flags: BPF_F_MMAPABLE,
        };
        expected
            .check(actual.layout, Capacity::Exact)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Self::from_fd(map.fd().as_fd().try_clone_to_owned()?, entries, value)
    }

    /// Use an externally verified descriptor or an equivalent file. This
    /// checks the declared geometry only. A successful mmap does not mean
    /// the backing file is large enough to access a page.
    ///
    /// # Errors
    ///
    /// Rejects an empty array, a zero-sized value or a value size larger than the kernel
    /// can represent.
    pub fn from_fd(fd: OwnedFd, entries: u32, value: usize) -> io::Result<Self> {
        if entries == 0 || value == 0 || u32::try_from(value).is_err() {
            return Err(invalid());
        }
        Ok(Self { fd, entries, value })
    }

    /// Map a nonempty part of one element for reading.
    ///
    /// # Errors
    ///
    /// Fails for an invalid index, an empty or out-of-bounds range, an unrepresentable
    /// offset or a failed read mapping.
    pub fn read_only(&self, index: u32, range: Range<usize>) -> io::Result<Mapping> {
        self.view(index, range, libc::PROT_READ)
    }

    /// Map a nonempty part of one element for updating.
    ///
    /// # Errors
    ///
    /// Fails for an invalid index, an empty or out-of-bounds range, an unrepresentable
    /// offset or a failed writable mapping.
    pub fn read_write(&self, index: u32, range: Range<usize>) -> io::Result<Mapping> {
        self.view(index, range, libc::PROT_READ | libc::PROT_WRITE)
    }

    fn view(&self, index: u32, range: Range<usize>, prot: i32) -> io::Result<Mapping> {
        if index >= self.entries || range.is_empty() || range.end > self.value {
            return Err(invalid());
        }
        let stride = self.value.checked_next_multiple_of(8).ok_or_else(invalid)?;
        let offset = stride
            .checked_mul(index as usize)
            .and_then(|n| n.checked_add(range.start))
            .ok_or_else(invalid)?;
        Mapping::new(self.fd.as_fd(), range.len(), prot, offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::FileExt;

    #[test]
    fn strided_views_can_cross_pages_and_outlive_the_descriptor() {
        let file = tempfile::tempfile().unwrap();
        let page = page_size().unwrap();
        file.set_len((4 * page) as u64).unwrap();
        let array = Array::from_fd(file.try_clone().unwrap().into(), 2, page + 3).unwrap();
        let first = array.read_write(0, page - 1..page + 3).unwrap();
        let second = array.read_only(1, 2..3).unwrap();
        assert_eq!(first.byte_len(), 4);
        assert_eq!(second.byte_len(), 1);
        file.write_all_at(&[42], (page + 8 + 2) as u64).unwrap();
        drop(array);

        // SAFETY: Private full-sized backing file, with no concurrent users.
        unsafe {
            first.as_ptr().copy_from_nonoverlapping(b"abcd".as_ptr(), 4);
            assert_eq!(second.as_ptr().read(), 42);
        }
        let mut saved = [0; 4];
        file.read_exact_at(&mut saved, (page - 1) as u64).unwrap();
        assert_eq!(&saved, b"abcd");
    }

    #[test]
    fn reject_invalid_ranges_before_mmap() {
        let fd = || tempfile::tempfile().unwrap().into();
        assert!(Array::from_fd(fd(), 0, 4).is_err());
        assert!(Array::from_fd(fd(), 1, 0).is_err());
        let array = Array::from_fd(fd(), 2, 4).unwrap();
        assert!(array.read_only(0, 2..2).is_err());
        assert!(array.read_only(0, 0..5).is_err());
        assert!(array.read_write(2, 0..4).is_err());
        let huge = Array::from_fd(fd(), u32::MAX, u32::MAX as usize).unwrap();
        assert!(huge.read_write(u32::MAX - 1, 0..4).is_err());
    }
}
