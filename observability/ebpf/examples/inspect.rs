//! List declarations in one or more eBPF objects without loading them.

use rsl_ebpf::{
    btf::{Btf, PointerSize},
    globals::Globals,
    image::Image,
};
use std::error::Error;
use std::io::{self, Write};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let mut paths = std::env::args_os().skip(1).map(PathBuf::from).peekable();
    let link = paths.peek().is_some_and(|p| p.as_os_str() == "--link");
    if link {
        paths.next();
    }
    let target = if paths
        .peek()
        .is_some_and(|p| p.as_os_str() == "--target-btf")
    {
        paths.next();
        Some(std::fs::read(
            paths.next().ok_or("expected BTF file after --target-btf")?,
        )?)
    } else {
        None
    };
    let target = target
        .as_deref()
        .map(Btf::parse)
        .transpose()?
        .map(|btf| btf.with_pointer_size(PointerSize::Bits64));
    if paths.len() == 0 {
        return Err("expected at least one BPF object".into());
    }
    let mut out = io::stdout().lock();
    for path in paths {
        let bytes = std::fs::read(&path)?;
        let image = Image::parse(&bytes)?;
        let offline;
        let linked;
        let inventory = if link || target.is_some() {
            linked = if let Some(types) = &target {
                image.bind_for(&Globals::default(), types)?
            } else {
                image.bind(&Globals::default())?
            };
            for (name, program) in linked.programs() {
                writeln!(
                    out,
                    "  linked {name:?} {} instructions, {} map references, {} function and {} line records",
                    program.instructions().len() / 8,
                    program.map_relocations().len(),
                    program.function_info().len(),
                    program.line_info().len()
                )?;
                for patch in program.core_relocations() {
                    writeln!(
                        out,
                        "    CO-RE {} type={} {:?} = {:?}",
                        patch.instruction, patch.type_id, patch.kind, patch.value
                    )?;
                }
            }
            linked.inventory()
        } else {
            offline = image.inventory()?;
            &offline
        };
        writeln!(
            out,
            "{}  {} programs  {} maps  {} read-only globals",
            path.display(),
            inventory.programs.len(),
            inventory.maps.len(),
            image.globals().count(),
        )?;
        for (name, entry) in &inventory.programs {
            let sleepable = if entry.sleepable { " sleepable" } else { "" };
            writeln!(out, "  program {name:?} {:?}{sleepable}", entry.section)?;
        }
        for (name, map) in &inventory.maps {
            let layout = map.layout;
            writeln!(
                out,
                "  map {name:?} {:?} type={} key={} value={} capacity={} flags={:#x}",
                map.section,
                layout.kind,
                layout.key_size,
                layout.value_size,
                layout.max_entries,
                layout.flags,
            )?;
        }
        for (name, global) in image.globals() {
            writeln!(
                out,
                "  global {name:?} {:?}+{} size={}",
                global.section, global.offset, global.size,
            )?;
        }
    }
    Ok(())
}
