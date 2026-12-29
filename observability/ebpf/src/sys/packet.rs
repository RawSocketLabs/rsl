//! Linux packet observation commands. No attachment
//! replacement or updates to caller-owned sockets.

use std::io;
use std::mem::size_of_val;
use std::net::{SocketAddr, UdpSocket};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

use super::{Buffer, invalid, length};
use crate::program::PacketRun;
use crate::uapi::Command;

/// What Linux takes as the context of a test run and does with it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Context {
    /// A `struct xdp_md`, which has to say where the frame ends.
    Xdp,

    /// A `struct __sk_buff`.
    Buffer,

    /// A structure that is not needed. Linux copies it back on request.
    Returned,

    /// The bytes that the program sees. The kinds that return them write to
    /// where they came from.
    None,
}

/// Room for a context of every kind, also when a later kernel extends it.
const ROOM: usize = 512;

/// One use of `BPF_PROG_TEST_RUN`.
pub(crate) struct Trial<'a> {
    /// What the context is.
    pub kind: Context,

    /// Packet for the program.
    pub frame: Option<&'a [u8]>,

    /// Context from the caller, or no bytes.
    pub context: &'a mut [u8],

    /// Number of runs, where zero means one.
    pub repeat: u32,

    /// Flags such as `BPF_F_TEST_RUN_ON_CPU`.
    pub flags: u32,

    /// CPU for the run.
    pub cpu: u32,

    /// Packets to handle together.
    pub batch: u32,

    /// Linux keeps the frames, so there is nothing to return.
    pub live: bool,
}

impl Trial<'_> {
    /// The context with room for what Linux returns, or `None` to use the
    /// caller's bytes as they are.
    fn room(&self) -> io::Result<Option<Vec<u8>>> {
        let needed = matches!(self.kind, Context::Xdp | Context::Buffer);
        if self.kind == Context::None || self.context.is_empty() && !needed {
            return Ok(None);
        }

        // Linux accepts more than it knows if the rest is zero.
        let mut room = vec![0; self.context.len().max(ROOM)];
        room[..self.context.len()].copy_from_slice(self.context);
        let end = &mut room[4..8];
        if self.kind == Context::Xdp && end.iter().all(|&byte| byte == 0) {
            let frame = self.frame.map_or(0, <[u8]>::len);
            end.copy_from_slice(&length(frame)?.to_ne_bytes());
        }
        Ok(Some(room))
    }

    fn attributes(
        &mut self,
        fd: BorrowedFd<'_>,
        room: Option<&mut [u8]>,
        out: &mut [u8],
    ) -> io::Result<Buffer<80>> {
        let mut attr = Buffer([0; 80]);
        attr.fd(0, fd);
        if let Some(frame) = self.frame {
            if frame.len() < 14 {
                return Err(invalid("expected an Ethernet frame"));
            }
            attr.put(8, length(frame.len())?);
            attr.put64(16, frame.as_ptr() as u64);

            // Without a size, Linux would not bound the copy.
            if !out.is_empty() {
                attr.put(12, length(out.len())?);
                attr.put64(24, out.as_mut_ptr() as u64);
            }
        }
        attr.put(32, self.repeat);

        // Kernels before Linux 5.0 do not bound the copy to data_out. They
        // reject the nonzero context, so never retry without it. The kinds
        // without a context here are newer or need Linux 5.0 anyway.
        let returned = room.is_some() && !self.live;
        let context = room.unwrap_or(self.context);
        if !context.is_empty() {
            let at = context.as_mut_ptr() as u64;
            attr.put(40, length(context.len())?);
            attr.put64(48, at);
            if returned {
                attr.put(44, length(context.len())?);
                attr.put64(56, at);
            }
        }
        attr.put(64, self.flags);
        attr.put(68, self.cpu);
        attr.put(72, self.batch);
        Ok(attr)
    }
}

