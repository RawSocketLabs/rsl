//! What the host has to supply for each kind of program. The two generated
//! forms, single installers and the observer, both read this table.

use super::Error;
use crate::image::{Place, ProgramSection};

/// One value that the host chooses.
pub(super) struct Argument {
    /// Parameter name, also used in the hook template after a `$`.
    pub name: &'static str,

    /// Rust type, with `'a` for borrows and `api::` for the runtime crate.
    pub ty: &'static str,

    /// Meaning, as the middle of a sentence.
    pub what: &'static str,
}

/// How generated code attaches a verified program.
#[derive(Clone, Copy)]
pub(super) enum Action {
    /// One kernel link. The text is a variant of `Hook`, with `$` before
    /// each argument name.
    Hook(&'static str),

    /// One link per static site.
    Usdt,

    /// A filtered socket.
    Socket,

    /// Nothing. The application uses the verified program.
    Load,
}

/// Row for one kind of program.
pub(super) struct Shape {
    /// Values from the host, in parameter order.
    pub arguments: &'static [Argument],

    /// How many of the first arguments the section name can supply.
    pub named: usize,

    /// Name of the section supplies a list with one element.
    pub list: bool,

    /// Attachment code.
    pub action: Action,
}

impl Shape {
    /// Needs kernel type information as well.
    pub(super) fn btf(&self) -> bool {
        matches!(self.action, Action::Hook(hook) if hook.contains("$btf"))
    }
}

/// Refuse a program for which generated code could only fail.
pub(super) fn check(name: &str, section: ProgramSection) -> Result<(), Error> {
    if section.place() == Place::Callback {
        return Err(Error::Program(name.into()));
    }
    Ok(())
}

/// Fill in a hook template.
pub(super) fn render<'a>(hook: &str, values: impl Iterator<Item = (&'a str, String)>) -> String {
    // Object names can contain any text, so never search a filled value.
    let values: Vec<_> = values.collect();
    let mut result = String::new();
    for (index, part) in hook.split('$').enumerate() {
        let end = part
            .find(|c: char| !c.is_ascii_lowercase())
            .unwrap_or(part.len());
        let (name, rest) = part.split_at(end);
        match values.iter().find(|(known, _)| *known == name) {
            Some((_, value)) if index > 0 => {
                result.push_str(value);
                result.push_str(rest);
            }
            _ => result.push_str(part),
        }
    }
    result
}

macro_rules! arguments {
    ($($name:ident: $ty:literal, $what:literal;)*) => {
        &[$(Argument { name: stringify!($name), ty: $ty, what: $what }),*]
    };
}

const FUNCTION: &[Argument] = arguments! { function: "&'a str", "kernel function"; };
const FUNCTIONS: &[Argument] = arguments! { names: "&'a [&'a str]", "kernel functions"; };
const EVENT: &[Argument] = arguments! { event: "&'a str", "kernel tracepoint"; };
const INDEX: &[Argument] = arguments! { index: "::core::num::NonZeroU32", "interface index"; };
const SITE: &[Argument] = arguments! { site: "&'a api::program::Probe<'a>", "function to probe"; };

