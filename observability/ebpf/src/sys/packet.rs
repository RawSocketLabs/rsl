//! Linux packet observation commands. No live-frame test mode, attachment
//! replacement, legacy qdisc changes or updates to caller-owned sockets.

use std::io;
use std::mem::size_of_val;
use std::net::{SocketAddr, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

use super::{Buffer, invalid, length};
use crate::program::PacketRun;

pub(crate) fn interface(
    program: BorrowedFd<'_>,
    index: NonZeroU32,
    hook: u32,
    flags: u32,
) -> io::Result<OwnedFd> {
    let mut attr = Buffer([0; 16]);
    attr.fd(0, program);
    attr.put(4, index.get());
    attr.put(8, hook);
    attr.put(12, flags);

    // SAFETY: BPF_LINK_CREATE takes a live program and a scalar ifindex.
    // No relative targets or replacement flags. Success returns a link FD.
    unsafe { attr.open(28) }
}

pub(crate) fn cgroup(
    program: BorrowedFd<'_>,
    group: BorrowedFd<'_>,
    hook: u32,
) -> io::Result<OwnedFd> {
    let mut attr = Buffer([0; 16]);
    attr.fd(0, program);
    attr.fd(4, group);
    attr.put(8, hook);

    // SAFETY: BPF_LINK_CREATE borrows both descriptors and returns a link.
    unsafe { attr.open(28) }
}

fn test_attributes(
    fd: BorrowedFd<'_>,
    frame: &[u8],
    out: &mut [u8],
    context: &[u32; 6],
) -> io::Result<Buffer<56>> {
    if frame.len() < 14 || out.is_empty() {
        return Err(invalid("expected an Ethernet frame and nonempty output"));
    }
    let mut attr = Buffer([0; 56]);
    attr.fd(0, fd);
    attr.put(8, length(frame.len())?);
    attr.put(12, length(out.len())?);
    attr.put64(16, frame.as_ptr() as u64);
    attr.put64(24, out.as_mut_ptr() as u64);
    attr.put(32, 1);

    // A nonzero context is mandatory here. Kernels predating bounded
    // data_out copies (before Linux 5.0) reject the nonzero tail past
    // duration. Never fall back to the old layout on EINVAL.
    attr.put(40, 24);
    attr.put64(48, context.as_ptr() as u64);
    Ok(attr)
}

fn completed<'a>(attr: &Buffer<56>, out: &'a [u8]) -> io::Result<PacketRun<'a>> {
    let data = out.get(..attr.word(12) as usize).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "invalid BPF test output length")
    })?;
    Ok(PacketRun {
        return_value: attr.word(4),
        data,
        duration_ns: attr.word(36),
    })
}

pub(crate) fn run<'a>(
    fd: BorrowedFd<'_>,
    xdp: bool,
    frame: &[u8],
    out: &'a mut [u8],
) -> io::Result<PacketRun<'a>> {
    // Supply a zeroed skb prefix or a linear xdp_md with data_end set.
    let mut context = [0; 6];
    if xdp {
        context[1] = length(frame.len())?;
    }
    let mut attr = test_attributes(fd, frame, out, &context)?;

    // SAFETY: BPF_PROG_TEST_RUN reads the frame and context and writes
    // at most the supplied nonzero capacity on the required context ABI.
    // These regions are disjoint and live for the call. No live flags.
    unsafe { attr.call(10) }?;
    completed(&attr, out)
}

fn status(code: libc::c_int) -> io::Result<()> {
    if code == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

// Attach before binding, so even the first datagram on the port goes
// through the observer. Safe Rust has no way to hand in another socket.
pub(crate) fn udp(program: BorrowedFd<'_>, local: SocketAddr) -> io::Result<UdpSocket> {
    let family = if local.is_ipv4() {
        libc::AF_INET
    } else {
        libc::AF_INET6
    };

    // SAFETY: socket takes only scalar arguments. On success we take
    // ownership of the newly allocated descriptor exactly once.
    let socket = unsafe {
        let raw = libc::socket(
            family,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
            libc::IPPROTO_UDP,
        );
        status(raw)?;
        OwnedFd::from_raw_fd(raw)
    };
    let fd = socket.as_raw_fd();
    let value = program.as_raw_fd();

    // SAFETY: SO_ATTACH_BPF reads one int containing a live program FD.
    status(unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ATTACH_BPF,
            (&raw const value).cast(),
            length(size_of_val(&value))?,
        )
    })?;

    match local {
        SocketAddr::V4(addr) => {
            let address = libc::sockaddr_in {
                sin_family: libc::sa_family_t::try_from(libc::AF_INET).expect("IPv4 family"),
                sin_port: addr.port().to_be(),
                sin_addr: libc::in_addr {
                    s_addr: u32::from_ne_bytes(addr.ip().octets()),
                },
                sin_zero: [0; 8],
            };

            // SAFETY: The address and exact size match this IPv4 socket.
            status(unsafe {
                libc::bind(
                    fd,
                    (&raw const address).cast(),
                    length(size_of_val(&address))?,
                )
            })?;
        }
        SocketAddr::V6(addr) => {
            let address = libc::sockaddr_in6 {
                sin6_family: libc::sa_family_t::try_from(libc::AF_INET6).expect("IPv6 family"),
                sin6_port: addr.port().to_be(),
                sin6_flowinfo: addr.flowinfo().to_be(),
                sin6_addr: libc::in6_addr {
                    s6_addr: addr.ip().octets(),
                },
                sin6_scope_id: addr.scope_id(),
            };

            // SAFETY: The address and exact size match this IPv6 socket.
            status(unsafe {
                libc::bind(
                    fd,
                    (&raw const address).cast(),
                    length(size_of_val(&address))?,
                )
            })?;
        }
    }
    Ok(socket.into())
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd;

    use super::*;

    #[test]
    fn test_run_uses_separate_bounded_buffers_and_exactly_one_execution() {
        let file = std::fs::File::open(".").unwrap();
        let input = [1; 64];
        let mut output = [2; 128];
        let context = [0; 6];
        assert!(test_attributes(file.as_fd(), &input[..13], &mut output, &context).is_err());
        assert!(test_attributes(file.as_fd(), &input, &mut [], &context).is_err());
        let mut attr = test_attributes(file.as_fd(), &input, &mut output, &context).unwrap();
        assert_eq!(attr.word(8), 64);
        assert_eq!(attr.word(12), 128);
        assert_eq!(attr.wide(16), input.as_ptr() as u64);
        assert_eq!(attr.wide(24), output.as_ptr() as u64);
        assert_eq!(attr.word(32), 1);
        assert_eq!(attr.word(40), 24);
        assert_eq!(attr.wide(48), context.as_ptr() as u64);
        attr.put(4, 2);
        attr.put(12, 129);
        assert!(completed(&attr, &output).is_err());
        attr.put(12, 60);
        attr.put(36, 123);
        let result = completed(&attr, &output).unwrap();
        assert_eq!(result.return_value, 2);
        assert_eq!(result.duration_ns, 123);
        assert_eq!(result.data, &[2; 60]);
    }
}
