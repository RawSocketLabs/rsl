//! Commands that find objects and tell what they are.
//!
//! The kernel copies lists of varying length into buffers whose size it is
//! told. Each request starts from zeros, since a count without its buffer is
//! an error.

use std::io;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use super::link::Target;
use super::{Buffer, length};
use crate::uapi::{AttachType, Command, LinkType};

/// Longest path or name that the kernel copies, `PATH_MAX`.
const NAME: usize = 4096;

/// Attempts for a list that grows while it is read.
const ATTEMPTS: usize = 8;

/// Size of `struct bpf_prog_info` up to the last field used here.
const PROGRAM: usize = 232;

/// Size of `struct bpf_link_info`.
pub(crate) const LINK: usize = 64;

/// An error number that Linux has for itself, without a name in user space.
const ENOTSUPP: i32 = 524;

/// The kinds of object with an ID and a descriptor.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Kind {
    /// Loaded eBPF program.
    Program,

    /// Live eBPF map.
    Map,

    /// Attached eBPF link.
    Link,
}

impl Kind {
    /// The command for the next ID and the one that opens an ID.
    const fn commands(self) -> (u32, u32) {
        match self {
            Self::Program => (
                Command::ProgGetNextId.number(),
                Command::ProgGetFdById.number(),
            ),
            Self::Map => (
                Command::MapGetNextId.number(),
                Command::MapGetFdById.number(),
            ),
            Self::Link => (
                Command::LinkGetNextId.number(),
                Command::LinkGetFdById.number(),
            ),
        }
    }
}

