//! Run the programs of `clang.bpf.c`, and use the variables that they keep in
//! an arena.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Image, Prepared};
use rsl_ebpf::loader::{Arena, Object, take};
use rsl_ebpf::{ArenaPtr, Plain};

use super::{Result, unsupported};

/// Where the second object wants its arena, as in `guest.py`.
const PLACE: u64 = 1 << 36;

/// The variables in the arena, in the order of the source. C puts no padding
/// after the last one.
#[derive(Clone, Copy, Debug, PartialEq, Plain)]
#[repr(C)]
struct Variables {
    total: u64,
    head: ArenaPtr<Node>,
    calls: u32,
    end: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Plain)]
#[repr(C)]
struct Node {
    next: ArenaPtr<Node>,
    value: u64,
}

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    for (path, place) in [("/clang.o", None), ("/placed.o", Some(PLACE))] {
        let bytes = fs::read(path)?;
        let mut plan = Image::parse(&bytes)?.bind_for(&Globals::default(), &btf)?;
        for (name, tables) in [("choose", 1), ("jump", 1), ("grow", 0)] {
            let program = plan.programs().find(|(found, _)| *found == name);
            let (_, program) = program.ok_or("missing program")?;
            assert_eq!(program.jump_tables().len(), tables, "{name}");
        }
        let mut object = plan.load()?;
        variables(&mut object, place)?;
        jumps(&mut object)?;
        drop(object);
        pinned(&mut plan, place)?;
    }
    writeln!(io::stdout(), "objects of Clang passed")?;
    Ok(())
}

/// Run a program, unless this processor cannot.
fn call(object: &mut Object, name: &str, context: &mut [u8]) -> Result<Option<u32>> {
    let program = object.program_mut(name).ok_or("missing program")?;
    if program.fd().is_err() {
        match program.load() {
            Err(error) if unsupported(&error) => return Ok(None),
            loaded => loaded.map_err(|error| format!("loading {name}: {error}"))?,
        }
    }
    Ok(Some(program.fd()?.run(context)?))
}

fn variables(object: &mut Object, place: Option<u64>) -> Result<()> {
    assert!(take::<Arena<Node>>(object, "HEAP").is_err());
    let heap: Arena<Variables> = take(object, "HEAP")?;
    let start = heap.root_ptr().address();
    match place {
        Some(place) => assert_eq!(start, place),
        None => assert_eq!(start % (1 << 32), 0x1_0000),
    }
    let initial = Variables {
        total: 5,
        head: ArenaPtr::null(),
        calls: 0,
        end: 0,
    };
    assert_eq!(heap.root(), initial);

    // Of four functions and variables, the kernel has the one declared right.
    let Some(known) = call(object, "known", &mut [])? else {
        writeln!(io::stdout(), "not tested on this processor: arenas of C")?;
        return Ok(());
    };
    assert_eq!(known, 1);
    for _ in 0..3 {
        assert_eq!(call(object, "grow", &mut [])?, Some(0));
    }
    let root = heap.root();
    assert_eq!((root.total, root.calls), (14, 3));
    let mut values = Vec::new();
    let mut at = root.head;
    while let Some(node) = heap.get(at) {
        values.push(node.value);
        at = node.next;
    }
    assert_eq!(values, [14, 11, 8]);
    assert_eq!(call(object, "shrink", &mut [])?, Some(0));
    assert_eq!(heap.get(heap.root().head).map(|node| node.value), Some(11));

    // The address is the same when this process opens the arena again.
    let map = heap.map().clone();
    drop(heap);
    assert_eq!(Arena::<Variables>::try_from(map)?.root().calls, 4);
    Ok(())
}

/// The object finds the variables of an earlier load, and leaves them alone.
fn pinned(plan: &mut Prepared<'_>, place: Option<u64>) -> Result<()> {
    let path = Path::new("/sys/fs/bpf/heap");
    plan.map_pin_path("HEAP", path)?;
    let heap: Arena<Variables> = take(&mut plan.load()?, "HEAP")?;
    let start = heap.root_ptr();
    let total = start.cast::<u64>();
    assert_eq!(heap.swap(total, 40), Some(5));
    drop(heap);
    let heap: Arena<Variables> = take(&mut plan.load()?, "HEAP")?;
    assert_eq!((heap.root_ptr(), heap.root().total), (start, 40));
    assert!(place.is_none_or(|place| start.address() == place));
    fs::remove_file(path)?;
    Ok(())
}

/// Every case of a `switch`, and of a `goto` to an address from a list.
fn jumps(object: &mut Object) -> Result<()> {
    let value = 1000u32;
    let chosen = [
        value + 3,
        value * 7,
        value ^ 0x63,
        value - 4,
        value | 64,
        1,
        value << 2,
        value & 15,
        value + 11,
        value * 5,
        value ^ 5,
        value >> 1,
        value | 3,
        value + 77,
        0,
    ];
    let jumped = [value + 1, value * 9, value ^ 7, 0];
    for (name, results) in [("choose", &chosen[..]), ("jump", &jumped)] {
        for (case, result) in (0u32..).zip(results) {
            let mut context = [0; 8];
            context[..4].copy_from_slice(&case.to_ne_bytes());
            context[4..].copy_from_slice(&value.to_ne_bytes());
            let Some(found) = call(object, name, &mut context)? else {
                writeln!(io::stdout(), "not tested on this processor: {name} of C")?;
                break;
            };
            assert_eq!(found, *result, "{name} {case}");
        }
    }
    Ok(())
}
