//! Run the programs of the object `arenas`, and use the memory that they
//! share with this process.

use std::ffi::CStr;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::mem::offset_of;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{Arena, Array, MapData, pinned_map, take};
use rsl_ebpf::{ArenaPtr, Plain};

use super::helpers::App;
use super::timers::call;
use super::{Result, page_size};

#[derive(Clone, Copy, Debug, PartialEq, Plain)]
#[repr(C)]
struct Root {
    first: ArenaPtr<Node>,
    count: u64,
    small: u32,
    signed: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Plain)]
#[repr(C)]
struct Node {
    next: ArenaPtr<Node>,
    value: u64,
}

/// What the programs have to know.
fn globals() -> Result<Globals<'static>> {
    let mut globals = Globals::default();
    globals.set("PAGE", page_size())?;
    if cfg!(target_arch = "loongarch64") {
        globals.set("ATOMICS", 0u32)?;
        writeln!(
            io::stdout(),
            "not tested on this processor: atomic changes in arenas"
        )?;
    }
    Ok(globals)
}

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let bytes = fs::read("/arenas.o")?;
    let image = Image::parse(&bytes)?;
    let mut app = App::load("arenas", &image.bind_for(&globals()?, &btf)?)?;

    // The object says how large the root is. A rejected map can be tried
    // again, and keeps its memory.
    assert!(take::<Arena<u64>>(&mut app.object, "HEAP").is_err());
    let heap: Arena<Root> = take(&mut app.object, "HEAP")?;
    assert_eq!(heap.byte_len() as u64, 64 * page_size());
    assert_eq!(heap.root_ptr().address() % (1 << 32), 0x1_0000);

    lists(&mut app, &heap)?;
    call(&mut app, "change", 2)?;
    changes(&heap);
    call(&mut app, "stray", 3)?;
    strays(&heap);
    call(&mut app, "release", 4)?;
    freed(&mut app, &heap)?;
    owners(heap)?;
    pins(&image, &btf)?;

    let small: Arena<u64> = take(&mut app.object, "SMALL")?;
    call(&mut app, "fill", 5)?;
    assert_eq!(small.root(), 1);
    let last = small.root_ptr().byte_add(4 * page_size() - 8);
    assert_eq!(small.get(last), Some(6));
    assert_eq!(small.get(last.add(1)), None);
    Ok(())
}

/// Follow a list of the programs, and let them follow one from here.
fn lists(app: &mut App, heap: &Arena<Root>) -> Result<()> {
    call(app, "build", 0)?;
    let root = heap.root();
    assert_eq!(root.count, 10);
    let mut at = root.first;
    let mut values = Vec::new();
    while let Some(node) = heap.get(at) {
        values.push(node.value);
        at = node.next;
    }
    assert!(at.is_null());
    assert_eq!(values, [10, 9, 8, 7, 6, 5, 4, 3, 2, 1]);

    // Leave the page of the program alone. This one has no memory yet.
    let page = heap.root_ptr().byte_add(20 * page_size()).cast::<Node>();
    heap.populate(page, 300)?;
    for index in 0..300 {
        let next = if index == 299 {
            root.first
        } else {
            page.add(index + 1)
        };
        assert!(heap.set(page.add(index), &Node { next, value: 1000 }));
    }
    let first = heap.root_ptr().cast::<ArenaPtr<Node>>();
    assert_eq!(heap.swap(first, page), Some(root.first));
    call(app, "walk", 1)?;
    assert_eq!(heap.root().count, 300 * 1000 + 55);
    Ok(())
}

/// Every change in one step, on what `change` left.
fn changes(heap: &Arena<Root>) {
    let root = heap.root();
    assert_eq!((root.count, root.small, root.signed), (5, 5, 7));

    let member = |offset: usize| heap.root_ptr().byte_add(offset as u64);
    let count = member(offset_of!(Root, count)).cast::<u64>();
    assert_eq!(heap.fetch_add(count, u64::MAX), Some(5));
    assert_eq!(heap.compare_exchange(count, 5, 6), Some(Err(4)));
    assert_eq!(heap.compare_exchange(count, 4, 6), Some(Ok(4)));
    let signed = member(offset_of!(Root, signed)).cast::<i32>();
    assert_eq!(heap.fetch_add(signed, -9), Some(7));
    let root = heap.root();
    assert_eq!((root.count, root.small, root.signed), (6, 5, -2));
}