/// The first ID above `id`.
pub(crate) fn next(kind: Kind, id: u32) -> io::Result<Option<NonZeroU32>> {
    let mut attr = Buffer([0; 16]);
    attr.put(0, id);

    // SAFETY: The *_GET_NEXT_ID commands read and write scalars.
    match unsafe { attr.call(kind.commands().0) } {
        Ok(_) => Ok(NonZeroU32::new(attr.word(4))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Open the object with this ID.
pub(crate) fn open(kind: Kind, id: u32) -> io::Result<OwnedFd> {
    open_with(kind, id, 0)
}

/// Open the object with this ID and flags, which only maps have.
pub(crate) fn open_with(kind: Kind, id: u32, flags: u32) -> io::Result<OwnedFd> {
    let mut attr = Buffer([0; 16]);
    attr.put(0, id);
    attr.put(8, flags);

    // SAFETY: The *_GET_FD_BY_ID commands read scalars and return a new FD.
    unsafe { attr.open(kind.commands().1) }
}

/// Read a list whose length only the kernel knows. `read` gets a capacity
/// and returns what fits, with the full length.
fn gather<T>(mut read: impl FnMut(usize) -> io::Result<(Vec<T>, usize)>) -> io::Result<Vec<T>> {
    let mut capacity = 0;
    for _ in 0..ATTEMPTS {
        let (mut items, total) = read(capacity)?;
        if total <= capacity {
            items.truncate(total);
            return Ok(items);
        }
        capacity = total;
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "the list kept growing while it was read",
    ))
}

/// `BPF_OBJ_GET_INFO_BY_FD` with pointers in the information.
///
/// # Safety
/// Each pointer in `data` must lead to writable memory of the size that
/// `data` states beside it, until the call returns.
unsafe fn info<const N: usize>(fd: BorrowedFd<'_>, data: &mut Buffer<N>) -> io::Result<()> {
    let mut attr = Buffer([0; 16]);
    attr.fd(0, fd);
    attr.put(4, length(N)?);
    attr.put64(8, data.0.as_mut_ptr() as u64);

    // SAFETY: The kernel writes at most N bytes here. The caller vouches for
    // the memory that they point to.
    unsafe { attr.call(Command::ObjGetInfoByFd.number()) }.map(|_| ())
}

/// IDs of the maps that a program uses.
pub(crate) fn maps(program: BorrowedFd<'_>) -> io::Result<Vec<u32>> {
    gather(|capacity| {
        let mut ids = vec![0u32; capacity];
        let mut data = Buffer([0; PROGRAM]);
        if capacity > 0 {
            data.put(52, length(capacity)?);
            data.put64(56, ids.as_mut_ptr() as u64);
        }

        // SAFETY: `ids` has room for the stated number of IDs.
        unsafe { info(program, &mut data) }?;
        Ok((ids, data.word(52) as usize))
    })
}

/// The source of a program: for each record the index of an instruction, the
/// offsets of a file name and of a line of text, and the place in the file. The
/// second part is the address of the native code, zero if Linux hides it.
pub(crate) fn lines(program: BorrowedFd<'_>) -> io::Result<Vec<([u32; 4], u64)>> {
    gather(|capacity| {
        let mut records = vec![[0u32; 4]; capacity];
        let mut addresses = vec![0u64; capacity];
        let mut data = Buffer([0; PROGRAM]);
        if capacity > 0 {
            data.put(148, length(capacity)?);
            data.put64(152, records.as_mut_ptr() as u64);
            data.put(172, 16);
            data.put(168, length(capacity)?);
            data.put64(160, addresses.as_mut_ptr() as u64);
            data.put(176, 8);
        }

        // SAFETY: Both lists have room for the stated number of records.
        unsafe { info(program, &mut data) }?;
        if data.word(20) == 0 {
            return Err(hidden());
        }
        let lines = records.into_iter().zip(addresses).collect();
        Ok((lines, data.word(148) as usize))
    })
}

/// The functions of a program, in lists of one length. Only the records can be
/// missing.
pub(crate) struct Functions {
    /// Where the native code starts, zero if Linux hides it.
    pub addresses: Vec<u64>,

    /// Bytes of native code, zero if Linux hides them or has none.
    pub sizes: Vec<u32>,

    /// Digests of the instructions.
    pub tags: Vec<[u8; 8]>,

    /// Index of the first instruction, and type ID.
    pub records: Vec<[u32; 2]>,
}

/// The functions of a program, whose number is fixed once it is loaded.
pub(crate) fn functions(program: BorrowedFd<'_>) -> io::Result<Functions> {
    let mut data = Buffer([0; PROGRAM]);

    // SAFETY: Without a count, the kernel follows no pointer.
    unsafe { info(program, &mut data) }?;
    let count = data.word(180);
    if data.word(20) == 0 || count == 0 {
        return Err(hidden());
    }
    let recorded = data.word(144);
    let mut found = Functions {
        addresses: vec![0; count as usize],
        sizes: vec![0; count as usize],
        tags: vec![[0; 8]; count as usize],
        records: vec![[0; 2]; recorded as usize],
    };
    let mut data = Buffer([0; PROGRAM]);
    data.put(104, count);
    data.put(108, count);
    data.put64(112, found.addresses.as_mut_ptr() as u64);
    data.put64(120, found.sizes.as_mut_ptr() as u64);
    data.put(132, 8);
    data.put64(136, found.records.as_mut_ptr() as u64);
    data.put(144, recorded);
    data.put(180, count);
    data.put64(184, found.tags.as_mut_ptr() as u64);

    // SAFETY: Each list has room for the number of entries beside its pointer.
    unsafe { info(program, &mut data) }?;
    Ok(found)
}

/// Every program has instructions, so a length of zero means this.
fn hidden() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "the kernel does not show the code of this program",
    )
}

/// Which code of a program to copy.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Code {
    /// BPF instructions after the verifier's changes.
    Translated,

    /// Instructions of the processor.
    Native,
}

/// Copy code of a program. Without permission, the kernel leaves out the
/// pointer or the length, not the whole answer.
pub(crate) fn code(program: BorrowedFd<'_>, code: Code) -> io::Result<Vec<u8>> {
    let (size_at, pointer_at) = match code {
        Code::Translated => (20, 32),
        Code::Native => (16, 24),
    };
    gather(|capacity| {
        let mut bytes = vec![0u8; capacity];
        let mut data = Buffer([0; PROGRAM]);
        if capacity > 0 {
            data.put(size_at, length(capacity)?);
            data.put64(pointer_at, bytes.as_mut_ptr() as u64);
        }

        // SAFETY: `bytes` has the stated size.
        unsafe { info(program, &mut data) }?;

        if (capacity > 0 && data.wide(pointer_at) == 0) || data.word(20) == 0 {
            return Err(hidden());
        }
        Ok((bytes, data.word(size_at) as usize))
    })
}

