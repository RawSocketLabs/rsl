//! Explicit per-thread perf counter selection for `perf_event` programs.

use std::io;
use std::num::NonZeroU32;

use crate::sys::{invalid, signed};

/// A named Linux perf source. The software sources are useful on VMs
/// without a virtualized hardware PMU. Hardware availability varies by CPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Counter {
    /// Scheduled task time in nanoseconds.
    TaskClock,

    /// CPU clock time in nanoseconds while this event is scheduled.
    CpuClock,

    /// All page faults.
    PageFaults,

    /// Page faults resolved without backing-store I/O.
    MinorFaults,

    /// Page faults requiring backing-store I/O.
    MajorFaults,

    /// Hardware CPU cycles.
    Cycles,

    /// Hardware retired instructions.
    Instructions,

    /// Hardware cache references. The cache level is CPU-specific.
    CacheReferences,

    /// Hardware cache misses.
    CacheMisses,

    /// Retired branch instructions.
    Branches,

    /// Mispredicted branch instructions.
    BranchMisses,

    /// Any other source, by the `type` and `config` of `perf_event_attr`.
    /// This reaches cache events, raw CPU events and dynamic PMUs.
    Other {
        /// Number of the PMU.
        kind: u32,

        /// Event within the PMU.
        config: u64,
    },
}

impl Counter {
    /// Type and configuration of `perf_event_attr`.
    pub(crate) fn code(self) -> (u32, u64) {
        match self {
            Self::TaskClock => (1, 1),
            Self::CpuClock => (1, 0),
            Self::PageFaults => (1, 2),
            Self::MinorFaults => (1, 5),
            Self::MajorFaults => (1, 6),
            Self::Cycles => (0, 0),
            Self::Instructions => (0, 1),
            Self::CacheReferences => (0, 2),
            Self::CacheMisses => (0, 3),
            Self::Branches => (0, 4),
            Self::BranchMisses => (0, 5),
            Self::Other { kind, config } => (kind, config),
        }
    }
}

/// Execution modes counted by the PMU. This controls *when* the handler
/// runs. Select a user or kernel call chain separately when capturing it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SampleMode {
    /// Count userspace execution only.
    #[default]
    User,

    /// Count kernel execution on behalf of the selected thread.
    Kernel,

    /// Count both. Hypervisor execution remains excluded.
    Both,
}

/// Which use of an address runs the program of a watchpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    /// Something is written there. Linux refuses this on 32-bit ARM before
    /// version 8, where [`Self::ReadOrWrite`] works.
    Write,

    /// Something is read or written there.
    ReadOrWrite,

    /// The instruction there runs.
    Execute,
}

impl Access {
    /// The number that Linux uses, `HW_BREAKPOINT_*`.
    const fn code(self) -> u32 {
        match self {
            Self::Write => 2,
            Self::ReadOrWrite => 3,
            Self::Execute => 4,
        }
    }
}

/// Memory that the processor watches.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Watched {
    /// Which use counts, as `bp_type` of `perf_event_attr`.
    pub(crate) access: u32,

    /// First address.
    pub(crate) address: u64,

    /// Number of bytes.
    pub(crate) bytes: u64,
}

/// Which branches the processor records for each sample. Not every processor
/// can choose, and Linux then refuses to attach.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Branches(u64);

impl Branches {
    /// Every branch that was taken.
    pub const ANY: Self = Self(1 << 3);

    /// Calls, including system calls and interrupts.
    pub const CALLS: Self = Self(1 << 4);

    /// Returns, including those from the kernel.
    pub const RETURNS: Self = Self(1 << 5);

    /// Calls of an address that the program computed.
    pub const INDIRECT_CALLS: Self = Self(1 << 6);

    /// Branches that depend on a condition.
    pub const CONDITIONAL: Self = Self(1 << 10);

    /// Calls that have not returned yet, so the records form a call chain.
    pub const CALL_STACK: Self = Self(1 << 11);

    /// Jumps to an address that the program computed.
    pub const INDIRECT_JUMPS: Self = Self(1 << 12);

    /// Calls of a fixed address.
    pub const DIRECT_CALLS: Self = Self(1 << 13);

    /// Also record the kind of each branch, for `Branch::kind`. Combine this
    /// with a choice of branches. Not every processor accepts it.
    pub const KINDS: Self = Self(1 << 16);

    /// Any other choice, as `branch_sample_type` of `perf_event_attr`.
    #[must_use]
    pub const fn raw(bits: u64) -> Self {
        Self(bits)
    }

    /// Record what either of the two selects.
    #[must_use]
    pub const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// How far a sample may be from the instruction that caused it. Without a
/// choice, the processor can go on for many instructions before it stops.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Skid {
    /// The distance is always the same.
    Constant,

    /// Ask for no distance. A sample can still miss sometimes.
    TryZero,

