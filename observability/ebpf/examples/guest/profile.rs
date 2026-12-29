//! CPU profile of a known function in this guest. Capture IDs in the
//! interrupt handler, aggregate first and resolve each unique stack once.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{PerCpuCounters, RingMap, StackTraces, counter, take};
use rsl_ebpf::probe::Symbols;
use rsl_ebpf::program::{Counter, Hook, ProbeFile, Sampling, Skid};
use rsl_ebpf::stack::{Format, Frame, Id};

use super::{Result, contracts};

/// The known CPU-bound function. Preserve the entry and symbol for both
/// the runtime anchor and the independent sampled-location check.
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn rsl_profile_hot(mut x: u64) -> u64 {
    for _ in 0..100_000 {
        x = std::hint::black_box(x.rotate_left(9).wrapping_mul(17) ^ 0x513a);
    }
    x
}

fn burn(duration: Duration) -> u64 {
    let stop = Instant::now() + duration;
    let mut passes = 0;
    while Instant::now() < stop {
        std::hint::black_box(rsl_profile_hot(passes));
        passes += 1;
    }
    passes
}

/// Results in one map's key space. Keep helper failures separate from
/// successful IDs, including ID zero.
#[derive(Default)]
struct Distribution {
    /// Sample count for each captured stack.
    counts: BTreeMap<Id, u64>,

    /// Counter units attributed to each successful call chain.
    units: BTreeMap<Id, u128>,

    /// Negative helper results grouped by errno.
    errors: BTreeMap<i64, u64>,
}

impl Distribution {
    fn add(&mut self, value: &[u8], period: u64) -> Result<()> {
        let signed = i64::from_ne_bytes(value.try_into()?);
        match Id::from_helper(signed) {
            Ok(id) => {
                *self.counts.entry(id).or_default() += 1;
                *self.units.entry(id).or_default() += u128::from(period);
            }
            Err(error) if error < 0 => *self.errors.entry(error).or_default() += 1,
            Err(_) => return Err("invalid positive stack ID".into()),
        }
        Ok(())
    }

    fn report(
        &self,
        stacks: &StackTraces,
        symbols: &Symbols<'_, '_>,
        total: u64,
        negative: bool,
    ) -> Result<()> {
        let mut buffer = vec![0; stacks.value_size()];
        let mut keys = BTreeSet::new();
        let mut previous = None;
        while let Some(key) = stacks.next_id(previous)? {
            if !keys.insert(key) || keys.len() > self.counts.len() {
                return Err("stack map walk restarted or found an unreported key".into());
            }
            previous = Some(key);
        }
        if keys.iter().ne(self.counts.keys()) {
            return Err("sampled IDs and map contents diverged".into());
        }

        let mut hot = 0;
        let mut hot_units = 0;
        let mut depth = 0;
        let mut build_ids = 0;
        let mut ips = 0;
        for (&key, occurrences) in &self.counts {
            let mut frames = stacks.read(key, &mut buffer)?;
            depth = depth.max(frames.len());
            let leaf = frames.next().ok_or("empty captured stack")?;
            match leaf {
                Frame::Ip(_) => ips += occurrences,
                Frame::BuildId { .. } => build_ids += occurrences,
            }
            if symbols
                .resolve(leaf)
                .is_some_and(|symbol| symbol.name == "rsl_profile_hot")
            {
                hot += occurrences;
                hot_units += self.units[&key];
            }
        }
        let failed: u64 = self.errors.values().sum();
        writeln!(
            io::stdout().lock(),
            "stack format={:?} samples={total} distinct={} max_depth={depth} hot={hot} hot_units={hot_units} ips={ips} build_ids={build_ids} failed={failed} errors={:?}",
            stacks.format(),
            keys.len(),
            self.errors
        )?;

        // Without frame pointers, Linux for 32-bit ARM finds only the first
        // function. On s390x it follows the back chain, which Rust does not
        // write. It reads no stacks of MIPS programs at all.
        let least = if cfg!(any(target_arch = "arm", target_arch = "s390x")) {
            1
        } else {
            2
        };
        if total == 0
            || ips + build_ids + failed != total
            || (negative && failed != total)
            || (!negative && (hot == 0 || hot_units == 0 || depth < least))
        {
            return Err("sample accounting or hot function attribution failed".into());
        }

        // Stop writers before deleting. Clearing a bucket invalidates
        // every outstanding sample that used its ID.
        for key in keys {
            if stacks.read(key, &mut buffer[..7]).is_ok() {
                return Err("short stack buffer accepted".into());
            }
            stacks.delete(key)?;
            if stacks.read(key, &mut buffer).unwrap_err().kind() != io::ErrorKind::NotFound {
                return Err("deleted stack is still present".into());
            }
        }
        if stacks.next_id(None)?.is_some() {
            return Err("stack map still populated".into());
        }
        Ok(())
    }
}