/// Where the information about one kind of link has pointers.
#[derive(Clone, Copy, Default)]
struct Lists {
    /// Offsets of a pointer to text and of its size.
    name: Option<(usize, usize)>,

    /// Offset of the number of places.
    count: Option<usize>,

    /// Offsets of pointers to one word for each place.
    words: [Option<usize>; 3],
}

impl Lists {
    /// The answer to a request without buffers says which of them apply.
    fn of(data: &Buffer<LINK>) -> Self {
        let (name, count, words) = match LinkType::from_number(data.word(0)) {
            Some(LinkType::RawTracePoint | LinkType::Iter) => (Some((16, 24)), None, [None; 3]),
            Some(LinkType::PerfEvent) if matches!(data.word(16), 1..=5) => {
                (Some((24, 32)), None, [None; 3])
            }
            Some(LinkType::KProbeMulti) => (None, Some(24), [Some(16), Some(40), None]),
            Some(LinkType::UProbeMulti) => {
                (Some((16, 48)), Some(52), [Some(24), Some(32), Some(40)])
            }
            Some(LinkType::TracingMulti) => (None, Some(20), [Some(32), Some(40), Some(48)]),
            _ => return Self::default(),
        };

        // An older kernel leaves the number of places at zero if it does not
        // know the list. Linux 6.8 has names whose size it does not tell.
        let count = count.filter(|&count| data.word(count) > 0);
        let sized = |&(_, size): &(usize, usize)| data.word(size) > 0;
        let perf = data.word(0) == LinkType::PerfEvent.number();
        Self {
            name: name.filter(|name| perf || count.is_some() || sized(name)),
            count,
            words,
        }
    }
}

/// Everything that the kernel tells about a link.
pub(crate) struct LinkAnswer {
    /// `struct bpf_link_info`.
    pub data: Buffer<LINK>,

    /// Its text, without the terminator.
    pub name: Vec<u8>,

    /// Its lists, in the order of [`Lists::of`].
    pub words: [Vec<u64>; 3],
}

/// The places of a link stay the same for as long as it exists, so two
/// requests are enough.
pub(crate) fn link(fd: BorrowedFd<'_>) -> io::Result<LinkAnswer> {
    let mut data = Buffer([0; LINK]);

    // SAFETY: There are no pointers in the request.
    unsafe { info(fd, &mut data) }?;
    let lists = Lists::of(&data);
    let mut name = Vec::new();
    let mut words = [Vec::new(), Vec::new(), Vec::new()];
    if lists.name.is_none() && lists.count.is_none() {
        return Ok(LinkAnswer { data, name, words });
    }

    let count = lists.count.map(|at| data.word(at));
    data = Buffer([0; LINK]);
    if let Some((pointer, size)) = lists.name {
        name = vec![0u8; NAME];
        data.put64(pointer, name.as_mut_ptr() as u64);
        data.put(size, length(NAME)?);
    }
    if let (Some(at), Some(count)) = (lists.count, count) {
        data.put(at, count);
        for (pointer, list) in lists.words.into_iter().zip(&mut words) {
            if let Some(pointer) = pointer {
                *list = vec![0u64; count as usize];
                data.put64(pointer, list.as_mut_ptr() as u64);
            }
        }
    }

    // SAFETY: Each buffer has the stated size. Places take at most 8 bytes.
    unsafe { info(fd, &mut data) }?;
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    name.truncate(end);
    Ok(LinkAnswer { data, name, words })
}

/// One program at a place, or one map with a structure.
pub(crate) struct Entry {
    /// ID of the program or map.
    pub id: u32,

    /// ID of the link, zero where the kernel does not tell it.
    pub link: u32,

    /// `BPF_F_ALLOW_*` of its security hook, zero for other hooks.
    pub flags: u32,
}

/// What `BPF_PROG_QUERY` found at one place.
pub(crate) struct Chain {
    /// What is there.
    pub programs: Vec<Entry>,

    /// `BPF_F_ALLOW_*` of a cgroup.
    pub flags: u32,

    /// Number of the present state, zero if there is none.
    pub revision: u64,
}