fn completed<'a>(attr: &Buffer<80>, out: &'a [u8]) -> io::Result<PacketRun<'a>> {
    // An empty output was not passed on, and Linux still says how much it
    // would have taken.
    let len = if out.is_empty() { 0 } else { attr.word(12) };
    let data = out.get(..len as usize).ok_or_else(|| {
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
    mut trial: Trial<'_>,
    out: &'a mut [u8],
) -> io::Result<PacketRun<'a>> {
    let out = if trial.frame.is_some() { out } else { &mut [] };
    let mut room = trial.room()?;
    let mut attr = trial.attributes(fd, room.as_deref_mut(), out)?;

    // SAFETY: BPF_PROG_TEST_RUN reads the frame and the context. It writes at
    // most the stated sizes to the output and to the context, after it has
    // read them. All of them live for the call. Only functions of a kernel
    // structure make it write elsewhere, and `TestRun` refuses those.
    unsafe { attr.call(Command::ProgTestRun.number()) }?;
    if let Some(room) = room.filter(|_| !trial.live) {
        let len = trial.context.len();
        trial.context.copy_from_slice(&room[..len]);
    }
    completed(&attr, out)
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

    fn trial<'a>(kind: Context, frame: &'a [u8], context: &'a mut [u8]) -> Trial<'a> {
        Trial {
            kind,
            frame: Some(frame),
            context,
            repeat: 1,
            flags: 0,
            cpu: 0,
            batch: 0,
            live: false,
        }
    }

    #[test]
    fn test_run_uses_separate_bounded_buffers_and_exactly_one_execution() {
        let file = std::fs::File::open(".").unwrap();
        let input = [1; 64];
        let mut output = [2; 128];
        let mut short = trial(Context::Buffer, &input[..13], &mut []);
        assert!(short.attributes(file.as_fd(), None, &mut output).is_err());

        let mut run = trial(Context::Xdp, &input, &mut []);
        let mut room = run.room().unwrap().unwrap();
        assert_eq!((room.len(), &room[4..8]), (ROOM, &64u32.to_ne_bytes()[..]));
        let mut attr = run
            .attributes(file.as_fd(), Some(&mut room), &mut output)
            .unwrap();
        assert_eq!(attr.word(8), 64);
        assert_eq!(attr.word(12), 128);
        assert_eq!(attr.wide(16), input.as_ptr() as u64);
        assert_eq!(attr.wide(24), output.as_ptr() as u64);
        assert_eq!(attr.word(32), 1);
        assert_eq!((attr.word(40), attr.word(44)), (512, 512));
        assert_eq!(attr.wide(48), room.as_ptr() as u64);
        assert_eq!(attr.wide(56), room.as_ptr() as u64);
        attr.put(4, 2);
        attr.put(12, 129);
        assert!(completed(&attr, &output).is_err());
        assert_eq!(completed(&attr, &[]).unwrap().data, []);
        attr.put(12, 60);
        attr.put(36, 123);
        let result = completed(&attr, &output).unwrap();
        assert_eq!(result.return_value, 2);
        assert_eq!(result.duration_ns, 123);
        assert_eq!(result.data, &[2; 60]);
    }

    #[test]
    fn a_test_run_returns_nothing_without_room_and_keeps_given_contexts() {
        let file = std::fs::File::open(".").unwrap();
        let input = [1; 64];
        let mut given = [0, 0, 0, 0, 9, 0, 0, 0];
        let mut run = trial(Context::Xdp, &input, &mut given);
        run.live = true;
        let mut room = run.room().unwrap().unwrap();
        assert_eq!(room[..8], [0, 0, 0, 0, 9, 0, 0, 0]);
        let attr = run
            .attributes(file.as_fd(), Some(&mut room), &mut [])
            .unwrap();
        assert_eq!((attr.word(12), attr.wide(24)), (0, 0));
        assert_eq!((attr.word(44), attr.wide(56)), (0, 0));

        let mut arguments = [7; 16];
        let at = arguments.as_ptr() as u64;
        let mut run = trial(Context::None, &input, &mut arguments);
        run.frame = None;
        assert_eq!(run.room().unwrap(), None);
        let attr = run.attributes(file.as_fd(), None, &mut []).unwrap();
        assert_eq!((attr.word(40), attr.wide(48)), (16, at));
        assert_eq!((attr.word(8), attr.wide(56)), (0, 0));
    }
}