fn profile(
    image: &Image<'_>,
    symbols: &Symbols<'_, '_>,
    sampling: Sampling,
    skip: u8,
) -> Result<()> {
    let mut globals = contracts::owner()?;
    globals.set("SKIP", u32::from(skip))?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let mut app = image.bind_for(&globals, &Btf::parse(&kernel)?)?.load()?;
    if take::<StackTraces>(&mut app, "TOTALS").is_ok() {
        return Err("stack conversion accepted a per-CPU counter".into());
    }
    let totals: PerCpuCounters = take(&mut app, "TOTALS")?;
    let samples: RingMap = take(&mut app, "SAMPLES")?;
    let addresses: StackTraces = take(&mut app, "ADDRESSES")?;
    let builds: StackTraces = take(&mut app, "BUILDS")?;
    if addresses.format() != Format::Addresses
        || builds.format() != Format::BuildIds
        || addresses.depth() != 32
        || builds.depth() != 32
    {
        return Err("unexpected stack layout".into());
    }

    // SAFETY: Fresh, unpinned map and exactly one consumer.
    let mut reader = unsafe { samples.reader()? };
    let hook = Hook::PerfEvent(sampling);
    let link = hook
        .install(&mut app, "sample")
        .map_err(|e| format!("installing {sampling:?}: {e}"))?;
    let passes = burn(Duration::from_millis(180));
    drop(link);
    let interrupts = counter(&totals, 0)?;
    let sent = counter(&totals, 1)?;
    let lost = counter(&totals, 2)?;
    burn(Duration::from_millis(12));
    writeln!(
        io::stdout().lock(),
        "profile {sampling:?} skip={skip} passes={passes} interrupts={interrupts} sent={sent} lost={lost}"
    )?;
    if passes == 0 || interrupts != sent + lost || lost != 0 || counter(&totals, 0)? != interrupts {
        return Err("sample loss or failed detach".into());
    }

    let mut plain = Distribution::default();
    let mut identified = Distribution::default();
    let mut hot = 0;
    let mut buffer = vec![0; addresses.value_size()];
    while let Some(record) = reader.read()? {
        let payload: &[u8; 32] = record.data().try_into()?;
        let period = u64::from_ne_bytes(payload[16..24].try_into()?);
        let address = u64::from_ne_bytes(payload[24..].try_into()?);
        let ip = Frame::Ip(address);

        // A hardware counter can stop the thread just after it entered the
        // kernel. The stack of the application then starts elsewhere.
        let in_kernel = address >> 63 != 0;
        if symbols
            .resolve(ip)
            .is_some_and(|symbol| symbol.name == "rsl_profile_hot")
        {
            hot += 1;
        }
        if let Ok(id) = Id::from_helper(i64::from_ne_bytes(payload[..8].try_into()?)) {
            let first = addresses.read(id, &mut buffer)?.next();
            if !in_kernel && first != Some(ip) {
                return Err(format!("stopped at {ip:x?}, but the stack has {first:x?}").into());
            }
        }
        plain.add(&payload[..8], period)?;
        identified.add(&payload[8..16], period)?;
        record.consume();
    }
    reader.publish();
    writeln!(io::stdout().lock(), "instructions hot={hot}")?;
    if hot == 0 {
        return Err("no sample stopped in the hot function".into());
    }
    let negative = skip != 0 || cfg!(target_arch = "mips64");
    plain.report(&addresses, symbols, sent, negative)?;
    identified.report(&builds, symbols, sent, negative)
}

fn cases(path: &str, settings: &[(Sampling, u8)]) -> Result<()> {
    let bytes = fs::read(path)?;
    let image = Image::parse(&bytes)?;
    let executable = ProbeFile::current()?;
    let elf = executable.image()?;
    let symbols = elf
        .symbols()?
        .with_anchor("rsl_profile_hot", rsl_profile_hot as *const () as u64)?;
    for &(sampling, skip) in settings {
        profile(&image, &symbols, sampling, skip)?;
    }
    Ok(())
}

pub(super) fn run() -> Result<()> {
    if cfg!(target_arch = "mips64") {
        writeln!(io::stdout(), "not tested on this processor: user stacks")?;
    }
    let periodic = Sampling::period(Counter::TaskClock, 1_000_000)?;
    let adaptive = Sampling::frequency(Counter::CpuClock, 199)?;
    cases(
        "/profile.o",
        &[(periodic, 0), (adaptive, 0), (periodic, u8::MAX)],
    )?;

    // A clock is no more precise for this, but a program that reads stacks
    // attaches only if the event records call chains. For MIPS programs, that
    // chain is empty.
    if cfg!(target_arch = "mips64") {
        return Ok(());
    }
    cases("/profile.o", &[(periodic.precise(Skid::TryZero), 0)])
}

/// Require a real PMU event on the guest. Never substitute a clock.
pub(super) fn hardware() -> Result<()> {
    let cycles = Sampling::period(Counter::Cycles, 4_000_000)?;
    let retired = Sampling::period(Counter::Instructions, 5_000_000)?;
    cases("/pmu.o", &[(cycles, 0), (retired, 0)])
}