/// List the programs at one place. `effective` asks for those of a cgroup and
/// its ancestors. `structure` is the type whose structures to list, for
/// [`AttachType::StructOps`] alone. The answer then has maps, not programs.
pub(crate) fn attached(
    target: Target<'_>,
    kind: AttachType,
    structure: u32,
    effective: bool,
) -> io::Result<Chain> {
    // Older kernels refuse a field that they do not know, and these came with
    // TCX and netkit.
    let links = matches!(target, Target::Interface(_));
    let (mut flags, mut revision) = (0, 0);
    let programs = gather(|capacity| {
        let mut ids = vec![0u32; capacity];
        let mut link_ids = vec![0u32; capacity];
        let mut each_flags = vec![0u32; capacity];
        let mut attr = Buffer([0; 64]);
        match target {
            Target::Program => {}
            Target::Descriptor(fd) => attr.fd(0, fd),
            Target::Interface(index) => attr.put(0, index.get()),
        }
        attr.put(4, kind.number());
        attr.put(8, u32::from(effective));
        attr.put(28, structure);
        if capacity > 0 {
            attr.put64(16, ids.as_mut_ptr() as u64);
            attr.put(24, length(capacity)?);
            if links {
                attr.put64(40, link_ids.as_mut_ptr() as u64);
            }

            // Linux insists on this buffer for security hooks.
            if kind == AttachType::LsmCgroup && !effective {
                attr.put64(32, each_flags.as_mut_ptr() as u64);
            }
        }

        // SAFETY: BPF_PROG_QUERY writes up to the stated number of words into
        // each list and scalars into the attributes.
        let result = unsafe { attr.call(Command::ProgQuery.number()) };
        let total = attr.word(24) as usize;
        match result {
            Err(error) if error.raw_os_error() != Some(libc::ENOSPC) || total <= capacity => {
                return Err(error);
            }
            _ => {}
        }
        flags = attr.word(12);
        revision = attr.wide(56);
        let entries = ids.into_iter().zip(link_ids).zip(each_flags);
        let entries = entries.map(|((id, link), flags)| Entry { id, link, flags });
        Ok((entries.collect(), total))
    })?;
    Ok(Chain {
        programs,
        flags,
        revision,
    })
}

/// What `BPF_TASK_FD_QUERY` tells about a descriptor of a process.
pub(crate) struct Opened {
    /// ID of the program.
    pub program: u32,

    /// `enum bpf_task_fd_type`.
    pub kind: u32,

    /// Name of the event, function or file.
    pub name: Vec<u8>,

    /// Offset in the function or file.
    pub offset: u64,

    /// Address of a kernel function without a name, or the offset of the
    /// counter of an application probe.
    pub address: u64,
}

/// Ask what runs through a descriptor of another process.
pub(crate) fn opened(process: u32, fd: u32) -> io::Result<Opened> {
    let mut name = vec![0u8; NAME];
    let mut attr = Buffer([0; 48]);
    attr.put(0, process);
    attr.put(4, fd);
    attr.put(12, length(NAME)?);
    attr.put64(16, name.as_mut_ptr() as u64);

    // SAFETY: BPF_TASK_FD_QUERY writes at most the stated size into `name`
    // and scalars into the attributes.
    unsafe { attr.call(Command::TaskFdQuery.number()) }.map_err(|error| {
        match error.raw_os_error() {
            Some(ENOTSUPP | libc::EOPNOTSUPP) => io::Error::new(
                io::ErrorKind::Unsupported,
                "the kernel tells this only for tracepoints and probes",
            ),
            _ => error,
        }
    })?;
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    name.truncate(end);
    Ok(Opened {
        program: attr.word(24),
        kind: attr.word(28),
        name,
        offset: attr.wide(32),
        address: attr.wide(40),
    })
}

/// Count run time until the descriptor closes.
pub(crate) fn enable_statistics() -> io::Result<OwnedFd> {
    let mut attr = Buffer([0; 4]);

    // SAFETY: BPF_ENABLE_STATS reads a number and returns a new FD.
    unsafe { attr.open(Command::EnableStats.number()) }
}

