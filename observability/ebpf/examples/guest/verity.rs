//! A file whose contents the kernel protects with fs-verity. The guest has no
//! disk and no tools, so this writes a small ext4 file system by itself.

use std::ffi::CStr;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;

use super::{Result, mount};

const BLOCK: usize = 4096;
const BLOCKS: u16 = 256;
const INODES: u16 = 16;

/// Inodes that ext4 keeps for itself.
const RESERVED: u16 = 10;

/// Where the parts of the file system are, after the superblock.
const DESCRIPTORS: u8 = 1;
const BLOCK_MAP: u8 = 2;
const INODE_MAP: u8 = 3;
const TABLE: u8 = 4;
const ROOT: u8 = 5;

/// Blocks up to and including the root directory.
const USED: u16 = 6;

/// An empty ext4 file system of 1 MiB that allows protected files.
fn image() -> Vec<u8> {
    let mut image = vec![0; BLOCK * usize::from(BLOCKS)];
    let mut write = |block: u8, offset: usize, bytes: &[u8]| {
        let start = usize::from(block) * BLOCK + offset;
        image[start..start + bytes.len()].copy_from_slice(bytes);
    };

    // The superblock starts at byte 1024.
    for (offset, value) in [
        (0, INODES.into()),
        (4, BLOCKS.into()),
        (12, (BLOCKS - USED).into()),
        (16, (INODES - RESERVED).into()),
        (24, 2),     // The block size, as a power of two times 1024.
        (28, 2),     // The same for the unit of allocation.
        (32, 32768), // Blocks per group.
        (36, 32768), // Units per group.
        (40, INODES.into()),
        (76, 1),       // The revision that has the fields below.
        (84, 11),      // The first inode for files.
        (96, 0x42),    // Types in directories, and extents.
        (100, 0x8000), // Protected files.
    ] {
        write(0, 1024 + offset, &u32::to_le_bytes(value));
    }
    for (offset, value) in [(54, u16::MAX), (56, 0xef53), (58, 1), (60, 1), (88, 256)] {
        write(0, 1024 + offset, &u16::to_le_bytes(value));
    }

    // The only group: its parts, what is free, and one directory.
    write(DESCRIPTORS, 0, &[BLOCK_MAP]);
    write(DESCRIPTORS, 4, &[INODE_MAP]);
    write(DESCRIPTORS, 8, &[TABLE]);
    for (offset, value) in [(12, BLOCKS - USED), (14, INODES - RESERVED), (16, 1)] {
        write(DESCRIPTORS, offset, &u16::to_le_bytes(value));
    }

    // Whatever lies behind the end counts as used.
    for (block, used, size) in [(BLOCK_MAP, USED, BLOCKS), (INODE_MAP, RESERVED, INODES)] {
        let mut map = [u8::MAX; BLOCK];
        for bit in used..size {
            map[usize::from(bit / 8)] &= !(1 << (bit % 8));
        }
        write(block, 0, &map);
    }

    // The root directory is inode 2, and has one block.
    let root = 256;
    for (offset, value) in [(0, 0o40755), (26, 2), (128, 32)] {
        write(TABLE, root + offset, &u16::to_le_bytes(value));
    }
    for (offset, value) in [(4, 4096), (28, 8), (40, ROOT.into())] {
        write(TABLE, root + offset, &u32::to_le_bytes(value));
    }

    // Each entry has an inode, its size, the size of its name and a type.
    write(ROOT, 0, &[2, 0, 0, 0, 12, 0, 1, 2, b'.']);
    write(ROOT, 12, &[2, 0, 0, 0, 0xf4, 0x0f, 2, 2, b'.', b'.']);
    image
}

fn status(what: &str, code: i32) -> Result<i32> {
    if code < 0 {
        return Err(format!("{what}: {}", io::Error::last_os_error()).into());
    }
    Ok(code)
}

/// Make `/protected/file` and return its digest: the algorithm, the size and
/// 32 bytes. There is none without the module `loop`.
pub(super) fn protect() -> Result<Option<[u8; 36]>> {
    const FREE: libc::c_ulong = 0x4c82;
    const SET_FILE: libc::c_ulong = 0x4c00;
    const ENABLE: libc::Ioctl = libc::_IOW::<[u32; 32]>(b'f' as u32, 0x85);
    const MEASURE: libc::Ioctl = libc::_IOWR::<u32>(b'f' as u32, 0x86);
    const SHA256: u32 = 1;
    if !Path::new("/dev/loop-control").try_exists()? {
        mount(c"devtmpfs", c"/dev")?;
    }
    let Ok(control) = File::options()
        .read(true)
        .write(true)
        .open("/dev/loop-control")
    else {
        return Ok(None);
    };
    fs::write("/files/disk", image())?;
    let backing = File::options().read(true).write(true).open("/files/disk")?;

    // SAFETY: The descriptors are open, and these calls take only numbers.
    let number = status("finding a loop device", unsafe {
        libc::ioctl(control.as_raw_fd(), FREE as _)
    })?;
    let path = format!("/dev/loop{number}\0");
    let device = File::options()
        .read(true)
        .write(true)
        .open(path.trim_end_matches('\0'))?;

    // SAFETY: As above.
    status("setting the loop device", unsafe {
        libc::ioctl(device.as_raw_fd(), SET_FILE as _, backing.as_raw_fd())
    })?;
    fs::create_dir_all("/protected")?;
    let source = CStr::from_bytes_with_nul(path.as_bytes())?.as_ptr();

    // SAFETY: All texts are live and end with a zero.
    status("mounting ext4", unsafe {
        let (to, kind) = (c"/protected".as_ptr(), c"ext4".as_ptr());
        libc::mount(source, to, kind, 0, std::ptr::null())
    })?;
    fs::write("/protected/file", b"protected")?;
    let file = File::open("/protected/file")?;

    // Version, algorithm and block size, without a salt or a signature.
    let mut settings = [0u32; 32];
    settings[..3].copy_from_slice(&[1, SHA256, 4096]);

    // SAFETY: The settings have the size of struct fsverity_enable_arg.
    status("protecting the file", unsafe {
        libc::ioctl(file.as_raw_fd(), ENABLE, settings.as_ptr())
    })?;
    let mut digest = [0; 36];
    digest[2..4].copy_from_slice(&32u16.to_ne_bytes());

    // SAFETY: The buffer has room for the size that it states.
    status("reading the digest", unsafe {
        libc::ioctl(file.as_raw_fd(), MEASURE, digest.as_mut_ptr())
    })?;
    Ok(Some(digest))
}