/// Look up a kind of program.
#[expect(clippy::too_many_lines, reason = "a flat table")]
pub(super) fn shape(section: ProgramSection) -> Shape {
    let hook = |arguments, named, hook| Shape {
        arguments,
        named,
        list: false,
        action: Action::Hook(hook),
    };
    match section.place() {
        Place::Function => hook(FUNCTION, 1, "Function($function, $btf)"),
        Place::Functions => Shape {
            list: true,
            ..hook(FUNCTIONS, 1, "Functions($names, $btf)")
        },
        Place::TypedTracePoint => hook(EVENT, 1, "BtfTracePoint($event, $btf)"),
        Place::SecurityHook => hook(
            arguments! { name: "&'a str", "security hook"; },
            1,
            "Lsm($name, $btf)",
        ),
        Place::CgroupSecurityHook => hook(
            arguments! {
                name: "&'a str", "security hook";
                group: "::std::os::fd::BorrowedFd<'a>", "open cgroup v2 directory";
            },
            1,
            "LsmCgroup($name, $btf, $group)",
        ),
        Place::Iterator => hook(
            arguments! { kind: "&'a str", "kind of kernel object"; },
            1,
            "Iterator($kind, $btf)",
        ),
        Place::Extension => hook(
            arguments! {
                function: "&'a str", "function to replace";
                program: "&'a api::program::ProgramFd", "program that contains it";
            },
            1,
            "BpfFunction { function: $function, program: $program }",
        ),
        Place::TracePoint => hook(
            arguments! {
                category: "&'a str", "tracefs category";
                event: "&'a str", "event";
            },
            2,
            "TracePoint { category: $category, event: $event }",
        ),
        Place::RawTracePoint => hook(EVENT, 1, "RawTracePoint($event)"),
        Place::KernelProbe => hook(FUNCTION, 1, "KProbe($function)"),
        Place::KernelProbes => Shape {
            list: true,
            ..hook(FUNCTIONS, 1, "KProbes($names)")
        },
        Place::UserProbe => hook(SITE, 0, "UProbe($site)"),
        Place::UserProbes => hook(
            arguments! { sites: "&'a [api::program::Probe<'a>]", "functions of one file"; },
            0,
            "UProbes($sites)",
        ),
        Place::Counter => hook(
            arguments! { sampling: "api::program::Sampling", "sampling clock and rate"; },
            0,
            "PerfEvent($sampling)",
        ),
        Place::Receive => hook(
            arguments! {
                index: "::core::num::NonZeroU32", "interface index";
                mode: "api::program::XdpMode", "receive path";
            },
            0,
            "Xdp($index, $mode)",
        ),
        Place::TrafficControl => hook(INDEX, 0, "Tcx($index)"),
        Place::Netkit => hook(INDEX, 0, "Netkit($index)"),
        Place::Cgroup => hook(
            arguments! { group: "::std::os::fd::BorrowedFd<'a>", "open cgroup v2 directory"; },
            0,
            "Cgroup($group)",
        ),
        Place::Namespace => hook(
            arguments! { namespace: "::std::os::fd::BorrowedFd<'a>", "open network namespace"; },
            0,
            "Namespace($namespace)",
        ),
        Place::SocketMap => hook(
            arguments! { map: "::std::os::fd::BorrowedFd<'a>", "map of sockets"; },
            0,
            "SocketMap($map)",
        ),
        Place::Netfilter => hook(
            arguments! { place: "api::program::Netfilter", "netfilter hook and priority"; },
            0,
            "Netfilter($place)",
        ),
        Place::StaticEvent => Shape {
            arguments: arguments! { sites: "&'a api::program::Usdt<'a>", "all sites of the static event"; },
            named: 0,
            list: false,
            action: Action::Usdt,
        },
        Place::Socket if section == ProgramSection::SocketFilter => Shape {
            arguments: arguments! { local: "::std::net::SocketAddr", "local address to bind"; },
            named: 0,
            list: false,
            action: Action::Socket,
        },
        Place::Socket
        | Place::Infrared
        | Place::MapEntry
        | Place::Callback
        | Place::Netlink
        | Place::Direct => Shape {
            arguments: &[],
            named: 0,
            list: false,
            action: Action::Load,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_names_exactly_its_arguments() {
        for &section in ProgramSection::ALL {
            let shape = shape(section);
            assert!(shape.named <= shape.arguments.len());
            let Action::Hook(hook) = shape.action else {
                continue;
            };
            for argument in shape.arguments {
                assert!(hook.contains(&format!("${}", argument.name)), "{section:?}");
            }
            let count = shape.arguments.len() + usize::from(shape.btf());
            assert_eq!(hook.matches('$').count(), count, "{section:?}");
        }
    }

    #[test]
    fn a_filled_value_is_not_a_template() {
        let values = [("a", "\"$b\"".to_owned()), ("b", "2".to_owned())];
        assert_eq!(
            render("X { a: $a, b: $b }", values.into_iter()),
            "X { a: \"$b\", b: 2 }"
        );
    }
}
