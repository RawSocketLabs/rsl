//! Load and exercise packet observers without requiring a live attachment.
//! Socket filters have a socket lifetime. Only interface and cgroup hooks
//! use the ordinary kernel link API.

use std::net::{SocketAddr, UdpSocket};
use std::os::fd::AsFd;

use super::{Object, Program, ProgramError, ProgramSection, sys};

// Linux enum bpf_attach_type. Keep BPF_PROG_LOAD and BPF_LINK_CREATE
// in agreement even where two directions share the same program type.
pub(super) const CGROUP_INGRESS: u32 = 0;
pub(super) const CGROUP_EGRESS: u32 = 1;
pub(super) const XDP: u32 = 37;
pub(super) const TCX_INGRESS: u32 = 46;
pub(super) const TCX_EGRESS: u32 = 47;

pub(super) fn target(section: ProgramSection) -> Result<[u32; 3], ProgramError> {
    use ProgramSection as S;
    Ok(match section {
        S::SocketFilter => [1, 0, 0],
        S::Xdp => [6, XDP, 0],
        S::TcxIngress => [3, TCX_INGRESS, 0],
        S::TcxEgress => [3, TCX_EGRESS, 0],
        S::CgroupIngress => [8, CGROUP_INGRESS, 0],
        S::CgroupEgress => [8, CGROUP_EGRESS, 0],
        _ => return Err(ProgramError::Mismatch),
    })
}

/// Which receive path to use for an XDP attachment. Mode selection
/// is explicit. A failed driver attachment never falls back silently.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum XdpMode {
    /// Software path through the network stack. Suitable for loopback.
    Generic,

    /// Native driver receive path. Requires support from the device driver.
    Driver,
}

impl XdpMode {
    pub(super) const fn flags(self) -> u32 {
        match self {
            Self::Generic => 1 << 1,
            Self::Driver => 1 << 2,
        }
    }
}

/// One completed non-live `BPF_PROG_TEST_RUN`. The output borrows only
/// the caller's initialized scratch buffer. Map changes persist.
#[derive(Debug)]
pub struct PacketRun<'a> {
    /// Raw program result. Its meaning is specific to the section.
    /// For example, `TCX_NEXT` is -1 represented as `u32::MAX`.
    pub return_value: u32,

    /// Packet bytes returned by the kernel. The kernel may reconstruct
    /// link-layer headers for a hook that runs above that layer.
    pub data: &'a [u8],

    /// Linux-reported execution time for this one invocation, in ns.
    /// Excludes the application's syscall and buffer management costs.
    pub duration_ns: u32,
}

impl Program {
    /// Verify a packet program without opening a socket or attaching a
    /// link. The ELF section supplies the program type and direction.
    /// Use [`Self::test_run`] next, or attach the verified entry with
    /// [`super::Hook::attach`] or [`UdpFilter::attach`].
    ///
    /// # Errors
    ///
    /// Rejects non-packet entries, double loads and verifier refusals.
    pub fn load_packet(&mut self) -> Result<(), ProgramError> {
        self.verify(target(self.section())?)
    }

    /// Execute one verified packet program against a synthetic Ethernet
    /// frame without injecting it into the network. Uses a zeroed skb
    /// prefix or linear XDP context, one execution and no live-frame
    /// flags. Requires a kernel with test context support for the family.
    ///
    /// Map writes and helper side effects still occur. Prefer a fresh
    /// object for testing. Provide enough space for the *resulting*
    /// frame, including any headers added by the kernel or program.
    ///
    /// # Errors
    ///
    /// Rejects unsupported sections, unloaded programs, short frames,
    /// empty output or a failed kernel run. An undersized output buffer
    /// can yield `ENOSPC` **after** execution. Never retries.
    pub fn test_run<'out>(
        &self,
        frame: &[u8],
        output: &'out mut [u8],
    ) -> Result<PacketRun<'out>, ProgramError> {
        target(self.section())?;
        Ok(sys::packet::run(
            self.fd()?.as_fd(),
            self.section() == ProgramSection::Xdp,
            frame,
            output,
        )?)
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
        program.load_packet()?;
        let socket = self.attach(program);
        if socket.is_err() {
            program.loaded = None;
        }
        socket
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;
    use std::os::fd::AsFd;

    use super::super::Hook;
    use super::*;

    #[test]
    fn packet_targets_match_linux_and_require_the_exact_section_and_direction() {
        use ProgramSection as S;
        let index = NonZeroU32::MIN;
        let dir = std::fs::File::open(".").unwrap();
        let hooks = [
            (Hook::Xdp(index, XdpMode::Generic), S::Xdp, [6, 37, 0]),
            (Hook::TcxIngress(index), S::TcxIngress, [3, 46, 0]),
            (Hook::TcxEgress(index), S::TcxEgress, [3, 47, 0]),
            (
                Hook::CgroupIngress(dir.as_fd()),
                S::CgroupIngress,
                [8, 0, 0],
            ),
            (Hook::CgroupEgress(dir.as_fd()), S::CgroupEgress, [8, 1, 0]),
        ];
        for (hook, section, expected) in hooks {
            assert_eq!(hook.target(section).unwrap(), expected);
            for (_, other, _) in hooks {
                if other != section {
                    assert!(matches!(hook.target(other), Err(ProgramError::Mismatch)));
                }
            }
            assert!(matches!(
                hook.target(S::SocketFilter),
                Err(ProgramError::Mismatch)
            ));
            assert!(matches!(
                hook.target(S::TracePoint),
                Err(ProgramError::Mismatch)
            ));
        }
        assert!(matches!(target(S::PerfEvent), Err(ProgramError::Mismatch)));
        assert_eq!(target(S::SocketFilter).unwrap(), [1, 0, 0]);
        assert_eq!(XdpMode::Generic.flags(), 2);
        assert_eq!(XdpMode::Driver.flags(), 4);
    }
}
