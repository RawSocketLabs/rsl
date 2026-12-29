//! Compare plain and precise samples of a busy loop of this process, by the
//! instructions that they name.
//! Run it on a real machine with the companion object `profile`, as few virtual
//! machines have precise samples. It needs only `CAP_BPF` and `CAP_PERFMON`.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::Events;
use rsl_ebpf::program::{Counter, Hook, Sampling, Skid};

/// The busy loop. A division takes longer than the rest, so most of the time
/// belongs to it.
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn precise_hot(mut value: u64) -> u64 {
    for _ in 0..1000 {
        value = std::hint::black_box(u64::MAX - value) / std::hint::black_box(value | 3);
    }
    value
}

/// Take samples for one second, and count them by their distance from the start
/// of the loop's function. Print the most frequent ones.
fn sample(
    image: &Image<'_>,
    kernel: &Btf<'_>,
    title: &str,
    sampling: Sampling,
) -> Result<(), Box<dyn Error>> {
    // SAFETY: These calls only read the identity of this thread.
    let (process, thread) = unsafe { (libc::getpid(), libc::gettid()) };
    let owner = (u64::try_from(process)? << 32) | u64::try_from(thread)?;
    let mut globals = Globals::default();
    globals.set("OWNER", owner)?;
    globals.set("SKIP", 0u32)?;
    let mut app = image.bind_for(&globals, kernel)?.load()?;
    let mut samples: Events<[u64; 4]> = app.events("SAMPLES")?;

    let mut out = io::stdout().lock();
    let link = match Hook::PerfEvent(sampling).install(&mut app, "sample") {
        Ok(link) => link,
        Err(error) => {
            writeln!(out, "{title}: not on this machine: {error}")?;
            return Ok(());
        }
    };
    let base = precise_hot as *const () as u64;
    let (mut places, mut stacks, mut total) = (BTreeMap::<u64, usize>::new(), 0, 0);
    let start = Instant::now();
    let mut value = 1;
    while start.elapsed() < Duration::from_secs(1) {
        value = precise_hot(value);
        while let Some([stack, _, _, address]) = samples.read()? {
            total += 1;
            stacks += usize::from(stack >> 63 == 0);
            *places.entry(address.wrapping_sub(base)).or_default() += 1;
        }
    }
    drop(link);

    writeln!(out, "{title}: {total} samples, {stacks} with a stack")?;
    let mut places: Vec<_> = places.into_iter().collect();
    places.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    for (distance, count) in places.into_iter().take(6) {
        writeln!(out, "{count:>8} precise_hot+{distance:#x}")?;
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args_os().nth(1).ok_or("usage: precise OBJECT")?;
    let object = fs::read(path)?;
    let image = Image::parse(&object)?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let kernel = Btf::parse(&kernel)?;
    let cycles = Sampling::period(Counter::Cycles, 1_000_000)?;
    sample(&image, &kernel, "plain", cycles)?;

    // AMD cannot leave out the kernel itself here, so Linux has to.
    let amd = Path::new("/sys/bus/event_source/devices/ibs_op/format/swfilt").exists();
    let filter = u64::from(amd);
    for (title, skid) in [
        ("constant", Skid::Constant),
        ("try zero", Skid::TryZero),
        ("zero", Skid::Zero),
    ] {
        sample(
            &image,
            &kernel,
            title,
            cycles.precise(skid).settings(0, filter),
        )?;
    }
    Ok(())
}
