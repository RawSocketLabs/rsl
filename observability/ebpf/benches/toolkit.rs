//! Warm in-process timings. Each printed sample is a mean over a batch.
//! Optional object and kernel inputs are read once, outside the timer.

#[path = "../tests/support/elf.rs"]
mod elf;

use std::env;
use std::error::Error;
use std::fs::File;
use std::hint::black_box;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rsl_ebpf::btf::{Btf, Kind, PointerSize};
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::probe::Executable;
use rsl_ebpf::stack::{Format, Frame, Frames};
use rsl_ebpf::{ring, testing};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn batch<T>(iterations: u32, run: &mut impl FnMut() -> T) -> Duration {
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(run());
    }
    start.elapsed()
}

/// Use integral picoseconds internally so the fastest cases keep precision.
fn measure<T>(name: &str, units: u32, mut run: impl FnMut() -> T) -> io::Result<()> {
    let mut iterations = 1;
    while batch(iterations, &mut run) < Duration::from_millis(5) && iterations < 1 << 23 {
        iterations *= 2;
    }
    let operations = u128::from(iterations) * u128::from(units);
    let mut samples = [0u128; 21];
    for sample in &mut samples {
        *sample = batch(iterations, &mut run).as_nanos() * 1000 / operations;
    }
    samples.sort_unstable();
    let ns = |ps: u128| format!("{}.{:03}", ps / 1000, ps % 1000);
    writeln!(
        io::stdout().lock(),
        "{name:<30} {operations:>10} {:>14} {:>14} {:>14}",
        ns(samples[2]),
        ns(samples[10]),
        ns(samples[18])
    )
}

fn object(bytes: &[u8]) -> Result<()> {
    let image = Image::parse(bytes)?;
    let mut overrides = Globals::default();
    for (name, global) in image.globals() {
        match global.size {
            4 => overrides.set(name, 1u32).expect("unique exported name"),
            8 => overrides.set(name, 1u64).expect("unique exported name"),
            _ => {}
        }
    }
    let plan = image.bind(&overrides)?;
    writeln!(
        io::stdout().lock(),
        "# ELF bytes={} entries={} maps={} bindings={}",
        bytes.len(),
        plan.programs().len(),
        plan.inventory().maps.len(),
        overrides.iter().len()
    )?;
    measure("elf.parse", 1, || Image::parse(black_box(bytes)).unwrap())?;
    measure("elf.inventory", 1, || {
        black_box(&image).inventory().unwrap()
    })?;
    #[cfg(feature = "bindings")]
    {
        let generator = rsl_ebpf::bindings::Generator::default();
        let source = generator.object(&image)?;
        writeln!(
            io::stdout().lock(),
            "# object bindings bytes={}",
            source.len()
        )?;
        measure("bindings.object", 1, || {
            generator.object(black_box(&image)).unwrap()
        })?;
    }
    measure("elf.validate", 1, || {
        image.validate(black_box(&overrides)).unwrap();
    })?;
    measure("elf.bind", 1, || image.bind(black_box(&overrides)).unwrap())?;
    measure("elf.parse_and_bind", 1, || {
        Image::parse(black_box(bytes))
            .unwrap()
            .bind(black_box(&overrides))
            .unwrap()
    })?;
    Ok(())
}

