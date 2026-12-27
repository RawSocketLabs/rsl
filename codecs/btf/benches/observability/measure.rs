//! Replay the trusted, native samples from examples/observability.

#![forbid(unsafe_code)]

#[path = "../../examples/observability/layout.rs"]
mod layout;

use std::hint::black_box;
use std::path::Path;
use std::time::Instant;
use std::{env, fs};

use btf::{Btf, Error};
use layout::{Host, Process, Tcp};

type Layout = (Host, Process, Tcp);
type Sample = [Vec<u8>; 3];
type Values = (
    (i64, u16, u64, u32),
    (i64, i64, i64, i64),
    (u8, u32, u32, u64),
);

fn resolve(btf: &Btf<'_>) -> Result<Layout, Error> {
    Ok((
        Host::resolve(btf)?,
        Process::resolve(btf)?,
        Tcp::resolve(btf)?,
    ))
}

// Hold the call boundary equal. Otherwise the compiler can inline just one
// decoder into the timing loop, changing register pressure and the result.
#[inline(never)]
fn read(layout: &Layout, [sys, process, tcp]: &Sample) -> Result<Values, Error> {
    Ok((
        layout.0.read(sys)?,
        layout.1.read(process)?,
        layout.2.read(tcp)?,
    ))
}

// Control for callers who already keep offsets and know the native ABI.
fn offsets(btf: &Btf<'_>) -> Result<[u32; 12], Error> {
    let sys = btf.unique_struct("sysinfo")?;
    let proc = btf.unique_struct("rusage")?;
    let time = proc.member("ru_stime")?;
    let tcp = btf.unique_struct("tcp_info")?;
    Ok([
        sys.member("uptime")?.byte_offset()?,
        sys.member("procs")?.byte_offset()?,
        sys.member("freeram")?.byte_offset()?,
        sys.member("mem_unit")?.byte_offset()?,
        time.member("tv_sec")?.byte_offset()?,
        time.member("tv_usec")?.byte_offset()?,
        proc.member("ru_maxrss")?.byte_offset()?,
        proc.member("ru_minflt")?.byte_offset()?,
        tcp.member("tcpi_state")?.byte_offset()?,
        tcp.member("tcpi_rtt")?.byte_offset()?,
        tcp.member("tcpi_snd_cwnd")?.byte_offset()?,
        tcp.member("tcpi_bytes_acked")?.byte_offset()?,
    ])
}

#[inline(never)]
fn native(at: &[u32; 12], [sys, process, tcp]: &Sample) -> Result<Values, Error> {
    macro_rules! get {
        ($bytes:ident, $index:literal, $ty:ty) => {{
            let offset = at[$index];
            let short = Error::ShortSample(offset);
            let start = usize::try_from(offset).map_err(|_| short)?;
            let end = start.checked_add(size_of::<$ty>()).ok_or(short)?;
            let word = $bytes.get(start..end).ok_or(short)?;
            <$ty>::from_ne_bytes(word.try_into().unwrap())
        }};
    }
    Ok((
        (
            get!(sys, 0, i64),
            get!(sys, 1, u16),
            get!(sys, 2, u64),
            get!(sys, 3, u32),
        ),
        (
            get!(process, 4, i64),
            get!(process, 5, i64),
            get!(process, 6, i64),
            get!(process, 7, i64),
        ),
        (
            get!(tcp, 8, u8),
            get!(tcp, 9, u32),
            get!(tcp, 10, u32),
            get!(tcp, 11, u64),
        ),
    ))
}

// Calibrate a batch to at least 2 ms. Each batch cycles through the same 64 captures.
fn time<T>(label: &str, op: impl Fn(usize) -> T) {
    let batch = |n| {
        let start = Instant::now();
        for i in 0..n {
            black_box(op(i % 64));
        }
        start.elapsed().as_nanos()
    };
    let mut n = 64;
    while batch(n) < 2_000_000 {
        n *= 2;
    }
    for _ in 0..11 {
        println!("{label} {:.3}", batch(n) as f64 / n as f64);
    }
}

fn main() {
    let mut args = env::args_os().skip(1);
    let bytes = fs::read(args.next().unwrap()).unwrap();
    let btf = Btf::parse(&bytes).unwrap();
    let samples: Vec<Sample> = args
        .map(|dir| {
            ["sysinfo", "rusage", "tcp_info"]
                .map(|file| fs::read(Path::new(&dir).join(file)).unwrap())
        })
        .collect();
    assert_eq!(samples.len(), 64);
    let fields = resolve(&btf).unwrap();
    let raw = offsets(&btf).unwrap();
    for sample in &samples {
        assert_eq!(
            read(&fields, sample).unwrap(),
            native(&raw, sample).unwrap()
        );
    }
    println!("layout_bytes {}", size_of::<Layout>());
    println!("offset_bytes {}", size_of_val(&raw));
    for round in 0..6 {
        for i in 0..5 {
            match (round + i) % 5 {
                0 => time("offset_setup", |_| offsets(black_box(&btf)).unwrap()),
                1 => time("typed_setup", |_| resolve(black_box(&btf)).unwrap()),
                2 => time("offset_read", |n| {
                    native(black_box(&raw), black_box(&samples[n])).unwrap()
                }),
                3 => time("typed_read", |n| {
                    read(black_box(&fields), black_box(&samples[n])).unwrap()
                }),
                _ => time("resolve_and_read", |n| {
                    let once = resolve(black_box(&btf)).unwrap();
                    read(&once, black_box(&samples[n])).unwrap()
                }),
            }
        }
    }
}
