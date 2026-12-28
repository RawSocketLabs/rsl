//! Build one locked Rust BPF binary for inspection or use inside a guest.

use rsl_ebpf::build::{Cpu, compile, compile_for};
use std::ffi::OsString;
use std::io::{self, Write};

fn main() -> io::Result<()> {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let newest = args.last().is_some_and(|last| last == "v4");
    if newest {
        args.pop();
    }
    let [directory, binary, toolchain, endian, output] = args.as_slice() else {
        return Err(io::Error::other(
            "usage: compile DIRECTORY BINARY TOOLCHAIN little|big OUTPUT_DIRECTORY [v4]",
        ));
    };
    let text = |argument: &OsString, reason| {
        let text = argument.to_str().map(str::to_owned);
        text.ok_or_else(|| io::Error::other(reason))
    };
    let binary = text(binary, "invalid binary name")?;
    let toolchain = text(toolchain, "invalid toolchain")?;
    let endian = text(endian, "invalid byte order")?;
    let path = if newest {
        compile_for(Cpu::V4, directory, &binary, &toolchain, &endian, output)?
    } else {
        compile(directory, &binary, &toolchain, &endian, output)?
    };
    writeln!(io::stdout().lock(), "{}", path.display())
}
