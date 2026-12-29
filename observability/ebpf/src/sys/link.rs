//! Attachment commands. One attribute block serves every kind of link, and
//! `Details` fills the part of the union that belongs to it.

use std::ffi::{CStr, c_char};
use std::io;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use super::{Buffer, length};
use crate::uapi::{AttachType, Command};

/// What a link attaches to, in the second word of the attributes.
#[derive(Clone, Copy)]
pub(crate) enum Target<'a> {
    /// The program itself names its target.
    Program,

    /// A cgroup, network namespace, map, perf event or other program.
    Descriptor(BorrowedFd<'a>),

    /// A network interface.
    Interface(NonZeroU32),
}

/// A neighbour in an ordered chain of programs.
#[derive(Clone, Copy, Default)]
pub(crate) enum Neighbour<'a> {
    /// None, so the flags mean the first or last place.
    #[default]
    None,

    /// An attached program or a link, which the flags tell apart.
    Descriptor(BorrowedFd<'a>),
}

/// Fields that only some links have. Absent fields stay zero.
#[derive(Clone, Copy)]
pub(crate) enum Details<'a> {
    /// No further fields.
    None,

    /// Value for `bpf_get_attach_cookie` at a perf event.
    Cookie(u64),

    /// A traced function or program.
    Tracing {
        /// Function in the BTF of the target program, zero for its own target.
        function: u32,

        /// Value for `bpf_get_attach_cookie`.
        cookie: u64,
    },

    /// Place in a chain of programs.
    Chain {
        /// Neighbour that the flags refer to.
        neighbour: Neighbour<'a>,

        /// Revision that the chain must have, zero for any.
        revision: u64,
    },

    /// `union bpf_iter_link_info`.
    Iterator(&'a [u32; 4]),

    /// Several kernel functions.
    KernelFunctions {
        /// `BPF_F_KPROBE_MULTI_*`.
        flags: u32,

        /// Which ones.
        functions: Functions<'a>,

        /// Empty, or one for each function.
        cookies: &'a [u64],
    },

    /// Instructions of one executable file.
    UserFunctions {
        /// `BPF_F_UPROBE_MULTI_*`.
        flags: u32,

        /// The file.
        path: &'a CStr,

        /// Positions in the file.
        offsets: &'a [u64],

        /// Empty, or the position of a reference counter for each one.
        counters: &'a [u64],

        /// Empty, or one for each position.
        cookies: &'a [u64],

        /// Process to observe, zero for all.
        process: u32,
    },

    /// Kernel functions by BTF type ID.
    Functions {
        /// Type IDs.
        ids: &'a [u32],

        /// Empty, or one for each ID.
        cookies: &'a [u64],
    },

    /// Position in the netfilter hooks.
    Netfilter {
        /// `NFPROTO_*`.
        family: u32,

        /// `NF_INET_*`.
        hook: u32,

        /// Lower runs first.
        priority: i32,

        /// `BPF_F_NETFILTER_*`.
        flags: u32,
    },
}

/// How to name several kernel functions.
#[derive(Clone, Copy)]
pub(crate) enum Functions<'a> {
    /// Names, which the caller keeps alive.
    Names(&'a [*const c_char]),

    /// Addresses as in `/proc/kallsyms`.
    Addresses(&'a [u64]),
}

impl Functions<'_> {
    const fn count(self) -> usize {
        match self {
            Self::Names(names) => names.len(),
            Self::Addresses(addresses) => addresses.len(),
        }
    }
}

/// Address of an optional array.
fn array<T>(values: &[T]) -> u64 {
    if values.is_empty() {
        0
    } else {
        values.as_ptr() as u64
    }
}

