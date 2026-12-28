//! Run a program without attaching it.

use std::os::fd::AsFd;

use super::{PacketRun, ProgramError, ProgramFd, sys};
use crate::sys::packet::{Context, Trial};
use crate::uapi::ProgramType;

/// Settings of a test run, from [`ProgramFd::test`]. RSL or Linux refuses
/// settings that do not fit the kind of program.
///
/// ```no_run
/// # use rsl_ebpf::program::{ProgramError, ProgramFd};
/// # fn measure(program: &ProgramFd, frame: &[u8]) -> Result<(), ProgramError> {
/// let run = program.test().frame(frame).repeat(1_000_000).run(&mut [])?;
/// println!("{} ns for each packet", run.duration_ns);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "a test starts with `run` or `send`"]
pub struct TestRun<'a> {
    /// The program to run.
    program: &'a ProgramFd,

    /// Packet for the program.
    frame: Option<&'a [u8]>,

    /// The context, which also takes what the program left in it.
    context: Option<&'a mut [u8]>,

    /// How often to run. Some kinds accept no number at all.
    repeat: Option<u32>,

    /// The CPU to run on.
    cpu: Option<u32>,

    /// Packets to handle together, or zero.
    batch: u32,

    /// Treat the packet as one whose sum the network card computed.
    checksum: bool,
}

impl ProgramFd {
    /// Choose the input of a test run and how to run it. For a single run,
    /// [`test_run`](Self::test_run) and [`run`](Self::run) are shorter.
    ///
    /// Map changes and other side effects of the program are real.
    pub const fn test(&self) -> TestRun<'_> {
        TestRun {
            program: self,
            frame: None,
            context: None,
            repeat: None,
            cpu: None,
            batch: 0,
            checksum: false,
        }
    }
}

impl<'a> TestRun<'a> {
    /// Give a packet to the program, as for [`ProgramFd::test_run`].
    pub const fn frame(mut self, frame: &'a [u8]) -> Self {
        self.frame = Some(frame);
        self
    }

    /// Give the program this context. The bytes afterwards hold what the
    /// program and Linux left there. The arguments of a raw tracepoint, the
    /// context of a netfilter program and that of [`send`](Self::send) stay as
    /// they were.
    ///
    /// Together with a frame, the context is the start of a structure from
    /// `linux/bpf.h`: `xdp_md` for XDP, `__sk_buff` for socket buffers and
    /// `bpf_flow_keys` for the flow dissector. A netfilter program takes the
    /// kernel's own `struct nf_hook_state`. Linux accepts only some of
    /// their members, such as `mark` and `cb`. In an `xdp_md`, `data` is the
    /// size of the metadata at the start of the frame. A `data_end` of zero
    /// becomes the length of the frame.
    ///
    /// Without a frame, it is as for [`ProgramFd::run`]. For a socket lookup
    /// program, the first eight bytes then hold the cookie of the socket that
    /// it chose, or zero. Clear them before you use the bytes again, because Linux
    /// refuses a context with a cookie.
    pub const fn context(mut self, context: &'a mut [u8]) -> Self {
        self.context = Some(context);
        self
    }

    /// Run this many times. [`PacketRun::duration_ns`] is then the average
    /// and the other results are from the last run. Each run gets the packet
    /// and the context as the run before left them. For frames of
    /// [`send`](Self::send), see there. A signal ends the test with an error.
    ///
    /// For packet and socket lookup programs.
    pub const fn repeat(mut self, times: u32) -> Self {
        self.repeat = Some(times);
        self
    }

    /// Run on this CPU. For raw tracepoint programs that do not sleep.
    pub const fn cpu(mut self, cpu: u32) -> Self {
        self.cpu = Some(cpu);
        self
    }

    /// Let the packet carry the sum of all its bytes, as some network cards
    /// compute it. The test fails with `EBADMSG` if the program changes the
    /// packet and leaves a wrong sum. For socket buffers. Linux 6.12 has this
    /// setting and 6.6 refuses it.
    pub const fn checksum(mut self) -> Self {
        self.checksum = true;
        self
    }