fn kernel(bytes: &[u8]) -> Result<()> {
    let btf = Btf::parse(bytes)?.with_pointer_size(PointerSize::Bits64);
    if let Some(path) = env::var_os("RSL_CORE_OBJECT") {
        let bytes = std::fs::read(path)?;
        let image = Image::parse(&bytes)?;
        let bindings = Globals::default();
        let plan = image.bind_for(&bindings, &btf)?;
        let patches: usize = plan
            .programs()
            .map(|(_, p)| p.core_relocations().len())
            .sum();
        assert!(patches > 0, "the CO-RE benchmark needs relocation records");
        writeln!(
            io::stdout().lock(),
            "# CO-RE ELF bytes={} linked patches={patches}",
            bytes.len()
        )?;
        measure("elf.bind_for", 1, || {
            image
                .bind_for(black_box(&bindings), black_box(&btf))
                .unwrap()
        })?;
    }
    let task = btf.unique_struct("task_struct")?;
    let field = task.member("pid")?.integer::<i32>()?;
    let sample = vec![0u8; task.size_bytes() as usize];
    let getpid = ["__x64_sys_getpid", "__do_sys_getpid"]
        .into_iter()
        .find(|&n| btf.function_id(n).is_ok());
    writeln!(
        io::stdout().lock(),
        "# kernel BTF bytes={} types={} index_bytes={}",
        bytes.len(),
        btf.type_count(),
        btf.index_bytes()
    )?;
    measure("btf.parse", 1, || Btf::parse(black_box(bytes)).unwrap())?;
    #[cfg(feature = "bindings")]
    {
        let generator = rsl_ebpf::bindings::Generator::default();
        let fields = ["pid", "tgid"];
        let source = generator.fields(&btf, "task_struct", &fields)?;
        writeln!(
            io::stdout().lock(),
            "# field bindings bytes={}",
            source.len()
        )?;
        measure("bindings.fields", 1, || {
            generator
                .fields(black_box(&btf), "task_struct", black_box(&fields))
                .unwrap()
        })?;
    }
    measure("btf.struct_and_member", 1, || {
        btf.unique_struct(black_box("task_struct"))
            .unwrap()
            .member(black_box("pid"))
            .unwrap()
            .integer::<i32>()
            .unwrap()
    })?;
    measure("btf.cached_struct_member", 1, || {
        task.member(black_box("pid"))
            .unwrap()
            .integer::<i32>()
            .unwrap()
    })?;
    measure("btf.field_read", 1, || {
        black_box(field).read(black_box(&sample)).unwrap()
    })?;
    if let Some(name) = getpid {
        measure("btf.function_id", 1, || {
            btf.function_id(black_box(name)).unwrap()
        })?;
    }
    if btf.typedef_id("btf_trace_sys_enter").is_ok() {
        measure("btf.typedef_id", 1, || {
            btf.typedef_id(black_box("btf_trace_sys_enter")).unwrap()
        })?;
    }
    kernel_queries(&btf, getpid)
}

fn kernel_queries(btf: &Btf<'_>, getpid: Option<&str>) -> Result<()> {
    let many: Vec<&str> = btf
        .definitions()
        .filter(|d| d.kind() == Kind::Function)
        .filter_map(|d| btf.identifier_at(d.name_offset()).ok())
        .filter_map(|name| core::str::from_utf8(name).ok())
        .filter(|name| btf.function_id(name).is_ok())
        .take(1000)
        .collect();
    if many.len() == 1000 {
        measure("btf.function_ids_1000", 1, || {
            btf.function_ids(black_box(&many)).unwrap()
        })?;
    }
    if let Some(name) = getpid {
        let kfunc_elf = kfunc_fixture(name);
        let kfunc_image = Image::parse(&kfunc_elf)?;
        let empty = Globals::default();
        let _ = kfunc_image.bind_for(&empty, btf)?;
        measure("elf.bind_kfunc", 1, || {
            kfunc_image
                .bind_for(black_box(&empty), black_box(btf))
                .unwrap()
        })?;
    }
    Ok(())
}

/// Minimal relocatable BPF ELF with a single external kernel function call.
fn kfunc_fixture(name: &str) -> Vec<u8> {
    use object::write::{Object, Relocation, Symbol, SymbolSection};
    use object::{
        Architecture, BinaryFormat, Endianness, RelocationFlags, SectionKind, SymbolFlags,
        SymbolKind, SymbolScope,
    };
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    let _ = elf::section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
    let call = elf::instruction(0x85, 1, -1);
    let exit = elf::instruction(0x95, 0, 0);
    let body = [call, exit].concat();
    let trace = elf::section(&mut file, "tp/test/event", SectionKind::Text, &body);
    elf::symbol(&mut file, trace, "entry", SymbolKind::Text, 0, 16);
    let kfunc = file.add_symbol(Symbol {
        name: name.as_bytes().to_vec(),
        value: 0,
        size: 0,
        kind: SymbolKind::Unknown,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Undefined,
        flags: SymbolFlags::None,
    });
    file.add_relocation(
        trace,
        Relocation {
            offset: 0,
            symbol: kfunc,
            addend: 0,
            flags: RelocationFlags::Elf { r_type: 10 },
        },
    )
    .unwrap();
    file.write().unwrap()
}

fn drain(reader: &ring::Reader) -> usize {
    let end = reader.producer();
    let mut count = 0;
    while let Some(record) = reader.read_before(end).unwrap() {
        black_box(record.data());
        record.consume();
        count += 1;
    }
    count
}

