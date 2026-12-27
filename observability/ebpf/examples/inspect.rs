//! List declarations in one or more eBPF objects without loading them.

use rsl_ebpf::image::Image;
use std::error::Error;
use std::io::{self, Write};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let paths = std::env::args_os().skip(1).map(PathBuf::from);
    if paths.len() == 0 {
        return Err("expected at least one BPF object".into());
    }
    let mut out = io::stdout().lock();
    for path in paths {
        let bytes = std::fs::read(&path)?;
        let image = Image::parse(&bytes)?;
        let inventory = image.inventory()?;
        writeln!(
            out,
            "{}  {} programs  {} maps  {} read-only globals",
            path.display(),
            inventory.programs.len(),
            inventory.maps.len(),
            image.globals().count(),
        )?;
        for (name, section) in inventory.programs {
            writeln!(out, "  program {name:?} {section:?}")?;
        }
        for (name, map) in inventory.maps {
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