    /// Handle up to this many packets together in [`send`](Self::send). Linux
    /// takes at most 256 and chooses 64 by itself.
    pub const fn batch(mut self, packets: u32) -> Self {
        self.batch = packets;
        self
    }

    /// Run the program. `output` takes the packet. If it is empty, the packet
    /// is not returned.
    ///
    /// # Errors
    ///
    /// Rejects a frame for a program without packets, a frame of less than
    /// 14 bytes, and [`repeat`](Self::repeat) for a program that Linux runs only
    /// once. Rejects kinds of program that RSL does not know, and functions of a
    /// kernel structure, because Linux could then write to an address that the
    /// context names. Returns kernel errors, for example for settings that do not
    /// fit. A nonempty output that is too small can yield `ENOSPC` **after**
    /// the program ran.
    pub fn run(self, output: &mut [u8]) -> Result<PacketRun<'_>, ProgramError> {
        self.start(output, false)
    }

    /// Run an XDP program on copies of the frame and do with them what it
    /// says. Passed frames enter the network stack, and those that it sends
    /// back or redirects leave through an interface. Needs Linux 5.18 or
    /// later.
    ///
    /// Linux uses the memory of a finished frame again and restores only its
    /// length. A program that changes the packet must therefore write every
    /// byte that it relies on, because it may find changes of an earlier run.
    ///
    /// The frames arrive at the `ingress_ifindex` of the
    /// [context](Self::context), or at the loopback interface.
    ///
    /// # Errors
    ///
    /// Rejects other kinds of program and long frames, which Linux limits to
    /// less than a page. Returns kernel errors.
    pub fn send(self) -> Result<(), ProgramError> {
        self.start(&mut [], true).map(|_| ())
    }

    fn start(self, output: &mut [u8], live: bool) -> Result<PacketRun<'_>, ProgramError> {
        const ON_CPU: u32 = 1;
        const LIVE_FRAMES: u32 = 1 << 1;
        const CHECKSUM_COMPLETE: u32 = 1 << 2;
        const USUAL_BATCH: u32 = 64;
        let kind = self.program.kind()?.ok_or(ProgramError::Mismatch)?;
        if live && kind != ProgramType::Xdp {
            return Err(ProgramError::Mismatch);
        }
        let context = match self.frame {
            Some(_) => packets(kind).ok_or(ProgramError::Mismatch)?,
            None if kind == ProgramType::SkLookup => Context::Returned,

            // Linux copies the state of a structure to an address in the context.
            None if kind == ProgramType::StructOps => return Err(ProgramError::Mismatch),

            // Linux would ignore the number for tracing programs.
            None if self.repeat.is_some() => return Err(ProgramError::Mismatch),
            None => Context::None,
        };

        // Linux before 5.18 ignores the flag for live frames, but not a batch.
        let batch = if live && self.batch == 0 {
            USUAL_BATCH
        } else {
            self.batch
        };
        let flags = [
            (self.cpu.is_some(), ON_CPU),
            (live, LIVE_FRAMES),
            (self.checksum, CHECKSUM_COMPLETE),
        ];
        let trial = Trial {
            kind: context,
            frame: self.frame,
            context: self.context.unwrap_or_default(),
            repeat: self.repeat.unwrap_or(self.frame.is_some().into()),
            flags: flags
                .iter()
                .filter(|(set, _)| *set)
                .map(|(_, bit)| bit)
                .sum(),
            cpu: self.cpu.unwrap_or(0),
            batch,
            live,
        };
        Ok(sys::packet::run(self.program.as_fd(), trial, output)?)
    }
}

/// The context of the programs that Linux can test with a packet.
fn packets(kind: ProgramType) -> Option<Context> {
    use ProgramType as T;
    match kind {
        T::Xdp => Some(Context::Xdp),
        T::SocketFilter
        | T::SchedCls
        | T::SchedAct
        | T::CgroupSkb
        | T::LwtIn
        | T::LwtOut
        | T::LwtXmit => Some(Context::Buffer),
        T::FlowDissector | T::Netfilter => Some(Context::Returned),
        _ => None,
    }
}
