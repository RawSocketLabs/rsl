//! Linux BPF UAPI. Use byte buffers with explicit offsets so even padding
//! and all inactive union members are initialized. Pointers borrow live
//! storage for one syscall. Keep each command beside its field assignments.

use std::ffi::{CStr, CString};
use std::io;
use std::num::NonZeroU32;
use std::ops::BitOr;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::image::Map;
use crate::loader::Sealed;
use crate::program::{Origin, ProbeScope, Rejection, Target, Verifier};
use crate::uapi::{AttachType, Command, MapType};

pub(crate) mod batch;
pub(crate) mod info;
pub(crate) mod link;
pub(crate) mod netlink;
pub(crate) mod packet;
pub(crate) mod query;
pub(crate) mod types;

/// Prefix of a Linux union `bpf_attr`, info structure or `perf_event_attr`.
/// All integer and pointer fields use native byte order.
pub(crate) struct Buffer<const N: usize>(pub(crate) [u8; N]);

impl<const N: usize> Buffer<N> {
    pub(crate) fn word(&self, at: usize) -> u32 {
        u32::from_ne_bytes(self.0[at..at + 4].try_into().expect("UAPI u32"))
    }

    pub(crate) fn wide(&self, at: usize) -> u64 {
        u64::from_ne_bytes(self.0[at..at + 8].try_into().expect("UAPI u64"))
    }

    pub(crate) fn put(&mut self, at: usize, value: u32) {
        self.0[at..at + 4].copy_from_slice(&value.to_ne_bytes());
    }

    pub(crate) fn put64(&mut self, at: usize, value: u64) {
        self.0[at..at + 8].copy_from_slice(&value.to_ne_bytes());
    }

    fn fd(&mut self, at: usize, fd: BorrowedFd<'_>) {
        self.put(at, u32::try_from(fd.as_raw_fd()).expect("live descriptor"));
    }

    /// Set the token of a command and the flag that says there is one.
    fn token(&mut self, flags: usize, at: usize, token: Option<BorrowedFd<'_>>) {
        const TOKEN: u32 = 1 << 16;
        if let Some(token) = token {
            self.put(flags, self.word(flags) | TOKEN);
            self.fd(at, token);
        }
    }

    // Linux reserves 16 bytes including the terminator. Logical names live
    // in the object, never key reuse or authorization on these short names.
    fn name(&mut self, at: usize, name: &str) {
        for (out, byte) in self.0[at..at + 15].iter_mut().zip(name.bytes()) {
            *out = if byte.is_ascii_alphanumeric() || b"_.".contains(&byte) {
                byte
            } else {
                b'_'
            };
        }
    }

    /// # Safety
    /// All fields, including nested pointer ranges, must meet the named
    /// command's ABI and remain live until the call returns.
    unsafe fn call(&mut self, command: u32) -> io::Result<i32> {
        // SAFETY: The command-specific contract is delegated to the caller.
        let result = unsafe { libc::syscall(libc::SYS_bpf, command, self.0.as_mut_ptr(), N) };
        syscall_result(result)
    }

    /// # Safety
    /// The contract of `call` applies. Success must return a fresh FD.
    unsafe fn open(&mut self, command: u32) -> io::Result<OwnedFd> {
        // SAFETY: The caller selected an FD-returning command.
        unsafe { owned(self.call(command)?) }
    }

    /// Like [`open`](Self::open), with the attributes that all commands share.
    ///
    /// # Safety
    /// As for `open`. The contract of `call` applies to `common` too.
    unsafe fn open_with<const M: usize>(
        &mut self,
        command: u32,
        common: &mut Buffer<M>,
    ) -> io::Result<OwnedFd> {
        // SAFETY: The command-specific contract is delegated to the caller.
        let result = unsafe {
            libc::syscall(
                libc::SYS_bpf,
                command,
                self.0.as_mut_ptr(),
                N,
                common.0.as_mut_ptr(),
                M,
            )
        };

        // SAFETY: The caller selected an FD-returning command.
        unsafe { owned(syscall_result(result)?) }
    }
}

/// Take a new descriptor.
///
/// # Safety
/// Nothing else owns it.
unsafe fn owned(fd: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: The caller passes a fresh descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };

    // Optional descriptors in bpf_attr use zero for none. A process that
    // closed its standard input can get it, and a clone starts at three.
    if fd.as_raw_fd() == 0 {
        fd.try_clone()
    } else {
        Ok(fd)
    }
}

fn syscall_result(result: libc::c_long) -> io::Result<i32> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        i32::try_from(result).map_err(|_| io::Error::other("invalid syscall result"))
    }
}

/// An ID or index as the kernel's signed type. A value outside its range
/// becomes one that does not exist, never the negative `any`.
pub(crate) fn signed(number: u32) -> i32 {
    i32::try_from(number).unwrap_or(i32::MAX)
}

pub(crate) fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

fn length(size: usize) -> io::Result<u32> {
    u32::try_from(size).map_err(|_| invalid("BPF buffer too large"))
}

fn path_string(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| invalid("NUL in pin path"))
}

pub(crate) fn pin(fd: BorrowedFd<'_>, path: &Path) -> io::Result<()> {
    let name = path_string(path)?;
    let mut attr = Buffer([0; 16]);
    attr.put64(0, name.as_ptr() as u64);
    attr.fd(8, fd);

    // SAFETY: BPF_OBJ_PIN borrows the live C string and FD for this call.
    unsafe { attr.call(Command::ObjPin.number()) }.map(|_| ())
}

/// `BPF_OBJ_GET` accepts several unrelated kernel object families, all of
/// which have overlapping info prefixes. Check the actual FD first.
pub(crate) fn pinned(path: &Path, field: &str) -> io::Result<OwnedFd> {
    open_pin(path, field, 0)
}

