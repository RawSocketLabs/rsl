//! Bind the object `kernel` to the running kernel and its modules, and run
//! its programs, which check what they read.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::thread;

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Error, Image};
use rsl_ebpf::loader::ModuleTypes;
use rsl_ebpf::program::Hook;

use super::Result;
use super::helpers::App;
use super::packets::synthetic;

const TEST: &str = "bpf_fentry_test1";

fn open_module(name: &str) -> Result<Option<ModuleTypes>> {
    match ModuleTypes::open(name) {
        Ok(types) => Ok(Some(types)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if Path::new("/sys/module").join(name).exists() {
                return Err(format!(
                    "module {name} is loaded, but its BTF could not be opened: {error}"
                )
                .into());
            }
            writeln!(io::stdout(), "not tested without {name}: module kfuncs")?;
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let object = fs::read("/kernel.o")?;
    let image = Image::parse(&object)?;

    // Without a kernel there is nothing to take the answers from.
    let unbound = image.bind(&Globals::default());
    assert!(matches!(unbound, Err(Error::Target(_))));

    let plan = image.bind_for(&Globals::default(), &btf)?;
    let unsigned = plan.signing_bytes("queues");
    assert!(
        matches!(&unsigned, Err(Error::Unfit { reason, .. }) if reason.contains("variable")),
        "Linux takes no signature with a variable of the kernel: {unsigned:?}"
    );

    let mut app = App::load("kernel", &plan)?;
    for (slot, name) in [(0, "members"), (1, "checks"), (2, "queues")] {
        let link = app.install(Hook::Function(TEST, &btf), name)?;
        app.program(name)?.run(&mut [])?;
        drop(link);
        app.passed(name, slot, 1)?;
    }
    app.object
        .program_mut("numbers")
        .ok_or("missing program")?
        .load()?;
    app.program("numbers")?.run(&mut [])?;
    app.passed("numbers", 3, 1)?;

    let link = app.install(Hook::BtfTracePoint("sched_process_fork", &btf), "forked")?;
    let thread = thread::spawn(|| {
        // SAFETY: The call has no arguments and cannot fail.
        unsafe { libc::gettid() }
    });
    let thread = thread.join().expect("the thread returns its ID");
    drop(link);
    app.noted("forked", 4, 1, thread.try_into()?)?;

    // The module's functions are absent until its types are given.
    app.object
        .program_mut("connections")
        .ok_or("missing program")?
        .load()?;
    app.program("connections")?
        .test_run(&synthetic(), &mut [0; 128])?;
    app.noted("connections", 5, 1, 1)?;
    let Some(tracking) = open_module("nf_conntrack")? else {
        return Ok(());
    };
    let Some(rules) = open_module("nft_ct")? else {
        return Ok(());
    };
    let modules = [tracking.parse(&btf)?, rules.parse(&btf)?];
    let plan = image.bind_with(&Globals::default(), &btf, &modules)?;
    let mut app = App::load("kernel", &plan)?;
    app.object
        .program_mut("connections")
        .ok_or("missing program")?
        .load()?;
    app.program("connections")?
        .test_run(&synthetic(), &mut [0; 128])?;
    app.noted("connections", 6, 1, 2)?;
    app.object
        .program_mut("template")
        .ok_or("missing program")?
        .load()?;
    app.program("template")?
        .test_run(&synthetic(), &mut [0; 128])?;
    app.noted("template", 7, 1, 1)
}
