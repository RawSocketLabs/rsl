//! Compile the separate kernel package whenever its sources change.

fn main() -> std::io::Result<()> {
    let object = rsl_ebpf::build::kernel("kernel", "count", "nightly-2026-06-17")?;
    rsl_ebpf::build::bindings(object, &rsl_ebpf::bindings::Generator::default())?;
    Ok(())
}