// BPF_F_RDONLY and BPF_F_WRONLY apply to the calling process's file
// descriptor. Linux strips them from bpf_map_info.map_flags. They must
// be requested again when opening a pin, unlike *_PROG restrictions.
pub(crate) const READ_ONLY: u32 = 1 << 3;
pub(crate) const WRITE_ONLY: u32 = 1 << 4;
const FILE_ACCESS: u32 = READ_ONLY | WRITE_ONLY;

pub(crate) fn pinned_map(path: &Path, flags: u32) -> io::Result<OwnedFd> {
    open_pin(path, "map_type:", flags & FILE_ACCESS)
}

pub(crate) fn map_flags(fd: BorrowedFd<'_>, permanent: u32) -> io::Result<u32> {
    // SAFETY: F_GETFL takes a live descriptor and no third argument.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    let access = match flags & libc::O_ACCMODE {
        libc::O_RDONLY => READ_ONLY,
        libc::O_WRONLY => WRITE_ONLY,
        libc::O_RDWR => 0,
        _ => return Err(invalid("invalid BPF map access mode")),
    };
    Ok((permanent & !FILE_ACCESS) | access)
}

fn open_pin(path: &Path, field: &str, flags: u32) -> io::Result<OwnedFd> {
    let name = path_string(path)?;
    let mut attr = Buffer([0; 16]);
    attr.put64(0, name.as_ptr() as u64);
    attr.put(12, flags);

    // SAFETY: BPF_OBJ_GET borrows the path and returns a fresh descriptor.
    let fd = unsafe { attr.open(Command::ObjGet.number()) }?;
    let fields = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()))?;
    if !fields.lines().any(|line| line.starts_with(field)) {
        return Err(invalid("unexpected BPF pin kind"));
    }
    Ok(fd)
}

pub(crate) fn info<const N: usize>(fd: BorrowedFd<'_>, min: u32) -> io::Result<(Buffer<N>, u32)> {
    let mut data = Buffer([0; N]);
    let mut attr = Buffer([0; 16]);
    attr.fd(0, fd);
    attr.put(4, length(N)?);
    attr.put64(8, data.0.as_mut_ptr() as u64);

    // SAFETY: BPF_OBJ_GET_INFO_BY_FD can write N bytes. The all-zero
    // input requests no indirect data, regardless of descriptor type.
    unsafe { attr.call(Command::ObjGetInfoByFd.number()) }?;
    let written = attr.word(4);
    if written < min || written as usize > N {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short BPF info"));
    }
    Ok((data, written))
}

/// Make a token from the root of a BPF file system.
pub(crate) fn token(bpffs: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    let mut attr = Buffer([0; 8]);
    attr.fd(4, bpffs);

    // SAFETY: BPF_TOKEN_CREATE reads a live descriptor and returns a new one.
    unsafe { attr.open(Command::TokenCreate.number()) }
}

/// Pack `BPF_MAP_CREATE` attributes at Linux UAPI `struct bpf_attr` offsets.
fn map_create_attr(
    name: &str,
    map: &Map,
    btf: Option<BorrowedFd<'_>>,
    inner: Option<BorrowedFd<'_>>,
    owner: Option<&[u8; 32]>,
    token: Option<BorrowedFd<'_>>,
) -> io::Result<Buffer<96>> {
    let mut attr = Buffer([0; 96]);
    let layout = map.layout;
    attr.put(0, layout.kind); // map_type
    attr.put(4, layout.key_size); // key_size
    attr.put(8, layout.value_size); // value_size
    attr.put(12, layout.max_entries); // max_entries
    attr.put(16, layout.flags); // map_flags
    if let Some(inner) = inner {
        attr.fd(20, inner); // inner_map_fd
    }
    attr.put(24, map.numa_node); // numa_node
    attr.name(28, name); // map_name[16]
    attr.put(44, map.interface.map_or(0, NonZeroU32::get)); // map_ifindex
    attr.put64(64, map.extra); // map_extra
    attr.token(16, 76, token); // map_token_fd

    // Linux refuses type information for a map in hardware.
    if map.types != [0; 2] && map.interface.is_none() {
        attr.fd(48, btf.ok_or_else(|| invalid("missing BTF descriptor"))?); // btf_fd
        attr.put(52, map.types[0]); // btf_key_type_id
        attr.put(56, map.types[1]); // btf_value_type_id
    }

    if let Some(owner) = owner {
        attr.put64(80, owner.as_ptr() as u64); // excl_prog_hash
        attr.put(88, length(owner.len())?); // excl_prog_hash_size
    }
    Ok(attr)
}

/// A map of maps takes a map of its inner layout as an example.
pub(crate) fn create(
    name: &str,
    map: &Map,
    btf: Option<&OwnedFd>,
    inner: Option<BorrowedFd<'_>>,
    owner: Option<&[u8; 32]>,
    token: Option<BorrowedFd<'_>>,
) -> Result<OwnedFd, Rejection> {
    let mut attr = map_create_attr(name, map, btf.map(AsFd::as_fd), inner, owner, token)?;

    // SAFETY: BPF_MAP_CREATE reads scalar attributes and the live hash of a
    // program, and returns a new FD.
    unsafe { attr.open(Command::MapCreate.number()) }.or_else(|source| explained(&mut attr, source))
}

/// Create a map again, after `source`, to learn from Linux what is wrong with
/// it. Versions before 7.2 refuse the question, which leaves the log empty.
fn explained(attr: &mut Buffer<96>, source: io::Error) -> Result<OwnedFd, Rejection> {
    // BPF_MAP_CREATE with the flag BPF_COMMON_ATTRS.
    const LOGGED: u32 = 1 << 16;
    if source.raw_os_error() != Some(libc::EINVAL) {
        return Err(source.into());
    }

    // struct bpf_common_attr.
    let mut log = [0; 1024];
    let mut common = Buffer([0; 24]);
    common.put64(0, log.as_mut_ptr() as u64);
    common.put(8, length(log.len())?);
    common.put(12, 1);

    // SAFETY: Linux reads both initialized buffers and writes to the live log
    // and to how long it is. Success returns a new descriptor.
    unsafe { attr.open_with(LOGGED, &mut common) }.map_err(|_| Rejection {
        source,
        log: text(&log),
    })
}

