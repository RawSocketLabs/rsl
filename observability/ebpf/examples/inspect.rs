//! List declarations in one or more eBPF objects without loading them.

use rsl_ebpf::{globals::Globals, image::Image};
use std::error::Error;
use std::io::{self, Write};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let mut paths = std::env::args_os().skip(1).map(PathBuf::from).peekable();
    let link = paths.peek().is_some_and(|p| p.as_os_str() == "--link");
    if link {
        paths.next();
    }
    if paths.len() == 0 {
        return Err("expected at least one BPF object".into());
    }
    let mut out = io::stdout().lock();
    for path in paths {
        let bytes = std::fs::read(&path)?;
        let image = Image::parse(&bytes)?;
        let offline;
        let linked;
        let inventory = if link {
            linked = image.bind(&Globals::default())?;
            for (name, program) in linked.programs() {
                writeln!(
                    out,
                    "  linked {name:?} {} instructions, {} map references, {} function records",
                    program.instructions().len() / 8,
                    program.map_relocations().len(),
                    program.function_info().len()
                )?;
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
        for (name, section) in &inventory.programs {
            writeln!(out, "  program {name:?} {section:?}")?;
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
