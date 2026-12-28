//! Build one locked Rust BPF binary for inspection or use inside a guest.

use rsl_ebpf::build;
use std::io::{self, Write};

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [directory, binary, toolchain, endian, output] = args.as_slice() else {
        return Err(io::Error::other(
            "usage: compile DIRECTORY BINARY TOOLCHAIN little|big OUTPUT_DIRECTORY",
        ));
    };
    let path = build::compile(
        directory,
        binary
            .to_str()
            .ok_or_else(|| io::Error::other("invalid binary name"))?,
        toolchain
            .to_str()
            .ok_or_else(|| io::Error::other("invalid toolchain"))?,
        endian
            .to_str()
            .ok_or_else(|| io::Error::other("invalid byte order"))?,
        output,
    )?;
    writeln!(io::stdout().lock(), "{}", path.display())
}