/// A map whose one value is a structure of kernel callbacks. Without `link`,
/// storing the value registers it.
pub(crate) fn create_structure(
    name: &str,
    size: u32,
    value: u32,
    btf: &OwnedFd,
    module: Option<BorrowedFd<'_>>,
    link: bool,
    token: Option<BorrowedFd<'_>>,
) -> io::Result<OwnedFd> {
    const LINK: u32 = 1 << 13;
    const MODULE_TYPES: u32 = 1 << 15;
    let mut attr = Buffer([0; 80]);
    attr.put(0, MapType::StructOps.number());
    attr.put(4, 4);
    attr.put(8, size);
    attr.put(12, 1);
    let link = if link { LINK } else { 0 };
    attr.put(16, link | module.map_or(0, |_| MODULE_TYPES));
    attr.name(28, name);
    attr.fd(48, btf.as_fd());
    attr.put(60, value);
    if let Some(module) = module {
        attr.fd(72, module);
    }
    attr.token(16, 76, token);

    // SAFETY: BPF_MAP_CREATE uses scalar attributes and returns a new FD.
    unsafe { attr.open(Command::MapCreate.number()) }
}

/// Tell the kernel functions that a program calls which structure it means.
pub(crate) fn associate(program: BorrowedFd<'_>, structure: BorrowedFd<'_>) -> io::Result<()> {
    let mut attr = Buffer([0; 12]);
    attr.fd(0, structure);
    attr.fd(4, program);

    // SAFETY: BPF_PROG_ASSOC_STRUCT_OPS reads two live descriptors.
    unsafe { attr.call(Command::ProgAssocStructOps.number()) }.map(|_| ())
}

