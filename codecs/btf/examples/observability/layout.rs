//! Application layouts for a native 64-bit Linux process.

use btf::{Btf, Error, Field};

/// Host load and memory counters from sysinfo(2).
pub(super) struct Host {
    /// Seconds since boot.
    uptime: Field<i64>,

    /// Number of processes.
    procs: Field<u16>,

    /// Free memory in units of `unit` bytes.
    free: Field<u64>,

    /// Bytes per memory unit.
    unit: Field<u32>,
}

impl Host {
    pub(super) fn resolve(btf: &Btf<'_>) -> Result<Self, Error> {
        let sys = btf.unique_struct("sysinfo")?;
        Ok(Self {
            uptime: sys.member("uptime")?.integer()?,
            procs: sys.member("procs")?.integer()?,
            free: sys.member("freeram")?.integer()?,
            unit: sys.member("mem_unit")?.integer()?,
        })
    }

    pub(super) fn read(&self, sample: &[u8]) -> Result<(i64, u16, u64, u32), Error> {
        Ok((
            self.uptime.read(sample)?,
            self.procs.read(sample)?,
            self.free.read(sample)?,
            self.unit.read(sample)?,
        ))
    }
}

/// Process counters from getrusage(2).
pub(super) struct Process {
    /// Whole seconds of system CPU time.
    seconds: Field<i64>,

    /// Remaining microseconds of system CPU time.
    micros: Field<i64>,

    /// Peak resident set in KiB.
    rss: Field<i64>,

    /// Minor page faults.
    faults: Field<i64>,
}

impl Process {
    pub(super) fn resolve(btf: &Btf<'_>) -> Result<Self, Error> {
        let usage = btf.unique_struct("rusage")?;
        let system = usage.member("ru_stime")?;
        Ok(Self {
            seconds: system.member("tv_sec")?.integer()?,
            micros: system.member("tv_usec")?.integer()?,
            rss: usage.member("ru_maxrss")?.integer()?,
            faults: usage.member("ru_minflt")?.integer()?,
        })
    }

    pub(super) fn read(&self, sample: &[u8]) -> Result<(i64, i64, i64, i64), Error> {
        Ok((
            self.seconds.read(sample)?,
            self.micros.read(sample)?,
            self.rss.read(sample)?,
            self.faults.read(sample)?,
        ))
    }
}

/// Per-connection counters from `getsockopt(TCP_INFO)`.
pub(super) struct Tcp {
    /// Connection state.
    state: Field<u8>,

    /// Smoothed round-trip time in microseconds.
    rtt: Field<u32>,

    /// Congestion window in segments.
    window: Field<u32>,

    /// Bytes acknowledged.
    acked: Field<u64>,
}

impl Tcp {
    pub(super) fn resolve(btf: &Btf<'_>) -> Result<Self, Error> {
        let tcp = btf.unique_struct("tcp_info")?;
        Ok(Self {
            state: tcp.member("tcpi_state")?.integer()?,
            rtt: tcp.member("tcpi_rtt")?.integer()?,
            window: tcp.member("tcpi_snd_cwnd")?.integer()?,
            acked: tcp.member("tcpi_bytes_acked")?.integer()?,
        })
    }

    pub(super) fn read(&self, sample: &[u8]) -> Result<(u8, u32, u32, u64), Error> {
        Ok((
            self.state.read(sample)?,
            self.rtt.read(sample)?,
            self.window.read(sample)?,
            self.acked.read(sample)?,
        ))
    }
}