fn records() -> Result<()> {
    const RECORDS: u32 = 256;
    let (mut tx, mut rx) = testing::ring(65536)?;
    for _ in 0..RECORDS {
        tx.push(&[1; 16])?;
    }
    assert_eq!(drain(&rx), RECORDS as usize);
    measure("ring.header", 1, || {
        ring::inspect(black_box(65536), black_box(0), black_box(24), |_| {
            black_box(16)
        })
        .unwrap()
    })?;
    measure("ring.replay_16B", RECORDS, || {
        rx.rewind();
        drain(&rx)
    })?;
    rx.publish();
    measure("ring.push_and_drain_16B", RECORDS, || {
        for _ in 0..RECORDS {
            tx.push(black_box(&[1; 16])).unwrap();
        }
        let n = drain(&rx);
        rx.publish();
        n
    })?;
    assert_eq!(rx.published(), rx.producer());

    // Benchmark user-ring Writer::reserve + commit on a private memfd.
    let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) })?;
    let capacity = 65536usize;
    let total = 2 * (page + capacity);
    let fd = unsafe { libc::memfd_create(c"rsl-bench-writer".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let file = unsafe { File::from_raw_fd(fd) };
    file.set_len(total as u64)?;
    // SAFETY: Map one read-write page for the synthetic consumer cursor.
    let consumer_ptr = unsafe {
        libc::mmap(
            ptr::null_mut(),
            page,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        )
    };
    if consumer_ptr == libc::MAP_FAILED {
        return Err(io::Error::last_os_error().into());
    }
    let mut writer = unsafe { ring::Writer::map(&file, 65536) }?;
    let mut consumed = 0usize;
    let res = measure("ring.writer_16B", RECORDS, || {
        for _ in 0..RECORDS {
            let mut room = writer.reserve(16).unwrap().unwrap();
            room.copy_from_slice(black_box(&[1; 16]));
            room.commit();
        }
        consumed = consumed.wrapping_add(RECORDS as usize * 24);
        // SAFETY: First word of the consumer page is the consumer cursor.
        let cursor = unsafe { &*(consumer_ptr.cast::<AtomicUsize>()) };
        cursor.store(consumed, Ordering::Release);
        RECORDS
    });
    // SAFETY: `consumer_ptr` came from the matching `mmap` above.
    unsafe { libc::munmap(consumer_ptr, page) };
    res?;
    Ok(())
}

fn stack_records() -> io::Result<()> {
    for (name, format) in [
        ("stack.addresses_32", Format::Addresses),
        ("stack.build_ids_32", Format::BuildIds),
    ] {
        let width = format.width();
        let mut record = vec![0; 32 * width];
        for (i, slot) in record.chunks_exact_mut(width).enumerate() {
            if format == Format::BuildIds {
                let status = if i % 3 == 0 { 2i32 } else { 1i32 };
                slot[..4].copy_from_slice(&status.to_ne_bytes());
                slot[4..24].fill(0x55);
            }
            slot[width - 8..].copy_from_slice(&(i as u64 + 4096).to_ne_bytes());
        }
        measure(name, 1, || {
            let frames = Frames::parse(format, black_box(&record)).unwrap();
            for frame in frames {
                black_box(frame);
            }
        })?;
    }
    Ok(())
}

fn main() -> Result<()> {
    writeln!(
        io::stdout().lock(),
        "{:<30} {:>10} {:>14} {:>14} {:>14}",
        "operation",
        "ops/batch",
        "p10 ns/op",
        "median ns/op",
        "p90 ns/op"
    )?;
    let bytes = match env::var_os("RSL_BPF_OBJECT") {
        Some(path) => std::fs::read(path)?,
        None => elf::fixture(1, 0, false, 1),
    };
    object(&bytes)?;
    records()?;
    stack_records()?;
    if let Some(path) = env::var_os("RSL_PROBE_IMAGE") {
        let bytes = std::fs::read(path)?;
        let image = Executable::parse(&bytes)?;
        let function = image.function("rsl_work")?;
        let anchor = 0x1_0000_0000;
        let symbols = image.symbols()?.with_anchor("rsl_work", anchor)?;
        let frame = Frame::Ip(anchor + 1);
        assert_eq!(symbols.resolve(frame).unwrap().displacement, 1);
        measure("stack.symbol_index", 1, || {
            black_box(&image).symbols().unwrap()
        })?;
        measure("stack.resolve", 1, || symbols.resolve(black_box(frame)))?;
        let sites = image.usdt()?;
        assert_eq!(sites.len(), 2);
        writeln!(
            io::stdout().lock(),
            "# provider bytes={} function={} sites={}",
            bytes.len(),
            function,
            sites.len()
        )?;
        measure("probe.parse", 1, || {
            Executable::parse(black_box(&bytes)).unwrap()
        })?;
        measure("probe.function", 1, || {
            image.function(black_box("rsl_work")).unwrap()
        })?;
        measure("probe.usdt_sites", 1, || image.usdt().unwrap())?;
        measure("probe.argument", 1, || {
            black_box(&sites[0]).x86_64_arguments().unwrap()
        })?;
    }
    if let Some(path) = env::var_os("RSL_KERNEL_BTF") {
        kernel(&std::fs::read(path)?)?;
    } else if env::var_os("RSL_CORE_OBJECT").is_some() {
        return Err("RSL_CORE_OBJECT requires RSL_KERNEL_BTF".into());
    }
    Ok(())
}
