//! Run the programs of the object `kfuncs`, which call functions of the
//! kernel through declarations of their own.

use std::fs;
use std::io::{self, Write};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;

use super::helpers::App;
use super::{Result, unsupported};

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let object = fs::read("/kfuncs.o")?;
    let plan = Image::parse(&object)?.bind_for(&Globals::default(), &btf)?;
    let mut app = App::load("kfuncs", &plan)?;
    for (slot, name, value) in [
        (0, "masks", 0),
        (1, "texts", 0),
        (2, "bits", 0),
        (3, "processes", 1),
        (4, "keys", 1),
        (5, "thrown", 1),
        (6, "sets", 0),
        (7, "parts", 0),
        (8, "former", 0),
        (9, "foreign", 0),
    ] {
        let program = app.object.program_mut(name).ok_or("missing program")?;
        match program.load() {
            Err(error) if name == "thrown" && unsupported(&error) => {
                writeln!(io::stdout(), "not tested on this processor: {name}")?;
                continue;
            }
            loaded => loaded.map_err(|error| format!("loading {name}: {error}"))?,
        }
        app.program(name)?.run(&mut [])?;
        if value == 0 {
            app.passed(name, slot, 1)?;
        } else {
            app.noted(name, slot, 1, value)?;
        }
    }
    Ok(())
}