fn encode(
    program: BorrowedFd<'_>,
    target: Target<'_>,
    attach: AttachType,
    flags: u32,
    details: Details<'_>,
) -> io::Result<Buffer<64>> {
    let mut attr = Buffer([0; 64]);
    attr.fd(0, program);
    match target {
        Target::Program => {}
        Target::Descriptor(fd) => attr.fd(4, fd),
        Target::Interface(index) => attr.put(4, index.get()),
    }
    attr.put(8, attach.number());
    attr.put(12, flags);
    match details {
        Details::None => {}
        Details::Cookie(cookie) => attr.put64(16, cookie),
        Details::Tracing { function, cookie } => {
            attr.put(16, function);
            attr.put64(24, cookie);
        }
        Details::Chain {
            neighbour,
            revision,
        } => {
            if let Neighbour::Descriptor(fd) = neighbour {
                attr.fd(16, fd);
            }
            attr.put64(24, revision);
        }
        Details::Iterator(info) => {
            attr.put64(16, info.as_ptr() as u64);
            attr.put(24, 16);
        }
        Details::KernelFunctions {
            flags,
            functions,
            cookies,
        } => {
            attr.put(16, flags);
            attr.put(20, length(functions.count())?);
            match functions {
                Functions::Names(names) => attr.put64(24, array(names)),
                Functions::Addresses(addresses) => attr.put64(32, array(addresses)),
            }
            attr.put64(40, array(cookies));
        }
        Details::UserFunctions {
            flags,
            path,
            offsets,
            counters,
            cookies,
            process,
        } => {
            attr.put64(16, path.as_ptr() as u64);
            attr.put64(24, array(offsets));
            attr.put64(32, array(counters));
            attr.put64(40, array(cookies));
            attr.put(48, length(offsets.len())?);
            attr.put(52, flags);
            attr.put(56, process);
        }
        Details::Functions { ids, cookies } => {
            attr.put64(16, array(ids));
            attr.put64(24, array(cookies));
            attr.put(32, length(ids.len())?);
        }
        Details::Netfilter {
            family,
            hook,
            priority,
            flags,
        } => {
            attr.put(16, family);
            attr.put(20, hook);
            attr.0[24..28].copy_from_slice(&priority.to_ne_bytes());
            attr.put(28, flags);
        }
    }
    Ok(attr)
}

/// Attach a program and return the link that owns the attachment.
pub(crate) fn create(
    program: BorrowedFd<'_>,
    target: Target<'_>,
    attach: AttachType,
    flags: u32,
    details: Details<'_>,
) -> io::Result<OwnedFd> {
    // The kernel reads one array element per name, position or ID.
    let paired = |count: usize, values: usize| values == 0 || values == count;
    let consistent = match details {
        Details::KernelFunctions {
            functions, cookies, ..
        } => paired(functions.count(), cookies.len()),
        Details::UserFunctions {
            offsets,
            counters,
            cookies,
            ..
        } => paired(offsets.len(), counters.len()) && paired(offsets.len(), cookies.len()),
        Details::Functions { ids, cookies } => paired(ids.len(), cookies.len()),
        _ => true,
    };
    if !consistent {
        return Err(super::invalid("expected one cookie for each target"));
    }
    let mut attr = encode(program, target, attach, flags, details)?;

    // SAFETY: BPF_LINK_CREATE reads descriptors, scalars and the arrays in
    // `details`, which are borrowed for this call and have the stated counts.
    // Pointers in `names` come from strings that the caller keeps alive.
    unsafe { attr.open(Command::LinkCreate.number()) }
}

/// Make a link run another program, or register another structure. Linux
/// compares what is there with `expected`, if that is given.
pub(crate) fn update(
    link: BorrowedFd<'_>,
    next: BorrowedFd<'_>,
    expected: Option<BorrowedFd<'_>>,
) -> io::Result<()> {
    let mut attr = Buffer([0; 16]);
    attr.fd(0, link);
    attr.fd(4, next);
    if let Some(expected) = expected {
        // BPF_F_REPLACE.
        attr.put(8, 1 << 2);
        attr.fd(12, expected);
    }

    // SAFETY: BPF_LINK_UPDATE reads up to three live descriptors.
    unsafe { attr.call(Command::LinkUpdate.number()) }.map(|_| ())
}

/// Detach a link whose descriptor or pin remains.
pub(crate) fn detach(link: BorrowedFd<'_>) -> io::Result<()> {
    let mut attr = Buffer([0; 4]);
    attr.fd(0, link);

    // SAFETY: BPF_LINK_DETACH reads one live descriptor.
    unsafe { attr.call(Command::LinkDetach.number()) }.map(|_| ())
}

/// Start one walk of an iterator link.
pub(crate) fn iterate(link: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    let mut attr = Buffer([0; 8]);
    attr.fd(0, link);

    // SAFETY: BPF_ITER_CREATE reads one live descriptor and returns a new one.
    unsafe { attr.open(Command::IterCreate.number()) }
}

/// Attach or detach without a link, for targets that have none.
fn direct(
    command: u32,
    program: BorrowedFd<'_>,
    target: BorrowedFd<'_>,
    attach: AttachType,
) -> io::Result<()> {
    let mut attr = Buffer([0; 16]);
    attr.fd(0, target);
    attr.fd(4, program);
    attr.put(8, attach.number());

    // SAFETY: Both commands read two live descriptors and a number.
    unsafe { attr.call(command) }.map(|_| ())
}

