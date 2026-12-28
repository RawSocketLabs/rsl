//! Replace functions of loaded programs and whole programs, and check that
//! the originals come back.

use std::fs;
use std::io::{self, Write};

use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::inspect::Attachment;
use rsl_ebpf::program::{Hook, Link, ProgramError};

use super::Result;
use super::helpers::App;
use super::packets::synthetic;

/// `XDP_DROP`, `XDP_PASS` and `XDP_TX`.
const DROP: u32 = 1;
const PASS: u32 = 2;
const TRANSMIT: u32 = 3;

/// Each kind of context that Linux knows by name, except for that of XDP.
const PROGRAMS: [&str; 14] = [
    "packet",
    "create",
    "connect",
    "option",
    "setting",
    "device",
    "share",
    "lookup",
    "message",
    "filter",
    "probe",
    "sample",
    "event",
    "connection",
];

/// Put the program `new` of one object in place of a function of another.
fn replace(new: &mut App, name: &str, old: &App, program: &str, function: &str) -> Result<Link> {
    let program = old.program(program)?;
    new.install(Hook::BpfFunction { function, program }, name)
}

/// Run a program on a packet, and return its verdict and its note.
fn run(app: &App, name: &str, slot: u32) -> Result<(u32, u64)> {
    let verdict = app
        .program(name)?
        .test_run(&synthetic(), &mut [0; 128])?
        .return_value;
    Ok((verdict, app.notes.value(slot)?))
}

pub(super) fn run_all() -> Result<()> {
    let object = fs::read("/replace.o")?;
    let plan = Image::parse(&object)?.bind(&Globals::default())?;
    let mut old = App::load("old", &plan)?;
    for name in ["first", "second", "third", "narrow"]
        .iter()
        .chain(&PROGRAMS)
    {
        let program = old.object.program_mut(name).ok_or("missing program")?;
        program.load().map_err(|error| format!("{name}: {error}"))?;
    }
    let mut new = App::load("new", &plan)?;
    assert_eq!(run(&old, "first", 0)?, (PASS, 41));

    // One function at a time. The other program has a copy of its own.
    let judge = replace(&mut new, "harsh", &old, "first", "judge")?;
    assert_eq!(run(&old, "first", 0)?, (PASS, 500));
    assert_eq!(run(&old, "second", 1)?, (PASS, 41));
    let info = judge.info()?.attachment;
    let target = old.program("first")?.info()?.id;
    assert!(
        matches!(info, Attachment::Function { kind: None, object, .. } if object == target),
        "{info:?}"
    );
    let quiet = replace(&mut new, "loud", &old, "first", "quiet")?;
    let decide = replace(&mut new, "refuse", &old, "first", "decide")?;
    assert_eq!(run(&old, "first", 0)?, (DROP, 500));
    new.noted("loud", 2, 1, 5)?;
    new.noted("refuse", 3, 1, synthetic().len().try_into()?)?;

    // A loaded replacement can also serve the second program.
    let hook = Hook::BpfFunction {
        function: "decide",
        program: old.program("second")?,
    };
    let refuse = new.object.program("refuse").ok_or("missing program")?;
    let again = hook.attach(refuse)?;
    assert_eq!(run(&old, "second", 1)?, (DROP, 41));
    drop((judge, quiet, decide, again));
    assert_eq!(run(&old, "first", 0)?, (PASS, 41));
    assert_eq!(run(&old, "second", 1)?, (PASS, 41));

    // The result keeps the type that the caller expects.
    assert_eq!(run(&old, "narrow", 7)?, (PASS, 7));
    let wide = replace(&mut new, "wide", &old, "narrow", "byte")?;
    assert_eq!(run(&old, "narrow", 7)?, (PASS, 300 % 256));
    drop(wide);

    // A structure of another size is also refused for a second program.
    let hook = Hook::BpfFunction {
        function: "measure",
        program: old.program("third")?,
    };
    let harsh = new.object.program("harsh").ok_or("missing program")?;
    assert!(matches!(hook.attach(harsh), Err(ProgramError::Resized(name)) if name == "Visit"));

    // What does not fit is refused, by Linux or before it.
    for (name, function) in [("misfit", "decide"), ("greedy", "judge")] {
        let program = old.program("first")?;
        let hook = Hook::BpfFunction { function, program };
        let Err(error) = hook.install(&mut new.object, name) else {
            return Err(format!("{name} replaced {function}").into());
        };
        match error {
            ProgramError::Resized(ref structure) if name == "greedy" => {
                assert_eq!(structure, "Visit");
            }
            ProgramError::Verify { .. } if name == "misfit" => {}
            error => return Err(format!("{name}: {error}").into()),
        }
    }
    writeln!(io::stdout(), "replaced functions of a running program")?;

    let link = replace(&mut new, "instead", &old, "first", "first")?;
    assert_eq!(run(&old, "first", 0)?.0, TRANSMIT);
    new.noted("instead", 4, 1, 0)?;
    drop(link);
    assert_eq!(run(&old, "first", 0)?.0, PASS);
    for name in PROGRAMS {
        let new_name = format!("new_{name}");
        let link = replace(&mut new, &new_name, &old, name, name)
            .map_err(|error| format!("{name}: {error}"))?;
        if name == "packet" {
            old.program(name)?.test_run(&synthetic(), &mut [0; 128])?;
            new.noted(&new_name, 5, 1, 0)?;
        }
        drop(link);
    }
    writeln!(
        io::stdout(),
        "replaced whole programs, and 14 more kinds accept a replacement"
    )?;
    Ok(())
}