    /// Never any distance. Many Intel processors can do this for some events,
    /// and no AMD processor can.
    Zero,
}

impl Skid {
    /// The number that Linux uses, `precise_ip` of `perf_event_attr`.
    const fn code(self) -> u64 {
        match self {
            Self::Constant => 1,
            Self::TryZero => 2,
            Self::Zero => 3,
        }
    }
}

/// What a counter covers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum SampleScope {
    /// The calling thread, on any CPU.
    #[default]
    ThisThread,

    /// Another thread, on any CPU. A process ID names its main thread.
    Thread(NonZeroU32),

    /// Every thread, on one CPU.
    Cpu(u32),
}

impl SampleScope {
    /// Thread and CPU arguments of `perf_event_open`.
    pub(crate) fn perf(self) -> (i32, i32) {
        match self {
            Self::ThisThread => (0, -1),
            Self::Thread(id) => (signed(id.get()), -1),
            Self::Cpu(index) => (-1, signed(index)),
        }
    }
}

/// Requested rate. The kernel can throttle either mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Rate {
    /// Counter units per overflow.
    Period(u64),

    /// Requested samples per second.
    Frequency(u32),
}

/// An event for [`super::Hook::PerfEvent`]. By default it counts user
/// execution of the calling thread on any CPU and leaves new threads out.
/// No perf output buffer is opened.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sampling {
    /// Hardware or software counter.
    source: Counter,

    /// Fixed period or adaptive frequency.
    rate: Rate,

    /// Which execution modes contribute.
    mode: SampleMode,

    /// Threads or CPU that contribute.
    scope: SampleScope,

    /// Branches to record with each sample.
    branches: Option<Branches>,

    /// Memory to watch in place of a counter.
    watched: Option<Watched>,

    /// Limit on the distance between a sample and its cause.
    skid: Option<Skid>,

    /// `config1` and `config2` of `perf_event_attr`.
    settings: [u64; 2],
}

impl Sampling {
    /// Overflow every `units` counted events. For [`Counter::TaskClock`],
    /// a period of 1,000,000 requests one sample per millisecond of CPU time.
    ///
    /// # Errors
    ///
    /// Rejects zero and the high bit reserved by the perf ABI.
    pub fn period(source: Counter, units: u64) -> io::Result<Self> {
        if units == 0 || units > i64::MAX as u64 {
            return Err(invalid("perf sample period must be in 1..=i64::MAX"));
        }
        Ok(Self {
            source,
            rate: Rate::Period(units),
            mode: SampleMode::User,
            scope: SampleScope::ThisThread,
            branches: None,
            watched: None,
            skid: None,
            settings: [0; 2],
        })
    }

    /// Request a target frequency. Linux adjusts the period and can
    /// reject requests above `kernel.perf_event_max_sample_rate`.
    ///
    /// # Errors
    ///
    /// Returns an invalid-input error for zero hertz.
    pub fn frequency(source: Counter, hz: u32) -> io::Result<Self> {
        if hz == 0 {
            return Err(invalid("perf sample frequency must be nonzero"));
        }
        Ok(Self {
            source,
            rate: Rate::Frequency(hz),
            mode: SampleMode::User,
            scope: SampleScope::ThisThread,
            branches: None,
            watched: None,
            skid: None,
            settings: [0; 2],
        })
    }

    /// Run the program each time something uses the given memory. Processors
    /// call this a hardware breakpoint or a watchpoint. They do it without
    /// changes to the program they watch, and have few of them: four on
    /// x86-64.
    ///
    /// Without another [scope](Self::within), this watches the calling thread.
    /// With a CPU, it watches the same address in every process that runs
    /// there. Without another [mode](Self::mode), only what applications do
    /// counts. ARM processors never report that the kernel used an
    /// application's memory.
    ///
    /// An address in the kernel needs [`SampleMode::Kernel`] or
    /// [`SampleMode::Both`], and the permission `CAP_SYS_ADMIN`. On arm64 it
    /// also needs [`SampleScope::Cpu`], once for each CPU. 32-bit ARM can watch
    /// neither the kernel nor a whole CPU.
    ///
    /// Give 1, 2, 4 or 8 bytes, and an address that is a multiple of that. For
    /// [`Access::Execute`], give the size of an address in the kernel.
    /// `PowerPC` cannot watch code. Linux refuses to attach if it knows that the
    /// processor cannot watch this.
    #[must_use]
    pub fn watch(access: Access, address: u64, bytes: u64) -> Self {
        let kind = 5; // PERF_TYPE_BREAKPOINT
        Self {
            source: Counter::Other { kind, config: 0 },
            rate: Rate::Period(1),
            mode: SampleMode::User,
            scope: SampleScope::ThisThread,
            branches: None,
            watched: Some(Watched {
                access: access.code(),
                address,
                bytes,
            }),
            skid: None,
            settings: [0; 2],
        }
    }