/// `BPF_PROG_ATTACH` of a program to a target with no links.
pub(crate) fn attach(
    program: BorrowedFd<'_>,
    target: BorrowedFd<'_>,
    attach: AttachType,
) -> io::Result<()> {
    direct(Command::ProgAttach.number(), program, target, attach)
}

/// `BPF_PROG_DETACH`, the opposite of [`attach`].
pub(crate) fn remove(
    program: BorrowedFd<'_>,
    target: BorrowedFd<'_>,
    attach: AttachType,
) -> io::Result<()> {
    direct(Command::ProgDetach.number(), program, target, attach)
}

/// Open a raw or typed tracepoint, or attach a traced function. A typed
/// program names its own target.
pub(crate) fn trace(
    program: BorrowedFd<'_>,
    event: Option<&CStr>,
    cookie: u64,
) -> io::Result<OwnedFd> {
    let mut attr = Buffer([0; 24]);
    if let Some(name) = event {
        attr.put64(0, name.as_ptr() as u64);
    }
    attr.fd(8, program.as_fd());
    attr.put64(16, cookie);

    // SAFETY: BPF_RAW_TRACEPOINT_OPEN borrows a NUL-terminated name
    // (null for BTF tracing) and returns a new link FD.
    unsafe { attr.open(Command::RawTracePointOpen.number()) }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;

    use super::*;

    #[test]
    fn each_kind_of_link_fills_only_its_own_part_of_the_union() {
        let file = std::fs::File::open(".").unwrap();
        let fd = file.as_fd();
        let raw = u32::try_from(fd.as_raw_fd()).unwrap();
        let encoded = |target, details| encode(fd, target, AttachType::Xdp, 5, details).unwrap();

        let index = NonZeroU32::new(3).unwrap();
        let attr = encoded(Target::Interface(index), Details::None);
        assert_eq!(
            [attr.word(0), attr.word(4), attr.word(8), attr.word(12)],
            [raw, 3, 37, 5]
        );
        assert_eq!(attr.0[16..], [0; 48]);

        let attr = encoded(
            Target::Program,
            Details::Chain {
                neighbour: Neighbour::Descriptor(fd),
                revision: 1 << 40,
            },
        );
        assert_eq!((attr.word(4), attr.word(16)), (0, raw));
        assert_eq!(attr.wide(24), 1 << 40);

        let attr = encoded(
            Target::Program,
            Details::Tracing {
                function: 9,
                cookie: 7,
            },
        );
        assert_eq!((attr.word(16), attr.wide(24)), (9, 7));

        let (offsets, cookies) = ([1u64, 2], [3u64, 4]);
        let names = [c"f".as_ptr(), c"g".as_ptr()];
        for (functions, list) in [
            (Functions::Names(&names), [names.as_ptr() as u64, 0]),
            (Functions::Addresses(&offsets), [0, offsets.as_ptr() as u64]),
        ] {
            let details = Details::KernelFunctions {
                flags: 1,
                functions,
                cookies: &cookies,
            };
            let attr = encoded(Target::Program, details);
            assert_eq!((attr.word(16), attr.word(20)), (1, 2));
            assert_eq!([attr.wide(24), attr.wide(32)], list);
            assert_eq!(attr.wide(40), cookies.as_ptr() as u64);
        }

        let path = c"/bin/true";
        let attr = encoded(
            Target::Program,
            Details::UserFunctions {
                flags: 1,
                path,
                offsets: &offsets,
                counters: &[],
                cookies: &cookies,
                process: 12,
            },
        );
        assert_eq!(attr.wide(16), path.as_ptr() as u64);
        assert_eq!(attr.wide(24), offsets.as_ptr() as u64);
        assert_eq!(attr.wide(32), 0);
        assert_eq!(attr.wide(40), cookies.as_ptr() as u64);
        assert_eq!([attr.word(48), attr.word(52), attr.word(56)], [2, 1, 12]);

        let attr = encoded(
            Target::Program,
            Details::Netfilter {
                family: 2,
                hook: 1,
                priority: -128,
                flags: 1,
            },
        );
        assert_eq!(attr.word(24), (-128i32).cast_unsigned());
        assert_eq!([attr.word(16), attr.word(20), attr.word(28)], [2, 1, 1]);
    }

    #[test]
    fn a_short_array_never_reaches_the_kernel() {
        let file = std::fs::File::open(".").unwrap();
        let details = Details::Functions {
            ids: &[1, 2],
            cookies: &[1],
        };
        let error = create(
            file.as_fd(),
            Target::Program,
            AttachType::FEntryMulti,
            0,
            details,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
