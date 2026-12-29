//! Type information that the kernel already holds.

use std::io;
use std::num::NonZeroU32;
use std::os::fd::{BorrowedFd, OwnedFd};

use super::{Buffer, info, length};
use crate::uapi::Command;

/// A module's or a kernel's own types stay far below this.
const MAX_BYTES: usize = 64 << 20;

/// What identifies one BTF object.
pub(crate) struct Description {
    /// Belongs to the kernel or a module, not to a BPF program.
    pub kernel: bool,

    /// `vmlinux`, a module name, or nothing.
    pub name: String,
}

pub(crate) fn by_id(id: NonZeroU32, token: Option<BorrowedFd<'_>>) -> io::Result<OwnedFd> {
    let mut attr = Buffer([0; 16]);
    attr.put(0, id.get());
    attr.token(8, 12, token);

    // SAFETY: BPF_BTF_GET_FD_BY_ID accepts a scalar and returns a new FD.
    unsafe { attr.open(Command::BtfGetFdById.number()) }
}

/// The first ID above `id`.
pub(crate) fn next(id: u32) -> io::Result<Option<NonZeroU32>> {
    let mut attr = Buffer([0; 16]);
    attr.put(0, id);

    // SAFETY: BPF_BTF_GET_NEXT_ID reads and writes scalars.
    match unsafe { attr.call(Command::BtfGetNextId.number()) } {
        Ok(_) => Ok(NonZeroU32::new(attr.word(4))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// `struct bpf_btf_info` with room for the requested buffers.
fn query(fd: BorrowedFd<'_>, bytes: &mut [u8], name: &mut [u8]) -> io::Result<Buffer<32>> {
    let mut data = Buffer([0; 32]);
    if !bytes.is_empty() {
        data.put64(0, bytes.as_mut_ptr() as u64);
        data.put(8, length(bytes.len())?);
    }
    if !name.is_empty() {
        data.put64(16, name.as_mut_ptr() as u64);
        data.put(24, length(name.len())?);
    }
    let mut attr = Buffer([0; 16]);
    attr.fd(0, fd);
    attr.put(4, 32);
    attr.put64(8, data.0.as_mut_ptr() as u64);

    // SAFETY: BPF_OBJ_GET_INFO_BY_FD on a BTF descriptor writes at most 32
    // bytes and the stated capacities, all borrowed for this call.
    unsafe { attr.call(Command::ObjGetInfoByFd.number()) }?;
    Ok(data)
}

pub(crate) fn describe(fd: BorrowedFd<'_>) -> io::Result<Description> {
    // MODULE_NAME_LEN is 64 less one pointer.
    let mut name = [0; 64];
    let data = query(fd, &mut [], &mut name)?;
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    Ok(Description {
        kernel: data.word(28) != 0,
        name: String::from_utf8_lossy(&name[..end]).into_owned(),
    })
}

/// Copy the encoded types.
pub(crate) fn read(fd: BorrowedFd<'_>) -> io::Result<Vec<u8>> {
    let size = info::<32>(fd, 16)?.0.word(8) as usize;
    if size > MAX_BYTES {
        return Err(io::Error::other("kernel type information is too large"));
    }
    let mut bytes = vec![0; size];
    query(fd, &mut bytes, &mut [])?;
    Ok(bytes)
}