/// SHA-256 of the contents of an array.
pub(crate) fn map_hash(fd: BorrowedFd<'_>) -> io::Result<[u8; 32]> {
    let mut hash = [0; 32];

    // struct bpf_map_info asks and answers in the same place.
    let mut data = Buffer([0; 104]);
    data.put64(88, hash.as_mut_ptr() as u64);
    data.put(96, length(hash.len())?);
    let mut attr = Buffer([0; 16]);
    attr.fd(0, fd);
    attr.put(4, length(data.0.len())?);
    attr.put64(8, data.0.as_mut_ptr() as u64);

    // SAFETY: BPF_OBJ_GET_INFO_BY_FD writes the 104 bytes of `data` and the 32
    // of `hash` at most, and both live for the call. The caller passes a map,
    // for which these fields mean the hash.
    match unsafe { attr.call(Command::ObjGetInfoByFd.number()) } {
        Ok(_) => Ok(hash),
        // An older kernel does not know the fields that ask for the hash.
        Err(error) if error.raw_os_error() == Some(libc::E2BIG) => {
            Err(io::ErrorKind::Unsupported.into())
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn freeze(fd: BorrowedFd<'_>) -> io::Result<()> {
    let mut attr = Buffer([0; 8]);
    attr.fd(0, fd);

    // SAFETY: BPF_MAP_FREEZE requires only the descriptor.
    unsafe { attr.call(Command::MapFreeze.number()) }.map(|_| ())
}

fn element(fd: BorrowedFd<'_>, key: &[u8]) -> Buffer<32> {
    let mut attr = Buffer([0; 32]);
    attr.fd(0, fd);
    // A map without keys takes no address, not even one of nothing.
    if !key.is_empty() {
        attr.put64(8, key.as_ptr() as u64);
    }
    attr
}

/// Size check for per-CPU lookups. The raw Linux syscall, unlike the
/// libc wrapper, returns the number of mask bytes written on success.
/// A short input is rejected even if the thread can run on only one CPU.
pub(crate) fn affinity(mask: &mut [u64]) -> io::Result<usize> {
    let size = length(std::mem::size_of_val(mask))?;

    // SAFETY: PID zero selects the calling thread. The word-aligned
    // writable mask has exactly the byte capacity supplied to Linux.
    let status = unsafe { libc::syscall(libc::SYS_sched_getaffinity, 0, size, mask.as_mut_ptr()) };
    Ok(usize::try_from(syscall_result(status)?).expect("nonnegative syscall result"))
}

/// # Safety
/// The key and output must match this map's actual kernel widths. A
/// per-CPU map needs one value with `BPF_F_CPU`. With zero flags it
/// needs one slot per possible CPU (including offline CPUs), with the
/// value size rounded up to a multiple of eight bytes for the stride.
pub(crate) unsafe fn lookup(
    fd: BorrowedFd<'_>,
    key: &[u8],
    out: &mut [u8],
    flags: u64,
) -> io::Result<()> {
    let mut attr = element(fd, key);
    attr.put64(16, out.as_mut_ptr() as u64);
    attr.put64(24, flags);

    // SAFETY: BPF_MAP_LOOKUP_ELEM uses the checked key and output buffers.
    unsafe { attr.call(Command::MapLookupElem.number()) }.map(|_| ())
}

/// An error number that Linux has for itself, without a name in user space.
const ENOTSUPP: i32 = 524;

/// Name the error for a map without some command.
fn explain(error: io::Error) -> io::Error {
    match error.raw_os_error() {
        Some(ENOTSUPP) => io::Error::new(
            io::ErrorKind::Unsupported,
            "Linux has no such operation for this map",
        ),
        _ => error,
    }
}

/// Copy and remove a value.
///
/// # Safety
/// The key and output must match this map's actual kernel widths, as for
/// [`lookup`] with zero flags. `flags` is zero or `BPF_F_LOCK`, which changes
/// no width.
pub(crate) unsafe fn take(
    fd: BorrowedFd<'_>,
    key: &[u8],
    out: &mut [u8],
    flags: u64,
) -> io::Result<()> {
    let mut attr = element(fd, key);
    attr.put64(16, out.as_mut_ptr() as u64);
    attr.put64(24, flags);

    // SAFETY: BPF_MAP_LOOKUP_AND_DELETE_ELEM uses the checked buffers.
    unsafe { attr.call(Command::MapLookupAndDeleteElem.number()) }
        .map(|_| ())
        .map_err(explain)
}

/// # Safety
/// Both slices must match the map's actual kernel ABI, including any
/// special map-specific value representation.
pub(crate) unsafe fn update(
    fd: BorrowedFd<'_>,
    key: &[u8],
    value: &[u8],
    flags: u64,
) -> io::Result<()> {
    let mut attr = element(fd, key);
    attr.put64(16, value.as_ptr() as u64);
    attr.put64(24, flags);

    // SAFETY: BPF_MAP_UPDATE_ELEM reads both live ranges synchronously.
    unsafe { attr.call(Command::MapUpdateElem.number()) }.map(|_| ())
}

/// # Safety
/// This must be a hash, prefix, storage or stack trace map. Both the optional
/// input and the output must match this descriptor's kernel key width.
pub(crate) unsafe fn next_key(
    fd: BorrowedFd<'_>,
    previous: Option<&[u8]>,
    out: &mut [u8],
) -> io::Result<()> {
    let mut attr = Buffer([0; 24]);
    attr.fd(0, fd);
    if let Some(key) = previous {
        attr.put64(8, key.as_ptr() as u64);
    }
    attr.put64(16, out.as_mut_ptr() as u64);

    // SAFETY: BPF_MAP_GET_NEXT_KEY reads the optional key and writes
    // one key into the separate output slice before returning.
    unsafe { attr.call(Command::MapGetNextKey.number()) }.map(|_| ())
}

/// # Safety
/// The key must match this map's kernel width.
pub(crate) unsafe fn delete(fd: BorrowedFd<'_>, key: &[u8]) -> io::Result<()> {
    // SAFETY: BPF_MAP_DELETE_ELEM reads only the validated key.
    unsafe { element(fd, key).call(Command::MapDeleteElem.number()) }.map(|_| ())
}

/// Verify again when a signal has stopped the kernel, up to four times.
///
/// The verifier gives up with `EAGAIN` as soon as a signal is pending. The
/// signal is handled when the call returns.
fn undisturbed<T>(mut load: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 0..4 {
        match load() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            result => return result,
        }
    }
    load()
}

/// Whether the verifier writes about a refusal: a mistake, a program that is
/// too complex for it, or a contradiction in what it knows.
fn has_reason(error: &io::Error) -> bool {
    let code = error.raw_os_error();
    matches!(
        code,
        Some(libc::EINVAL | libc::EACCES | libc::E2BIG | libc::EFAULT)
    )
}

/// Ask for diagnostics on failure only. Bound both log memory and retries.
fn verified(mut load: impl FnMut(&mut [u8]) -> io::Result<OwnedFd>) -> Result<OwnedFd, Rejection> {
    let mut load = |log: &mut [u8]| undisturbed(|| load(log));
    let source = match load(&mut []) {
        Err(error) if has_reason(&error) => error,
        result => {
            return result.map_err(|source| Rejection {
                source,
                log: String::new(),
            });
        }
    };
    let mut log = vec![0; 256 << 10];
    if let Ok(fd) = load(&mut log) {
        return Ok(fd);
    }
    Err(Rejection {
        source,
        log: text(&log),
    })
}

/// Most room for a requested log. Linux takes no more than 1 GiB.
const MAX_LOG: usize = 256 << 20;

/// Load with room for a whole log, and return it. Linux refuses even a good
/// program if its log does not fit. Beyond `most` bytes, this returns the end
/// of the log and asks for the verdict alone.
fn logged<T>(
    most: usize,
    mut load: impl FnMut(&mut [u8]) -> io::Result<T>,
) -> Result<(T, String), Rejection> {
    let mut load = |log: &mut [u8]| undisturbed(|| load(log));
    let mut size = most.min(1 << 20);
    loop {
        let mut log = vec![0; size];
        let result = match load(&mut log) {
            Err(error) if error.raw_os_error() == Some(libc::ENOSPC) => {
                if size < most {
                    size = most.min(size * 4);
                    continue;
                }
                load(&mut [])
            }
            result => result,
        };
        let log = text(&log);
        return match result {
            Ok(program) => Ok((program, log)),
            Err(source) => Err(Rejection { source, log }),
        };
    }
}

/// What Linux wrote to a log, up to the first NUL.
fn text(log: &[u8]) -> String {
    let end = log.iter().position(|&b| b == 0).unwrap_or(log.len());
    String::from_utf8_lossy(&log[..end]).trim_end().to_owned()
}

pub(crate) fn load_types(
    bytes: &[u8],
    token: Option<BorrowedFd<'_>>,
) -> Result<OwnedFd, Rejection> {
    verified(|log| {
        let mut attr = Buffer([0; 40]);
        attr.token(32, 36, token);
        attr.put64(0, bytes.as_ptr() as u64);
        attr.put(16, length(bytes.len())?);
        if !log.is_empty() {
            attr.put64(8, log.as_mut_ptr() as u64);
            attr.put(20, length(log.len())?);
            attr.put(24, 1);
        }

        // SAFETY: BPF_BTF_LOAD reads the specified bytes, optionally
        // writes to the separate log, and returns a new BTF descriptor.
        unsafe { attr.open(Command::BtfLoad.number()) }
    })
}

/// Fields set by a validated hook and a linked program.
pub(crate) struct Load<'a> {
    /// Kind of program and what it attaches to.
    pub target: Target,

    /// Logical symbol name.
    pub name: &'a str,

    /// Object's explicit license.
    pub license: &'a CStr,

    /// Bytecode after descriptor substitution.
    pub code: &'a [u8],

    /// Object BTF for optional function records.
    pub types: Option<&'a OwnedFd>,

    /// Pairs of instruction index and BTF type ID.
    pub functions: &'a [[u32; 2]],

    /// Instruction index, file name, text and place of source lines. There are
    /// none without records of functions.
    pub lines: &'a [[u32; 4]],

    /// Type information of modules whose functions the program calls, by the
    /// offset field of the calls. Zero stands for the kernel's own. A program
    /// with a signature has the maps here that its instructions number.
    pub descriptors: &'a [RawFd],

    /// The signature, if there is one.
    pub sealed: Option<&'a Sealed>,

    /// How to check it and what to write.
    pub verifier: Verifier,

    /// Permission to load the program in a user namespace.
    pub token: Option<BorrowedFd<'a>>,
}

/// Pack `BPF_PROG_LOAD` attributes at Linux UAPI `struct bpf_attr` offsets.
fn prog_load_attr(
    prog: &Load<'_>,
    owner: Option<BorrowedFd<'_>>,
    log: &mut [u8],
) -> io::Result<Buffer<168>> {
    let target = &prog.target;
    let mut attr = Buffer([0; 168]);
    attr.put(0, target.kind.number()); // prog_type
    attr.put(4, length(prog.code.len() / 8)?); // insn_cnt
    attr.put64(8, prog.code.as_ptr() as u64); // insns
    attr.put64(16, prog.license.as_ptr() as u64); // license
    if !log.is_empty() {
        attr.put(24, prog.verifier.level()); // log_level
        attr.put(28, length(log.len())?); // log_size
        attr.put64(32, log.as_mut_ptr() as u64); // log_buf
    }
    attr.put(44, target.flags.bitor(prog.verifier.flags())); // prog_flags
    attr.token(44, 144, prog.token); // prog_token_fd
    attr.name(48, prog.name); // prog_name[16]
    attr.put(64, target.interface); // prog_ifindex
    attr.put(68, target.attach); // expected_attach_type
    if !prog.functions.is_empty() {
        attr.fd(
            72,
            prog.types
                .ok_or_else(|| invalid("missing program BTF"))?
                .as_fd(),
        ); // prog_btf_fd
        attr.put(76, 8); // func_info_rec_size
        attr.put64(80, prog.functions.as_ptr() as u64); // func_info
        attr.put(88, length(prog.functions.len())?); // func_info_cnt
        attr.put(92, 16); // line_info_rec_size
        attr.put64(96, prog.lines.as_ptr() as u64); // line_info
        attr.put(104, length(prog.lines.len())?); // line_info_cnt
    }
    attr.put(108, target.type_id); // attach_btf_id
    if let Some(owner) = owner {
        attr.fd(112, owner); // attach_prog_fd / attach_btf_obj_fd
    }

    if let Some(sealed) = prog.sealed {
        attr.put64(152, sealed.signature.as_ptr() as u64); // signature
        attr.put(160, length(sealed.signature.len())?); // signature_size
        attr.put(164, sealed.keyring); // keyring_id
        attr.put(148, length(prog.descriptors.len())?); // fd_array_cnt
    }
    if prog
        .sealed
        .map_or(prog.descriptors.len() > 1, |_| !prog.descriptors.is_empty())
    {
        attr.put64(120, prog.descriptors.as_ptr() as u64); // fd_array
    }
    Ok(attr)
}

/// Load a program. The log is empty unless one was requested.
pub(crate) fn verify(prog: &Load<'_>) -> Result<(OwnedFd, String), Rejection> {
    let target = &prog.target;
    let load = |log: &mut [u8]| {
        // The kernel wants a descriptor of whatever holds the target.
        let owner = match target.origin {
            Origin::Kernel => None,
            Origin::Module(id) => Some(types::by_id(id, prog.token)?),
            Origin::Program(id) => Some(query::open(query::Kind::Program, id)?),
        };
        let mut attr = prog_load_attr(prog, owner.as_ref().map(AsFd::as_fd), log)?;

        // SAFETY: BPF_PROG_LOAD reads complete eight-byte instruction,
        // function and line records, the C string and the signature, and those
        // descriptors that a call refers to or that are counted. It writes only to the log and, in the buffer of
        // the attributes, how long the log is.
        unsafe { attr.open(Command::ProgLoad.number()) }
    };
    if prog.verifier.is_logged() {
        logged(MAX_LOG, load)
    } else {
        Ok((verified(load)?, String::new()))
    }
}

/// The perf ABI overloads config1 and config2 for each event source.
pub(crate) enum Event<'a> {
    /// An overflow of a hardware or software counter.
    Sample(crate::program::Sampling),

    /// Room for the events that a program sends on one CPU.
    Output(u32),

    /// A counter for everything that runs on one CPU.
    Count(crate::program::Counter, u32),

    /// Tracefs event ID, on CPU zero.
    Tracepoint(u32),

    /// A kernel instruction, on CPU zero.
    Kernel {
        /// Dynamic kprobe PMU ID.
        pmu: u32,

        /// Return from the function instead of its start.
        returns: bool,

        /// Function name.
        symbol: &'a CStr,

        /// Bytes after the start of the function.
        offset: u64,
    },

    /// A task event across CPUs. Uprobes dispatch by address space.
    User {
        /// Dynamic uprobe PMU ID.
        pmu: u32,

        /// Return selector and optional reference counter.
        config: u64,

        /// Path through the still-open executable descriptor.
        path: &'a CStr,

        /// Instruction offset in that file.
        offset: u64,

        /// Processes that can trigger the event.
        scope: ProbeScope,
    },
}

