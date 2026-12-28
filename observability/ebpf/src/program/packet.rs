//! Load and exercise packet observers without requiring a live attachment.
//! Socket filters have a socket lifetime. Only interface and cgroup hooks
//! use the ordinary kernel link API.

use std::net::{SocketAddr, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, BorrowedFd};

use super::{Object, Program, ProgramError, ProgramFd, ProgramSection, sys};
use crate::uapi::ProgramType;

/// Which receive path to use for an XDP attachment. Mode selection
/// is explicit. A failed driver attachment never falls back silently.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum XdpMode {
    /// Software path through the network stack. Suitable for loopback.
    Generic,

    /// Native driver receive path. Requires support from the device driver.
    Driver,

    /// The same path with a program for this one device, which can then
    /// call the driver's metadata functions.
    DriverBound,

    /// On the network card itself, for the few that run BPF programs. The
    /// program can use only maps of the [same
    /// device](crate::image::Prepared::map_hardware), and no global variables.
    /// A second program can run in the driver at the same time.
    Hardware,
}

impl XdpMode {
    pub(super) const fn flags(self) -> u32 {
        match self {
            Self::Generic => 1 << 1,
            Self::Driver | Self::DriverBound => 1 << 2,
            Self::Hardware => 1 << 3,
        }
    }

    /// Load flags and interface that tie the program to one device.
    pub(super) const fn binding(self, index: NonZeroU32) -> (u32, u32) {
        const BOUND: u32 = 1 << 6;
        match self {
            Self::Generic | Self::Driver => (0, 0),
            Self::DriverBound => (BOUND, index.get()),
            Self::Hardware => (0, index.get()),
        }
    }
}

/// One completed `BPF_PROG_TEST_RUN`. The output borrows only
/// the caller's initialized scratch buffer. Map changes persist.
#[derive(Debug)]
pub struct PacketRun<'a> {
    /// Raw program result. Its meaning is specific to the section.
    /// For example, `TCX_NEXT` is -1 represented as `u32::MAX`.
    pub return_value: u32,

    /// Packet bytes returned by the kernel. The kernel may reconstruct
    /// link-layer headers for a hook that runs above that layer.
    pub data: &'a [u8],

    /// Execution time that Linux reports, in ns. With
    /// [`TestRun::repeat`](super::TestRun::repeat), the average of all runs.
    /// Excludes the application's syscall and buffer management costs. Zero
    /// for the kinds that Linux does not time.
    pub duration_ns: u32,
}

impl ProgramFd {
    /// Execute a packet program against a synthetic Ethernet
    /// frame without injecting it into the network. Uses a zeroed skb
    /// prefix or linear XDP context and one execution. Use
    /// [`test`](Self::test) for other settings.
    /// Requires a kernel with test context support for the family.
    ///
    /// A [`ProgramSection::Netfilter`] program gets the frame as a bare IP
    /// packet that a local socket sends, so leave out the Ethernet header.
    /// That run returns no data. The data of a
    /// [`ProgramSection::FlowDissector`] run is a `struct bpf_flow_keys`.
    ///
    /// Map writes and helper side effects still occur. Prefer a fresh
    /// object for testing. Provide enough space for the *resulting*
    /// frame, including any headers added by the kernel or program.
    ///
    /// # Errors
    ///
    /// Rejects unsupported kinds of program, short frames or a failed
    /// kernel run. An undersized output buffer can yield `ENOSPC` **after**
    /// execution. Never retries. An empty one returns no packet.
    pub fn test_run<'out>(
        &self,
        frame: &[u8],
        output: &'out mut [u8],
    ) -> Result<PacketRun<'out>, ProgramError> {
        self.test().frame(frame).run(output)
    }

    /// Run the program once on a context that the caller supplies,
    /// and return its result. This is how a [`ProgramSection::Syscall`]
    /// program is used. It can also change the bytes of the context.
    ///
    /// A raw tracepoint program takes its arguments as eight-byte words. A
    /// socket lookup program takes a `struct bpf_sk_lookup`. The kernel
    /// tries a function program on its own test functions, so pass no bytes.
    /// Afterwards the first eight bytes of a `struct bpf_sk_lookup` hold the
    /// cookie of the chosen socket. Clear them before the next run.
    ///
    /// # Errors
    ///
    /// Rejects functions of a kernel structure and kinds that RSL does not
    /// know. The kernel refuses other kinds and a context of the wrong size.
    pub fn run(&self, context: &mut [u8]) -> Result<u32, ProgramError> {
        Ok(self.test().context(context).run(&mut [])?.return_value)
    }

    /// Attach to an existing socket. A
    /// [`ProgramSection::SocketFilter`] program filters what it receives.
    /// A [`ProgramSection::ReusePort`] program chooses between the sockets
    /// of its `SO_REUSEPORT` group. The socket then owns the program, and a
    /// second call replaces it.
    ///
    /// # Errors
    ///
    /// Rejects other kinds of program and returns socket errors.
    pub fn attach_socket(&self, socket: BorrowedFd<'_>) -> Result<(), ProgramError> {
        let option = match self.kind()? {
            Some(ProgramType::SocketFilter) => libc::SO_ATTACH_BPF,
            Some(ProgramType::SkReusePort) => libc::SO_ATTACH_REUSEPORT_EBPF,
            _ => return Err(ProgramError::Mismatch),
        };
        Ok(sys::packet::attach_socket(self.as_fd(), socket, option)?)
    }
}

/// A socket filter target. Each attachment creates a **new** UDP socket,
/// attaches the filter and then binds the requested local address. There
/// is no interval during which the bound port is accepting unfiltered
/// packets, and no filter on an existing socket can be replaced.
///
/// The returned [`UdpSocket`] owns the attachment. Cloning the descriptor
/// keeps it alive. Close the last handle to release the filter. There is
/// no separate [`super::Link`] to pin or detach.
#[derive(Clone, Copy, Debug)]
pub struct UdpFilter(pub SocketAddr);

impl UdpFilter {
    /// Attach an already verified `socket` entry to a fresh UDP socket.
    ///
    /// # Errors
    ///
    /// Rejects other sections, unloaded programs and socket errors.
    pub fn attach(self, program: &Program) -> Result<UdpSocket, ProgramError> {
        if program.section() != ProgramSection::SocketFilter {
            return Err(ProgramError::Mismatch);
        }
        Ok(sys::packet::udp(program.fd()?.as_fd(), self.0)?)
    }

    /// Verify an entry and return a bound, filtered UDP socket.
    /// A failed attachment releases the newly verified program. A
    /// previously verified instance is never replaced.
    ///
    /// # Errors
    ///
    /// Returns name, section, verification and socket errors.
    pub fn install(self, object: &mut Object, name: &str) -> Result<UdpSocket, ProgramError> {
        let program = object
            .program_mut(name)
            .ok_or_else(|| ProgramError::Missing(name.into()))?;
        if program.section() != ProgramSection::SocketFilter {
            return Err(ProgramError::Mismatch);
        }
        program.load()?;
        let socket = self.attach(program);
        if socket.is_err() {
            program.release();
        }
        socket
    }
}
