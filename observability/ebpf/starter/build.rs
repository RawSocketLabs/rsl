//! Compile the separate kernel package whenever its sources change.

fn main() -> std::io::Result<()> {
    rsl_ebpf::build::kernel("kernel", "count", "nightly-2026-06-17")?;
    Ok(())
}