/// The C bitfields of `perf_event_attr`: flags of one bit, numbered from the
/// first, and `precise_ip`, which has bits 15 and 16. Big-endian machines
/// count the fields from the highest bit, but keep the order inside of each.
fn bitfields(flags: u64, precision: u64, big: bool) -> u64 {
    if big {
        flags.reverse_bits() | (precision << 47)
    } else {
        flags | (precision << 15)
    }
}

impl Event<'_> {
    fn encode(&self) -> (Buffer<80>, i32, i32) {
        let mut event = Buffer([0; 80]); // PERF_ATTR_SIZE_VER2
        event.put(4, 80);
        let mut scope = (-1, 0);
        match *self {
            Self::Sample(sampling) => {
                let (kind, config, interval, flags) = sampling.attributes();
                event.put(0, kind);
                event.put64(8, config);
                event.put64(16, interval);

                let precision = sampling.precision();
                let big = cfg!(target_endian = "big");
                event.put64(40, bitfields(flags, precision, big));
                let mut record = 0;
                if precision != 0 {
                    record |= 1 << 5; // PERF_SAMPLE_CALLCHAIN
                }
                if let Some(filter) = sampling.branch_filter() {
                    record |= 1 << 11; // PERF_SAMPLE_BRANCH_STACK
                    event.put64(72, filter);
                }
                event.put64(24, record);
                let [config1, config2] = sampling.words();
                event.put64(56, config1);
                event.put64(64, config2);
                if let Some(watched) = sampling.watched() {
                    event.put(52, watched.access);
                    event.put64(56, watched.address);
                    event.put64(64, watched.bytes);
                }
                let (thread, cpu) = sampling.scope().perf();
                return (event, thread, cpu);
            }
            Self::Count(counter, cpu) => {
                let (kind, config) = counter.code();
                event.put(0, kind);
                event.put64(8, config);
                return (event, -1, signed(cpu));
            }
            Self::Output(cpu) => {
                event.put(0, 1); // PERF_TYPE_SOFTWARE
                event.put64(8, 10); // PERF_COUNT_SW_BPF_OUTPUT
                scope = (-1, signed(cpu));
            }
            Self::Tracepoint(id) => {
                event.put(0, 2);
                event.put64(8, u64::from(id));
            }
            Self::Kernel {
                pmu,
                returns,
                symbol,
                offset,
            } => {
                event.put(0, pmu);
                event.put64(8, u64::from(returns));
                event.put64(56, symbol.as_ptr() as u64);
                event.put64(64, offset);
            }
            Self::User {
                pmu,
                config,
                path,
                offset,
                scope: processes,
            } => {
                event.put(0, pmu);
                event.put64(8, config);
                event.put64(56, path.as_ptr() as u64);
                event.put64(64, offset);
                scope = processes.perf();
            }
        }
        event.put64(16, 1); // sample_period
        event.put64(24, 1 << 10); // PERF_SAMPLE_RAW
        event.put(48, 1); // wakeup_events
        (event, scope.0, scope.1)
    }
}