/// Keep a map for as long as a program exists.
pub(crate) fn bind_map(program: BorrowedFd<'_>, map: BorrowedFd<'_>) -> io::Result<()> {
    let mut attr = Buffer([0; 12]);
    attr.fd(0, program);
    attr.fd(4, map);

    // SAFETY: BPF_PROG_BIND_MAP reads two live descriptors.
    unsafe { attr.call(Command::ProgBindMap.number()) }.map(|_| ())
}

/// Take text that a program or the kernel wrote for the program's owner.
pub(crate) fn read_stream(
    program: BorrowedFd<'_>,
    stream: u32,
    buffer: &mut [u8],
) -> io::Result<usize> {
    // The kernel counts in a signed 32-bit number.
    let size = i32::try_from(buffer.len()).unwrap_or(i32::MAX);
    let mut attr = Buffer([0; 24]);
    attr.put64(0, buffer.as_mut_ptr() as u64);
    attr.put(8, size.unsigned_abs());
    attr.put(12, stream);
    attr.fd(16, program.as_fd());

    // SAFETY: BPF_PROG_STREAM_READ_BY_FD writes at most `size` bytes.
    let read = unsafe { attr.call(Command::ProgStreamReadByFd.number()) }?;
    usize::try_from(read).map_err(io::Error::other)
}

/// Open the text of a program as a file that can be waited for.
pub(crate) fn open_stream(
    program: BorrowedFd<'_>,
    stream: u32,
    blocking: bool,
) -> io::Result<OwnedFd> {
    const NONBLOCK: u32 = 1;
    let mut attr = Buffer([0; 12]);
    attr.fd(0, program);
    attr.put(4, stream);
    attr.put(8, if blocking { 0 } else { NONBLOCK });

    // SAFETY: BPF_PROG_STREAM_OPEN reads these numbers and returns a new FD.
    unsafe { attr.open(Command::ProgStreamOpen.number()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list that has the next of these lengths each time it is read.
    fn growing(lengths: &[usize]) -> (io::Result<Vec<u32>>, Vec<usize>) {
        let mut asked = Vec::new();
        let result = gather(|capacity| {
            let total = lengths[asked.len().min(lengths.len() - 1)];
            asked.push(capacity);
            Ok((vec![7; capacity], total))
        });
        (result, asked)
    }

    #[test]
    fn a_list_is_read_again_until_it_fits() {
        assert_eq!(growing(&[0]).1, [0]);
        let (result, asked) = growing(&[2, 3, 3]);
        assert_eq!((result.unwrap(), asked), (vec![7; 3], vec![0, 2, 3]));

        let (result, _) = growing(&[3, 1]);
        assert_eq!(result.unwrap(), [7], "a list can also shrink");

        let ever: Vec<_> = (1..20).collect();
        let (result, asked) = growing(&ever);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(asked.len(), ATTEMPTS);
    }

    #[test]
    fn buffers_go_only_where_the_kernel_has_something() {
        let answer = |kind: u32, fields: &[(usize, u32)]| {
            let mut data = Buffer([0; LINK]);
            data.put(0, kind);
            for &(at, value) in fields {
                data.put(at, value);
            }
            let lists = Lists::of(&data);
            (lists.name, lists.count)
        };
        assert_eq!(answer(1, &[(24, 5)]), (Some((16, 24)), None));
        assert_eq!(answer(7, &[(16, 3), (32, 5)]), (Some((24, 32)), None));
        assert_eq!(answer(7, &[(16, 3)]), (Some((24, 32)), None), "Linux 6.8");
        assert_eq!(answer(7, &[(16, 6), (32, 5)]), (None, None), "no name");
        assert_eq!(answer(7, &[]), (None, None), "an older kernel");
        assert_eq!(answer(8, &[(24, 5)]), (None, Some(24)));
        assert_eq!(answer(12, &[]), (None, None), "an older kernel");
        assert_eq!(
            answer(12, &[(52, 1)]),
            (Some((16, 48)), Some(52)),
            "Linux 6.8"
        );
        assert_eq!(answer(12, &[(48, 9), (52, 1)]), (Some((16, 48)), Some(52)));
        assert_eq!(answer(6, &[(16, 5)]), (None, None));
        assert_eq!(answer(99, &[(16, 5), (24, 5)]), (None, None));
    }
}
