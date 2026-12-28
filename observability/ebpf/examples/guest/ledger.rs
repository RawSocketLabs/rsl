//! Compare the numbers in `rsl_ebpf::uapi` with the kernel's own.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};

use rsl_ebpf::btf::{Btf, EnumValue};
use rsl_ebpf::producer::raw;
use rsl_ebpf::uapi::{AttachType, Command, LinkType, MapType, ProgramType};

use crate::Result;

/// Entries that name no feature: placeholders, counts, retired kinds
/// and the flag that adds common attributes to a command.
const IGNORED: [&str; 10] = [
    "BPF_FUNC_unspec",
    "BPF_COMMON_ATTRS",
    "BPF_PROG_TYPE_UNSPEC",
    "BPF_MAP_TYPE_UNSPEC",
    "BPF_LINK_TYPE_UNSPEC",
    "BPF_MAP_TYPE_CGROUP_STORAGE",
    "BPF_MAP_TYPE_CGROUP_STORAGE_DEPRECATED",
    "BPF_MAP_TYPE_PERCPU_CGROUP_STORAGE",
    "BPF_MAP_TYPE_PERCPU_CGROUP_STORAGE_DEPRECATED",
    "BPF_PROG_RUN",
];

/// Names and numbers of one list in the kernel's type information.
fn kernel(btf: &Btf<'_>, list: &str) -> Result<BTreeMap<String, u32>> {
    btf.unique_enum(list)?
        .values()
        .map(|entry| {
            let number = match entry.value() {
                EnumValue::Signed(value) => u32::try_from(value)?,
                EnumValue::Unsigned(value) => u32::try_from(value)?,
            };
            Ok((String::from_utf8(entry.name().to_vec())?, number))
        })
        .collect()
}

/// An entry that both sides know must have the same number. The kernel only
/// appends, so an unknown entry below our last one was overlooked. Later
/// ones belong to a newer kernel.
fn compare(btf: &Btf<'_>, list: &str, known: &[(&str, u32)]) -> Result<()> {
    let theirs = kernel(btf, list)?;
    let highest = known.iter().map(|entry| entry.1).max().unwrap_or(0);
    let known: BTreeMap<_, _> = known.iter().copied().collect();
    let mut newer = Vec::new();
    for (name, &number) in &theirs {
        match known.get(name.as_str()) {
            Some(&ours) if ours == number => {}
            Some(ours) => return Err(format!("{name} is {number}, not {ours}").into()),
            None if name.starts_with("__") || IGNORED.contains(&name.as_str()) => {}
            None if number > highest => newer.push(name),
            None => return Err(format!("{name} = {number} is not listed").into()),
        }
    }
    let shared = known.keys().filter(|name| theirs.contains_key(**name));
    let shared = shared.count();
    writeln!(
        io::stdout(),
        "{list}: {shared} of {} entries in this kernel, newer={newer:?}",
        known.len()
    )?;
    if shared == 0 {
        return Err(format!("no entry of {list} matched").into());
    }
    Ok(())
}

pub(super) fn run() -> Result<()> {
    let bytes = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&bytes)?;
    macro_rules! compare {
        ($($list:literal $ours:ident),*) => {
            $(compare(
                &btf,
                $list,
                &$ours::ALL
                    .iter()
                    .map(|entry| (entry.kernel_name(), entry.number()))
                    .collect::<Vec<_>>(),
            )?;)*
        };
    }
    compare!(
        "bpf_prog_type" ProgramType,
        "bpf_attach_type" AttachType,
        "bpf_map_type" MapType,
        "bpf_link_type" LinkType,
        "bpf_cmd" Command
    );
    let helpers: Vec<_> = raw::ALL
        .iter()
        .map(|&(number, name)| {
            (
                format!("BPF_FUNC_{}", name.trim_start_matches("r#")),
                number,
            )
        })
        .collect();
    let helpers: Vec<_> = helpers
        .iter()
        .map(|(name, number)| (name.as_str(), *number))
        .collect();
    compare(&btf, "bpf_func_id", &helpers)?;
    Ok(())
}
