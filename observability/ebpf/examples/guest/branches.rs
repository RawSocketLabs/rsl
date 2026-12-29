//! Branches that the processor recorded, as the example shows them.

use std::io::{self, Write};
use std::process::Command;

use super::Result;

/// Run the example as a user would. It has to find the branch of its loop.
pub(super) fn run() -> Result<()> {
    let output = Command::new("/branches").arg("/branches.o").output()?;
    let text = String::from_utf8(output.stdout)?;
    let mut out = io::stdout().lock();
    write!(out, "{text}")?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into());
    }
    if text.starts_with("no branch records") {
        // The runner emulates a POWER10, which has them.
        if cfg!(target_arch = "powerpc64") {
            return Err("no branch records".into());
        }
        writeln!(out, "not tested on this machine: branch records")?;
        return Ok(());
    }
    let (samples, calls) = text.split_once("calls:").ok_or("no calls")?;
    let hot = "branches_hot -> branches_hot";
    if !samples.contains(hot) {
        return Err("no sample has the branch of the loop".into());
    }

    // Linux offers the other way only on processors of Intel and AMD. ENOENT says so.
    if calls.contains("(os error 2)") {
        writeln!(out, "not tested on this machine: branch_snapshot")?;
    } else if !calls.contains(hot) {
        return Err("no call has the branch of the loop".into());
    }
    Ok(())
}
