//! Typed functions which delegate to the existing runtime. No validation
//! or ownership rule relies on the spelling of a generated identifier.

use super::hooks::{Action, Argument, render, shape};
use super::{Error, emit};
use crate::image::ProgramSection;
use crate::maps::{Layout, RING_OVERWRITE};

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

/// Linux map type of a ring.
pub(super) const RING: u32 = 27;

/// Linux map type of a ring that the host writes.
pub(super) const USER_RING: u32 = 31;

/// Linux map type of an arena.
pub(super) use crate::arena::ARENA;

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
        (1 | 9 | 11 | 19 | 35, key @ 1..=4096, value @ 1..=4096) => {
            Some(format!("HashMap<[u8; {key}], [u8; {value}]>"))
        }
        (2, 4, value @ 1..=4096) => Some(format!("Array<[u8; {value}]>")),
        (3, 4, 4) => Some("ProgramTable".into()),
        (4, 4, 4) => Some("PerfArray".into()),
        (5 | 10 | 21, key @ 1..=4096, value @ 1..=4096) => {
            Some(format!("PerCpuHashMap<[u8; {key}], [u8; {value}]>"))
        }
        (6, 4, 8) => Some("PerCpuCounters".into()),
        (6, 4, value @ 1..=4096) => Some(format!("PerCpuArray<[u8; {value}]>")),
        (7, 4, _) => Some("StackTraces".into()),
        (8 | 12 | 15 | 17 | 20, 4, 4 | 8) => Some("Descriptors<u32>".into()),
        (13 | 18, key @ 1..=4096, 4 | 8) => Some(format!("Descriptors<[u8; {key}]>")),
        (14 | 25, 4, 8) => Some("DeviceMap".into()),
        (16, 4, 8) => Some("CpuMap".into()),
        (22 | 23, 0, value @ 1..=4096) => Some(format!("Queue<[u8; {value}]>")),
        (24 | 28 | 29 | 32, 4, value @ 1..=4096) => Some(format!("Storage<[u8; {value}]>")),
        (30, 0, value @ 1..=4096) => Some(format!("BloomFilter<[u8; {value}]>")),
        (RING, 0, 0) if layout.flags & RING_OVERWRITE == 0 => Some("RingMap".into()),
        (USER_RING, 0, 0) => Some("UserRingMap".into()),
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
            format!(
                "object.take_map({raw:?}).ok_or_else(|| {rt}::loader::TakeError::Missing({raw:?}.into()))"
            ),
        )
    };
    emit(
        source,
        format_args!(
            r"    /// Check kind, key and value sizes and flags before taking this handle.
    pub fn take_{name}(object: &mut {rt}::loader::Object)
        -> ::core::result::Result<{rt}::loader::{handle}, {rt}::loader::TakeError>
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

pub(super) fn structure(
    source: &mut String,
    rt: &str,
    name: &str,
    raw: &str,
    kind: &str,
) -> Result<(), Error> {
    emit(
        source,
        format_args!(
            r"    /// Verify the functions of the `{kind}` and register it. Retain the
    /// returned handle.
    pub fn install_{name}(object: &mut {rt}::loader::Object, btf: &{rt}::btf::Btf<'_>)
        -> ::core::result::Result<{rt}::program::Link, {rt}::program::ProgramError>
    {{
        ::core::result::Result::Ok(object.struct_ops({raw:?}, btf)?.attach()?)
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
    let shape = shape(family);
    let same = |name: &'static str| (name, name.to_owned());
    let link = format!("{rt}::program::Link");
    let (result, install) = match shape.action {
        Action::Hook(hook) => {
            let values = shape.arguments.iter().map(|a| same(a.name));
            let mut hook = render(hook, values.chain([same("btf")]));

            // Parameters have the names of the fields.
            for Argument { name, .. } in shape.arguments {
                hook = hook.replace(&format!("{name}: {name}"), name);
            }
            (link, format!("{rt}::program::Hook::{hook}"))
        }
        Action::Usdt => (format!("::std::vec::Vec<{link}>"), "sites".into()),
        Action::Socket => (
            "::std::net::UdpSocket".into(),
            format!("{rt}::program::UdpFilter(local)"),
        ),
        Action::Load => {
            return emit(
                source,
                format_args!(
                    r"    /// Verify the {family:?} entry. No kernel link exists for it, so use the
    /// program where it is needed.
    pub fn load_{name}(object: &mut {rt}::loader::Object)
        -> ::core::result::Result<&{rt}::program::ProgramFd, {rt}::program::ProgramError>
    {{
        let program = object.program_mut({raw:?})
            .ok_or_else(|| {rt}::program::ProgramError::Missing({raw:?}.into()))?;
        program.load()?;
        program.fd()
    }}
"
                ),
            );
        }
    };
    let mut parameters = String::new();
    for argument in shape.arguments {
        let ty = argument.ty.replace("&'a ", "&").replace("'a", "'_");
        emit(&mut parameters, format_args!(", {}: {ty}", argument.name))?;
    }
    if shape.btf() {
        parameters.push_str(", btf: &api::btf::Btf<'_>");
    }
    let parameters = parameters.replace("api::", &format!("{rt}::"));
    emit(
        source,
        format_args!(
            r"    /// Verify and attach the {family:?} entry. Retain the returned handle.
    pub fn install_{name}(object: &mut {rt}::loader::Object{parameters})
        -> ::core::result::Result<{result}, {rt}::program::ProgramError>
    {{
        {install}.install(object, {raw:?})
    }}
"
        ),
    )
}