/// Pointers that are not in the arena, or not to a whole value.
fn strays(heap: &Arena<Root>) {
    let start = heap.root_ptr().cast::<u64>();
    let end = start.byte_add(64 * page_size());
    for pointer in [
        ArenaPtr::null(),
        ArenaPtr::from_address(0x1_0000),
        ArenaPtr::from_address(u64::MAX - 7),
        start.byte_add(0u64.wrapping_sub(8)),
        start.byte_add(4),
        end,
    ] {
        assert_eq!(heap.get(pointer), None, "{pointer:?}");
        assert!(!heap.set(pointer, &1));
        assert_eq!(heap.swap(pointer, 1), None);
        assert_eq!(heap.fetch_add(pointer, 1), None);
        assert_eq!(heap.compare_exchange(pointer, 0, 1), None);
    }
    let last = end.byte_add(0u64.wrapping_sub(8));
    assert_eq!(heap.get(last), Some(0));
    assert_eq!(heap.get(last.cast::<[u64; 2]>()), None);
    assert!(heap.populate(last, 1).is_ok());
    assert!(heap.populate(last, 2).is_err());
    assert!(heap.populate(last, usize::MAX).is_err());
    assert!(heap.populate(end, 0).is_ok());
}

/// A page that a program gave back reads as zeros here too.
fn freed(app: &mut App, heap: &Arena<Root>) -> Result<()> {
    let kept: Array<ArenaPtr<Node>> = take(&mut app.object, "KEPT")?;
    let page = kept.get(0)?;
    let empty = Node {
        next: ArenaPtr::null(),
        value: 0,
    };
    assert_eq!(heap.get(page), Some(empty));
    Ok(())
}

/// Another load can use a pinned arena, unless its start is elsewhere.
fn pins(image: &Image<'_>, btf: &Btf<'_>) -> Result<()> {
    let path = Path::new("/sys/fs/bpf/heap");
    let mut plan = image.bind_for(&globals()?, btf)?;
    plan.map_pin_path("HEAP", path)?;
    let mut first = plan.load()?;
    let heap: Arena<Root> = take(&mut first, "HEAP")?;
    let count = heap
        .root_ptr()
        .byte_add(offset_of!(Root, count) as u64)
        .cast::<u64>();
    assert!(heap.set(count, &12));
    drop(heap);
    let mut again = plan.load()?;
    let heap: Arena<Root> = take(&mut again, "HEAP")?;
    assert_eq!(heap.root().count, 12);
    fs::remove_file(path)?;

    foreign_arena(64, c"/sys/fs/bpf/heap")?;
    let error = plan.load().err().ok_or("an arena without an address")?;
    let error = error.to_string();
    assert!(error.contains("another loader chose"), "{error}");
    fs::remove_file(path)?;
    Ok(())
}

/// Pin an arena whose address nobody has chosen yet.
fn foreign_arena(pages: u32, path: &CStr) -> io::Result<()> {
    const MAP_CREATE: u32 = 0;
    const OBJ_PIN: u32 = 6;

    // SAFETY: Both commands read attributes of this size, which are zero
    // where they are not in use.
    let bpf = |command: u32, attributes: &[u32; 32]| match unsafe {
        libc::syscall(
            libc::SYS_bpf,
            command,
            attributes.as_ptr(),
            size_of_val(attributes),
        )
    } {
        -1 => Err(io::Error::last_os_error()),
        result => Ok(result),
    };

    // Type, sizes of the key and the value, pages, and BPF_F_MMAPABLE.
    let mut attributes = [0; 32];
    attributes[0] = 33;
    attributes[3] = pages;
    attributes[4] = 1 << 10;
    let map = bpf(MAP_CREATE, &attributes)?;
    let map = i32::try_from(map).expect("invariant: a descriptor");

    // SAFETY: The descriptor is new and has no other owner.
    let map = unsafe { OwnedFd::from_raw_fd(map) };

    // The path takes the first two words, in the order of the processor.
    let mut attributes = [0; 32];
    let address = (path.as_ptr() as u64).to_ne_bytes();
    for (word, half) in attributes.iter_mut().zip(address.chunks_exact(4)) {
        *word = u32::from_ne_bytes(half.try_into().expect("invariant: four bytes"));
    }
    attributes[2] = map.as_raw_fd().unsigned_abs();
    bpf(OBJ_PIN, &attributes).map(drop)
}

/// A process has the arena once, but can open it again later.
fn owners(heap: Arena<Root>) -> Result<()> {
    let path = Path::new("/sys/fs/bpf/heap");
    heap.map().pin(path)?;
    let before = heap.root();
    let start = heap.root_ptr();
    for map in [heap.map().clone(), pinned_map(path)?] {
        let error = Arena::<Root>::try_from(map).expect_err("a second view");
        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{error}");
    }
    drop(heap);

    let pinned: MapData = pinned_map(path)?;
    let heap = Arena::<Root>::try_from(pinned)?;
    assert_eq!((heap.root_ptr(), heap.root()), (start, before));
    fs::remove_file(path)?;
    Ok(())
}