    /// Select the execution domain explicitly. Some PMUs and permissions
    /// limit the available combinations. Linux reports this on attachment.
    #[must_use]
    pub fn mode(mut self, mode: SampleMode) -> Self {
        self.mode = mode;
        self
    }

    /// Select another thread or one CPU. Sample a
    /// whole machine with one attachment for each CPU.
    #[must_use]
    pub fn within(mut self, scope: SampleScope) -> Self {
        self.scope = scope;
        self
    }

    /// Let the processor record the branches before each sample. The program
    /// reads them with `Context::branches`. While the event is active on a
    /// CPU, programs of other types can take them with `branch_snapshot`.
    ///
    /// This needs a hardware counter such as [`Counter::Cycles`], and few
    /// virtual machines have the record. Linux then refuses to attach. The
    /// [mode](Self::mode) selects between branches of the application and of
    /// the kernel.
    #[must_use]
    pub fn branches(mut self, branches: Branches) -> Self {
        self.branches = Some(branches);
        self
    }

    /// Ask for samples at the instruction that caused them. Intel calls this
    /// PEBS and AMD calls it IBS.
    ///
    /// The program reads the address of that instruction with `Context::ip`.
    /// Stacks do not become precise: Linux still takes them where the
    /// processor stopped.
    ///
    /// This needs a hardware counter of an x86-64 processor, and few virtual
    /// machines have one that can do it. Linux then refuses to attach. For
    /// software counters and on other processors, it ignores the wish.
    ///
    /// AMD processors offer this for [`Counter::Cycles`], up to
    /// [`Skid::TryZero`], and not together with [`branches`](Self::branches).
    /// Many of them cannot tell the kernel from applications. Linux then
    /// refuses every [mode](Self::mode) until `.settings(0, 1)` lets it drop
    /// the other samples itself.
    ///
    /// Linux also records the call chain with each sample, as programs that
    /// read stacks could not attach otherwise. This can need `CAP_PERFMON`,
    /// even for the calling thread. Such a stack starts with a marker, which
    /// `Frames` omits. If the program skips frames, the marker counts as the
    /// first of them.
    #[must_use]
    pub fn precise(mut self, skid: Skid) -> Self {
        self.skid = Some(skid);
        self
    }

    /// Set `config1` and `config2` of `perf_event_attr`. Some events need
    /// them, such as loads slower than a limit. The files in
    /// `/sys/bus/event_source/devices/<PMU>/format` name their bits. A
    /// [watched address](Self::watch) has no such settings and ignores these.
    #[must_use]
    pub fn settings(mut self, config1: u64, config2: u64) -> Self {
        self.settings = [config1, config2];
        self
    }

    /// `precise_ip` of `perf_event_attr`, or zero.
    pub(crate) fn precision(self) -> u64 {
        self.skid.map_or(0, Skid::code)
    }

    /// `config1` and `config2` of `perf_event_attr`.
    pub(crate) fn words(self) -> [u64; 2] {
        self.settings
    }

    /// `branch_sample_type` of `perf_event_attr`, if there is one.
    pub(crate) fn branch_filter(self) -> Option<u64> {
        self.branches.map(|branches| branches.0)
    }

    /// Memory to watch, if this is not a counter.
    pub(crate) fn watched(self) -> Option<Watched> {
        self.watched
    }

    pub(crate) fn scope(self) -> SampleScope {
        self.scope
    }

    /// Perf type, config, sample interval and logical one-bit flags.
    pub(crate) fn attributes(self) -> (u32, u64, u64, u64) {
        let (kind, config) = self.source.code();
        let (interval, freq) = match self.rate {
            Rate::Period(units) => (units, 0),
            Rate::Frequency(hz) => (u64::from(hz), 1 << 10),
        };
        let exclusions = match self.mode {
            SampleMode::User => 1 << 5,   // exclude_kernel
            SampleMode::Kernel => 1 << 4, // exclude_user
            SampleMode::Both => 0,
        };
        (kind, config, interval, freq | exclusions | (1 << 6)) // exclude_hv
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_and_frequency_are_distinct_and_never_disable_sampling() {
        assert!(Sampling::period(Counter::Cycles, 0).is_err());
        assert!(Sampling::period(Counter::Cycles, 1 << 63).is_err());
        assert!(Sampling::frequency(Counter::CpuClock, 0).is_err());
        let rate = Sampling::frequency(Counter::TaskClock, 99).unwrap();
        assert_eq!(rate.attributes(), (1, 1, 99, 0x460));
        assert_eq!(
            rate.mode(SampleMode::Kernel).attributes(),
            (1, 1, 99, 0x450)
        );
        let pmu = Sampling::period(Counter::Instructions, 1 << 40).unwrap();
        assert_eq!(
            pmu.mode(SampleMode::Both).attributes(),
            (0, 1, 1 << 40, 0x40)
        );
    }
}
