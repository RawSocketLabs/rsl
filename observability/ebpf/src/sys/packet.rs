//! Linux packet observation commands. No live-frame test mode, attachment
//! replacement, legacy qdisc changes or updates to caller-owned sockets.

use std::io;
use std::mem::size_of_val;
use std::net::{SocketAddr, UdpSocket};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

use super::{Buffer, invalid, length};
use crate::program::PacketRun;

/// What to pass as the context of a test run.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Context {
    /// The start of a `struct xdp_md`.
    Xdp,

    /// The start of a `struct __sk_buff`.
    Buffer,

    /// Nothing, because the kernel builds it from the packet.
    None,
}

fn test_attributes(
    fd: BorrowedFd<'_>,
    frame: &[u8],
    out: &mut [u8],
    context: Option<&[u32; 6]>,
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

    // Kernels before Linux 5.0 do not bound the copy to data_out. They
    // reject the nonzero context, so never retry without it. The kinds
    // without a context here are newer or need Linux 5.0 anyway.
    if let Some(context) = context {
        attr.put(40, 24);
        attr.put64(48, context.as_ptr() as u64);
    }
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
    kind: Context,
    frame: &[u8],
    out: &'a mut [u8],
) -> io::Result<PacketRun<'a>> {
    // Supply a zeroed skb prefix or a linear xdp_md with data_end set.
    let mut context = [0; 6];
    if kind == Context::Xdp {
        context[1] = length(frame.len())?;
    }
    let mut attr = test_attributes(fd, frame, out, (kind != Context::None).then_some(&context))?;

    // SAFETY: BPF_PROG_TEST_RUN reads the frame and context and writes
    // at most the supplied nonzero capacity on the required context ABI.
    // These regions are disjoint and live for the call. No live flags.
    unsafe { attr.call(10) }?;
    completed(&attr, out)
}

/// Run once on a context without a packet. The kernel copies changes back.
pub(crate) fn run_context(fd: BorrowedFd<'_>, context: &mut [u8]) -> io::Result<u32> {
    let mut attr = Buffer([0; 56]);
    attr.fd(0, fd);
    if !context.is_empty() {
        attr.put(40, length(context.len())?);
        attr.put64(48, context.as_mut_ptr() as u64);
    }

    // SAFETY: BPF_PROG_TEST_RUN reads the context and writes at most its
    // stated size back to it. No other buffer is requested.
    unsafe { attr.call(10) }?;
    Ok(attr.word(4))
}

/// Set a socket option that takes a program descriptor.
pub(crate) fn attach_socket(
    program: BorrowedFd<'_>,
    socket: BorrowedFd<'_>,
    option: libc::c_int,
) -> io::Result<()> {
    let value = program.as_raw_fd();

    // SAFETY: Both options read one int containing a live program FD.
    status(unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            option,
            (&raw const value).cast(),
            length(size_of_val(&value))?,
        )
    })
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
    attach_socket(program, socket.as_fd(), libc::SO_ATTACH_BPF)?;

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
    use super::*;

    #[test]
    fn test_run_uses_separate_bounded_buffers_and_exactly_one_execution() {
        let file = std::fs::File::open(".").unwrap();
        let input = [1; 64];
        let mut output = [2; 128];
        let context = [0; 6];
        assert!(test_attributes(file.as_fd(), &input[..13], &mut output, None).is_err());
        assert!(test_attributes(file.as_fd(), &input, &mut [], None).is_err());
        let mut attr = test_attributes(file.as_fd(), &input, &mut output, Some(&context)).unwrap();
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
