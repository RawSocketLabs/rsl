//! Typed functions which delegate to the existing runtime. No validation
//! or ownership rule relies on the spelling of a generated identifier.

use super::{Error, emit};
use crate::image::ProgramSection;
use crate::maps::Layout;

pub(super) fn global(
    source: &mut String,
    rt: &str,
    name: &str,
    raw: &str,
    ty: &str,
) -> Result<(), Error> {
    emit(
        source,
        format_args!(
            r"    /// Set a required scalar. Conflicting overrides are rejected.
    pub fn set_{name}<'a>(values: &mut {rt}::globals::Globals<'a>, value: {ty})
        -> ::core::result::Result<(), {rt}::globals::Conflict<'a>>
    {{
        values.set({raw:?}, value)
    }}
"
        ),
    )
}

/// Linux map type of a non-overwriting ring.
pub(super) const RING: u32 = 27;

/// Rust type of a global that the host can set.
pub(super) fn scalar(size: u64) -> Option<&'static str> {
    match size {
        4 => Some("u32"),
        8 => Some("u64"),
        _ => None,
    }
}

/// Keep stack-allocated values small. Explicit byte operations on a
/// checked `MapData` remain available for larger or specialized layouts.
fn adapter(layout: Layout) -> Option<String> {
    match (layout.kind, layout.key_size, layout.value_size) {
        (1 | 9, key @ 1..=4096, value @ 1..=4096) => Some(format!("HashMap<{key}, {value}>")),
        (2, 4, value @ 1..=4096) => Some(format!("Array<{value}>")),
        (3, 4, 4) => Some("ProgramTable".into()),
        (6, 4, 8) => Some("PerCpuCounters".into()),
        (7, 4, _) => Some("StackTraces".into()),
        (RING, 0, 0) => Some("RingMap".into()),
        _ => None,
    }
}

/// Type of a map's handle in the runtime's `loader` module.
pub(super) fn handle(layout: Layout) -> String {
    adapter(layout).unwrap_or_else(|| "MapData".into())
}

pub(super) fn map(
    source: &mut String,
    rt: &str,
    name: &str,
    raw: &str,
    layout: Layout,
) -> Result<(), Error> {
    let Layout {
        kind,
        key_size,
        value_size,
        max_entries,
        flags,
    } = layout;
    let (handle, take) = if let Some(handle) = adapter(layout) {
        (handle, format!("{rt}::loader::take(object, {raw:?})"))
    } else {
        (
            "MapData".into(),
            format!("object.take_map({raw:?}).ok_or({rt}::loader::TakeError::Missing({raw:?}))"),
        )
    };
    emit(
        source,
        format_args!(
            r"    /// Check kind, key and value sizes and flags before taking this handle.
    pub fn take_{name}(object: &mut {rt}::loader::Object)
        -> ::core::result::Result<{rt}::loader::{handle}, {rt}::loader::TakeError<'static>>
    {{
        object.check_map({raw:?}, {rt}::maps::Layout {{
            kind: {kind}, key_size: {key_size}, value_size: {value_size},
            max_entries: {max_entries}, flags: {flags},
        }})?;
        {take}
    }}
"
        ),
    )
}

pub(super) fn program(
    source: &mut String,
    rt: &str,
    name: &str,
    raw: &str,
    family: ProgramSection,
) -> Result<(), Error> {
    use ProgramSection as S;
    let (parameters, hook) = match family {
        S::TracePoint => (
            "category: &str, event: &str",
            "TracePoint { category, event }",
        ),
        S::RawTracePoint => ("event: &str", "RawTracePoint(event)"),
        S::KProbe => ("function: &str", "KProbe(function)"),
        S::KRetProbe => ("function: &str", "KRetProbe(function)"),
        S::FEntry => (
            "function: &str, btf: &api::btf::Btf<'_>",
            "FEntry(function, btf)",
        ),
        S::FExit => (
            "function: &str, btf: &api::btf::Btf<'_>",
            "FExit(function, btf)",
        ),
        S::BtfTracePoint => (
            "event: &str, btf: &api::btf::Btf<'_>",
            "BtfTracePoint(event, btf)",
        ),
        S::UProbe => ("site: &api::program::Probe<'_>", "UProbe(site)"),
        S::URetProbe => ("site: &api::program::Probe<'_>", "URetProbe(site)"),
        S::PerfEvent => ("sampling: api::program::Sampling", "PerfEvent(sampling)"),
        S::Usdt => ("sites: &api::program::Usdt<'_>", ""),
        S::SocketFilter => ("local: ::std::net::SocketAddr", ""),
        S::Xdp => (
            "index: ::core::num::NonZeroU32, mode: api::program::XdpMode",
            "Xdp(index, mode)",
        ),
        S::TcxIngress => ("index: ::core::num::NonZeroU32", "TcxIngress(index)"),
        S::TcxEgress => ("index: ::core::num::NonZeroU32", "TcxEgress(index)"),
        S::CgroupIngress => (
            "group: ::std::os::fd::BorrowedFd<'_>",
            "CgroupIngress(group)",
        ),
        S::CgroupEgress => (
            "group: ::std::os::fd::BorrowedFd<'_>",
            "CgroupEgress(group)",
        ),
    };
    let parameters = parameters.replace("api::", &format!("{rt}::"));
    let (result, install) = match family {
        S::Usdt => (
            format!("::std::vec::Vec<{rt}::program::Link>"),
            "sites".into(),
        ),
        S::SocketFilter => (
            "::std::net::UdpSocket".into(),
            format!("{rt}::program::UdpFilter(local)"),
        ),
        _ => (
            format!("{rt}::program::Link"),
            format!("{rt}::program::Hook::{hook}"),
        ),
    };
    emit(
        source,
        format_args!(
            r"    /// Verify and attach the {family:?} entry. Retain the returned handle.
    pub fn install_{name}(object: &mut {rt}::loader::Object, {parameters})
        -> ::core::result::Result<{result}, {rt}::program::ProgramError>
    {{
        {install}.install(object, {raw:?})
    }}
"
        ),
    )
}