/// Open a perf event.
pub(crate) fn perf_event(source: &Event<'_>) -> io::Result<OwnedFd> {
    let (mut event, pid, cpu) = source.encode();

    // SAFETY: perf_event_open reads at most the advertised prefix and
    // optional symbol/path borrowed from source. Success returns a fresh FD.
    unsafe {
        let raw = libc::syscall(
            libc::SYS_perf_event_open,
            event.0.as_mut_ptr(),
            pid,
            cpu,
            -1i32,
            8u32,
        );
        Ok(OwnedFd::from_raw_fd(syscall_result(raw)?))
    }
}

/// Open a perf event and retain it through a BPF link.
pub(crate) fn perf(fd: BorrowedFd<'_>, source: &Event<'_>, cookie: u64) -> io::Result<OwnedFd> {
    let perf = perf_event(source)?;

    // The link keeps the event. Our own descriptor can close either way.
    let target = link::Target::Descriptor(perf.as_fd());
    link::create(
        fd,
        target,
        AttachType::PerfEvent,
        0,
        link::Details::Cookie(cookie),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_grows_until_it_fits() {
        let code = io::Error::from_raw_os_error;

        // Runs that write `need` bytes and end with `verdict`.
        let run = |need: usize, verdict: Option<i32>| {
            let mut sizes = Vec::new();
            let result = logged(5 << 20, |log| {
                sizes.push(log.len());
                log.fill(b'x');
                if !log.is_empty() && log.len() < need {
                    return Err(code(libc::ENOSPC));
                }
                if let Some(end) = log.get_mut(need) {
                    *end = 0;
                }
                verdict.map_or(Ok(()), |verdict| Err(code(verdict)))
            });
            (sizes, result)
        };
        let (sizes, result) = run(10, None);
        assert_eq!(sizes, [1 << 20]);
        assert_eq!(result.unwrap().1.len(), 10);

        let (sizes, result) = run(3 << 20, Some(libc::EACCES));
        assert_eq!(sizes, [1 << 20, 4 << 20]);
        let refused = result.unwrap_err();
        assert_eq!(refused.source.raw_os_error(), Some(libc::EACCES));
        assert_eq!(refused.log.len(), 3 << 20);

        // The verdict counts, although the log never fits.
        for verdict in [None, Some(libc::EINVAL)] {
            let (sizes, result) = run(6 << 20, verdict);
            assert_eq!(sizes, [1 << 20, 4 << 20, 5 << 20, 0]);
            let (seen, log) = match result {
                Ok(((), log)) => (None, log),
                Err(refused) => (refused.source.raw_os_error(), refused.log),
            };
            assert_eq!((seen, log.len()), (verdict, 5 << 20));
        }
    }

    #[test]
    fn a_signal_only_delays_verification() {
        for (signals, calls) in [(0, 1), (4, 5), (9, 5)] {
            let mut called = 0;
            let result = undisturbed(|| {
                called += 1;
                if called > signals {
                    return Ok(());
                }
                Err(io::Error::from_raw_os_error(libc::EAGAIN))
            });
            assert_eq!((result.is_ok(), called), (signals < 5, calls));
        }

        // The kernel's own verdict is final.
        let mut called = 0;
        let refused = undisturbed(|| {
            called += 1;
            Err::<(), _>(io::Error::from_raw_os_error(libc::EACCES))
        });
        assert_eq!((refused.is_err(), called), (true, 1));
    }

    #[test]
    fn periodic_sample_encoding_does_not_request_a_perf_data_ring() {
        use crate::program::{Counter, Sampling};
        let sampling = Sampling::frequency(Counter::CpuClock, 101).unwrap();
        let (event, pid, cpu) = Event::Sample(sampling).encode();
        assert_eq!((pid, cpu), (0, -1));
        assert_eq!((event.word(0), event.word(4), event.wide(8)), (1, 80, 0));
        assert_eq!((event.wide(16), event.wide(24)), (101, 0));
        let flags = if cfg!(target_endian = "little") {
            0x460
        } else {
            0x460u64.reverse_bits()
        };
        assert_eq!(event.wide(40), flags);
        assert_eq!(event.word(48), 0);
        assert_eq!(event.wide(72), 0);
    }

    #[test]
    fn a_watchpoint_names_its_memory_and_reports_each_use() {
        use crate::program::{Access, Sampling};
        let watch = Sampling::watch(Access::ReadOrWrite, 0x1234_5678_9000, 8);
        let (event, pid, cpu) = Event::Sample(watch).encode();
        assert_eq!((pid, cpu), (0, -1));
        assert_eq!((event.word(0), event.wide(8), event.wide(16)), (5, 0, 1));
        assert_eq!((event.word(48), event.word(52)), (0, 3));
        assert_eq!((event.wide(56), event.wide(64)), (0x1234_5678_9000, 8));
    }

    #[test]
    fn a_precise_sample_has_a_call_chain_and_its_settings() {
        use crate::program::{Branches, Counter, Sampling, Skid};
        let sampling = Sampling::period(Counter::Cycles, 7)
            .unwrap()
            .precise(Skid::Constant)
            .settings(3, 1);
        let (event, ..) = Event::Sample(sampling).encode();
        let big = cfg!(target_endian = "big");
        assert_eq!(event.wide(40), bitfields(0x60, 1, big));
        assert_eq!((event.wide(24), event.word(52)), (0x20, 0));
        assert_eq!((event.wide(56), event.wide(64)), (3, 1));
        let (event, ..) = Event::Sample(sampling.branches(Branches::ANY)).encode();
        assert_eq!(event.wide(24), 0x820);
    }

    #[test]
    fn big_endian_bitfields_start_at_the_highest_bit() {
        assert_eq!(bitfields(0x60, 1, false), 0x8060);
        assert_eq!(bitfields(0x60, 2, false), 0x1_0060);
        assert_eq!(bitfields(0x60, 1, true), 0x0600_8000_0000_0000);
        assert_eq!(bitfields(0x60, 2, true), 0x0601_0000_0000_0000);
    }

    #[test]
    fn recorded_branches_need_a_sample_type_and_a_filter() {
        use crate::program::{Branches, Counter, Sampling};
        let sampling = Sampling::period(Counter::Cycles, 7)
            .unwrap()
            .branches(Branches::CALLS.and(Branches::KINDS));
        let (event, ..) = Event::Sample(sampling).encode();
        assert_eq!((event.word(0), event.word(4), event.wide(8)), (0, 80, 0));
        assert_eq!((event.wide(16), event.wide(24)), (7, 0x800));
        assert_eq!(event.wide(72), 0x1_0010);
    }

    #[test]
    fn event_sources_do_not_inherit_each_others_scope_or_union_fields() {
        let path = c"/proc/self/fd/9";
        let (event, pid, cpu) = Event::User {
            pmu: 17,
            config: 3 << 32,
            path,
            offset: 1 << 40,
            scope: ProbeScope::ThisProcess,
        }
        .encode();
        assert_eq!((pid, cpu), (0, -1));
        assert_eq!((event.word(0), event.word(4)), (17, 80));
        assert_eq!(event.wide(8), 3 << 32);
        assert_eq!(event.wide(40), 0);
        assert_eq!(event.wide(56), path.as_ptr() as u64);
        assert_eq!(event.wide(64), 1 << 40);
        for (source, kind, config) in [
            (Event::Tracepoint(77), 2, 77),
            (
                Event::Kernel {
                    pmu: 11,
                    returns: true,
                    symbol: c"work",
                    offset: 0,
                },
                11,
                1,
            ),
        ] {
            let (event, pid, cpu) = source.encode();
            assert_eq!((pid, cpu), (-1, 0));
            assert_eq!((event.word(0), event.wide(8)), (kind, config));
            assert_eq!(event.wide(64), 0);
        }
    }

    #[test]
    fn map_create_packs_every_uapi_offset() {
        use crate::image::MapSection;
        use crate::maps::Layout;

        // SAFETY: Distinct positive descriptor numbers for offset assertions only;
        // `map_create_attr` never calls a syscall.
        let btf = unsafe { BorrowedFd::borrow_raw(11) };
        let inner = unsafe { BorrowedFd::borrow_raw(12) };
        let token = unsafe { BorrowedFd::borrow_raw(13) };
        let owner = [0xab; 32];
        let mut map = Map::new(
            Layout {
                kind: MapType::Hash.number(),
                key_size: 4,
                value_size: 8,
                max_entries: 16,
                flags: 0x20,
            },
            MapSection::Maps,
        );
        map.numa_node = 3;
        map.types = [7, 9];
        map.extra = 0x1122_3344_5566_7788;

        let attr = map_create_attr(
            "sample_map",
            &map,
            Some(btf),
            Some(inner),
            Some(&owner),
            Some(token),
        )
        .unwrap();
        assert_eq!(attr.word(0), MapType::Hash.number()); // map_type
        assert_eq!(attr.word(4), 4); // key_size
        assert_eq!(attr.word(8), 8); // value_size
        assert_eq!(attr.word(12), 16); // max_entries
        assert_eq!(attr.word(16), 0x20 | (1 << 16)); // map_flags | BPF_F_TOKEN_FD
        assert_eq!(attr.word(20), 12); // inner_map_fd
        assert_eq!(attr.word(24), 3); // numa_node
        assert_eq!(&attr.0[28..38], b"sample_map"); // map_name
        assert_eq!(attr.0[38], 0);
        assert_eq!(attr.word(44), 0); // map_ifindex
        assert_eq!(attr.word(48), 11); // btf_fd
        assert_eq!(attr.word(52), 7); // btf_key_type_id
        assert_eq!(attr.word(56), 9); // btf_value_type_id
        assert_eq!(attr.wide(64), 0x1122_3344_5566_7788); // map_extra
        assert_eq!(attr.word(76), 13); // map_token_fd
        assert_eq!(attr.wide(80), owner.as_ptr() as u64); // excl_prog_hash
        assert_eq!(attr.word(88), 32); // excl_prog_hash_size

        // Hardware maps set map_ifindex and omit BTF fields.
        map.interface = NonZeroU32::new(5);
        let hw = map_create_attr("hw", &map, None, None, None, None).unwrap();
        assert_eq!(hw.word(44), 5);
        assert_eq!((hw.word(48), hw.word(52), hw.word(56)), (0, 0, 0));
    }

    #[test]
    fn prog_load_packs_every_uapi_offset() {
        use crate::uapi::ProgramType;
        use std::os::fd::AsFd;

        let code = [0x95u8, 0, 0, 0, 0, 0, 0, 0, 0x95, 0, 0, 0, 0, 0, 0, 0];
        let license = c"GPL";
        let functions = [[0u32, 42]];
        let lines = [[0u32, 1, 2, 1024]];
        let descriptors = [21 as RawFd, 22 as RawFd];
        let signature = [0x5au8; 64];
        let sealed = Sealed {
            code: Vec::new(),
            maps: Vec::new(),
            signature: signature.to_vec(),
            keyring: 77,
        };
        let mut log = [0u8; 256];
        let devnull = std::fs::File::open("/dev/null").unwrap();
        let types: OwnedFd = devnull.into();
        let types_fd = u32::try_from(types.as_fd().as_raw_fd()).unwrap();
        // SAFETY: Distinct positive descriptor numbers for offset assertions only;
        // `prog_load_attr` never calls a syscall.
        let owner = unsafe { BorrowedFd::borrow_raw(31) };
        let token = unsafe { BorrowedFd::borrow_raw(32) };

        let prog = Load {
            target: Target {
                kind: ProgramType::Tracing,
                attach: 24,
                flags: 0x10,
                interface: 4,
                type_id: 99,
                origin: Origin::Kernel,
            },
            name: "probe_entry",
            license,
            code: &code,
            types: Some(&types),
            functions: &functions,
            lines: &lines,
            descriptors: &descriptors,
            sealed: Some(&sealed),
            verifier: Verifier::default(),
            token: Some(token),
        };
        let attr = prog_load_attr(&prog, Some(owner), &mut log).unwrap();
        assert_eq!(attr.word(0), ProgramType::Tracing.number()); // prog_type
        assert_eq!(attr.word(4), 2); // insn_cnt
        assert_eq!(attr.wide(8), code.as_ptr() as u64); // insns
        assert_eq!(attr.wide(16), license.as_ptr() as u64); // license
        assert_eq!(attr.word(24), prog.verifier.level()); // log_level
        assert_eq!(attr.word(28), 256); // log_size
        assert_eq!(attr.wide(32), log.as_mut_ptr() as u64); // log_buf
        assert_eq!(attr.word(44), 0x10 | prog.verifier.flags() | (1 << 16)); // prog_flags | BPF_F_TOKEN_FD
        assert_eq!(&attr.0[48..59], b"probe_entry"); // prog_name
        assert_eq!(attr.0[59], 0);
        assert_eq!(attr.word(64), 4); // prog_ifindex
        assert_eq!(attr.word(68), 24); // expected_attach_type
        assert_eq!(attr.word(72), types_fd); // prog_btf_fd
        assert_eq!(attr.word(76), 8); // func_info_rec_size
        assert_eq!(attr.wide(80), functions.as_ptr() as u64); // func_info
        assert_eq!(attr.word(88), 1); // func_info_cnt
        assert_eq!(attr.word(92), 16); // line_info_rec_size
        assert_eq!(attr.wide(96), lines.as_ptr() as u64); // line_info
        assert_eq!(attr.word(104), 1); // line_info_cnt
        assert_eq!(attr.word(108), 99); // attach_btf_id
        assert_eq!(attr.word(112), 31); // attach_prog_fd / attach_btf_obj_fd
        assert_eq!(attr.wide(120), descriptors.as_ptr() as u64); // fd_array
        assert_eq!(attr.word(144), 32); // prog_token_fd
        assert_eq!(attr.word(148), 2); // fd_array_cnt
        assert_eq!(attr.wide(152), sealed.signature.as_ptr() as u64); // signature
        assert_eq!(attr.word(160), 64); // signature_size
        assert_eq!(attr.word(164), 77); // keyring_id
    }
}
