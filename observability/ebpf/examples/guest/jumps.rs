//! Load programs that jump through tables, and compare each case with the
//! same function on the host.

use std::fs;
use std::io::{self, Write};

use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{Array, Token, take};

use super::helpers::App;
use super::timers::{call, load};
use super::{Result, unsupported};

#[allow(unreachable_pub)]
#[path = "../latency/kernel/src/choice.rs"]
mod choice;

use choice::{CASES, choose};

pub(super) fn run() -> Result<()> {
    check(None)
}

/// Load them, perhaps with a token.
pub(super) fn check(token: Option<Token>) -> Result<()> {
    if size_of::<usize>() != 8 {
        // Linux keeps addresses of its own size there, and programs read 64 bits.
        writeln!(io::stdout(), "not tested with 32 bits: jump tables")?;
        return Ok(());
    }
    let bytes = fs::read("/jumps.o")?;
    let mut plan = Image::parse(&bytes)?.bind(&Globals::default())?;
    if let Some(token) = token {
        plan.token(token);
    }
    let tables = |name: &str| plan.programs().find(|(found, _)| *found == name);
    for (name, count) in [("within", 1), ("called", 1), ("both", 2), ("signed", 0)] {
        let (_, program) = tables(name).ok_or("missing program")?;
        let found = program.jump_tables().len();
        if found != count {
            return Err(format!("{name} has {found} jump tables, not {count}").into());
        }
    }

    let mut app = App::load("jumps", &plan)?;
    let asked: Array<u64> = take(&mut app.object, "ASKED")?;
    let answers: Array<u64> = take(&mut app.object, "ANSWERS")?;
    for (slot, name) in [(0, "within"), (1, "called")] {
        // Another order for each program, with a case that no arm names.
        let case = |index: u32| u64::from((index * 5 + slot) % CASES);
        for index in 0..CASES {
            asked.set(index, &case(index))?;
            answers.set(2 * index, &0)?;
        }
        match call(&mut app, name, slot) {
            Err(error) if unsupported(error.as_ref()) => {
                writeln!(io::stdout(), "not tested on this processor: jump tables")?;
                return Ok(());
            }
            called => called?,
        }
        for index in 0..CASES {
            let mut state = 1000 + u64::from(index);
            let result = choose(case(index), &mut state);
            let answer = (answers.get(2 * index)?, answers.get(2 * index + 1)?);
            assert_eq!(answer, (result, state), "{name} {index}");
        }
    }

    load(&mut app, "both")?;
    for case in 0..CASES {
        asked.set(0, &case.into())?;
        app.program("both")?.run(&mut [])?;
        app.passed("both", 2, u64::from(case) + 1)?;
        let mut state = 1000;
        let result = choose(case.into(), &mut state);
        for place in [0, 2] {
            let answer = (answers.get(place)?, answers.get(place + 1)?);
            assert_eq!(answer, (result, state), "case {case}");
        }
    }

    let signed: Array<i64> = take(&mut app.object, "SIGNED")?;
    signed.set(0, &-1003)?;
    signed.set(1, &10)?;
    call(&mut app, "signed", 3)?;
    assert_eq!((signed.get(2)?, signed.get(3)?), (-100, -3));
    call(&mut app, "ordered", 4)?;
    writeln!(io::stdout(), "jump tables passed")?;
    Ok(())
}
