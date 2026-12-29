"""Opt-in checks for Cargo feature selection and a generated application.

The feature checks only need Cargo with cached dependencies. The application
also needs stable Clippy, the pinned nightly with rust-src, and llc.
Neither check needs a guest or privileges.
"""

import os
import re
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest


class FeatureSets(unittest.TestCase):
    def test_toolkit_features_in_isolation(self):
        # One Cargo invocation per selection. A combined build would unify
        # features and could hide an accidental dependency on the loader.
        root = Path(__file__).resolve().parents[2]
        for package, flag, expected in [
            ("rsl-ebpf", "", set()),
            ("rsl-ebpf", "btf", {"btf"}),
            ("rsl-ebpf", "build", {"build"}),
            ("rsl-ebpf", "bindings", {"btf", "elf", "bindings"}),
            ("rsl-ebpf", "linux", {"linux"}),
            ("rsl-ebpf", "elf", {"btf", "elf"}),
            ("rsl-ebpf", "loader", {"btf", "elf", "linux", "loader"}),
            ("rsl", "", None),
            ("rsl", "full", {"btf"}),
            ("rsl", "ebpf", {"btf"}),
            ("rsl", "ebpf-build", {"btf", "build"}),
            ("rsl", "ebpf-bindings", {"btf", "elf", "bindings"}),
            ("rsl", "ebpf-linux", {"btf", "linux"}),
            ("rsl", "ebpf-elf", {"btf", "elf"}),
            ("rsl", "ebpf-loader", {"btf", "elf", "linux", "loader"}),
        ]:
            with self.subTest(package=package, flag=flag):
                command = ["cargo", "tree", "--locked", "--offline", "-p", package,
                           "--edges", "normal", "--prefix", "none", "--format", "{p}\t{f}"]
                if flag:
                    command.extend(["--features", flag])
                tree = subprocess.check_output(command, cwd=root, text=True)
                rows = [line for line in tree.splitlines() if line.startswith("rsl-ebpf ")]
                if expected is None:
                    self.assertEqual(rows, [])
                else:
                    self.assertEqual(len(rows), 1)
                    active = set(rows[0].rsplit("\t", 1)[1].split(","))
                    self.assertEqual(active - {"", "default"}, expected)


def attributes():
    """Name of each hook attribute with its context type, the expression that
    decides nothing special, and whether it has to return a number."""
    table = Path(__file__).resolve().parent.with_name("ebpf-macros") / "src/lib.rs"
    rows = {}
    for name, kind, rest in re.findall(r'^    (\w+) => family\("[^"]+", "(\w+)"\)(.*);$',
                                       table.read_text(), re.MULTILINE):
        verdict = re.search(r'\.decides\("([^"]+)"\)', rest)
        rows[name] = (kind, verdict and verdict[1], ".returns(" in rest)
    assert len(rows) > 80, "the table of attributes has another format"
    return rows


# These always name their system call in the program.
SYSTEM_CALLS = ("syscall_enter", "syscall_exit")


def target(name):
    """What the host supplies for an attribute without a target, or `None`
    if the kernel has no link for it."""
    exact = {
        "syscall_enter": None, "syscall_exit": None, "syscall": None, "tc": None, "tc_action": None,
        "xdp_devmap": None, "xdp_cpumap": None, "sk_reuseport": None, "sk_reuseport_migrate": None,
        "lirc_mode2": None, "struct_ops": None, "tracepoint": '("sched", "sched_switch")',
        "lsm_cgroup": '("file_open", group)', "uprobe": "&function", "uretprobe": "&function",
        "usdt": "&sites", "xdp": "(index, kit::program::XdpMode::Generic)", "socket": "([127, 0, 0, 1], 0).into()",
        "perf_event": "kit::program::Sampling::frequency(kit::program::Counter::CpuClock, 99)?",
        "netfilter": "kit::program::Netfilter::new(kit::program::Protocol::Ipv4, kit::program::Stage::LocalIn)",
    }
    if name in exact:
        return exact[name]
    if name.startswith("lwt_"):
        return None
    if name.startswith(("uprobe_", "uretprobe_")):
        return "&probes"
    if name.endswith("_multi") or name == "kprobe_session":
        return '&["name"]'
    if name.startswith(("tcx_", "netkit_")):
        return "index"
    if name.startswith(("cgroup_", "sk_", "sockops", "flow_")):
        return "group"
    return '"name"'


def setup_renamed_kernel(app):
    """Create a starter app with `rsl-ebpf` renamed to `kit` and write the
    complete kernel producer covering every hook attribute."""
    generator = Path(__file__).resolve().with_name("new.py")
    subprocess.run([sys.executable, generator, app], check=True)
    for path in (app / "Cargo.toml", app / "kernel/Cargo.toml"):
        path.write_text(path.read_text().replace("rsl-ebpf = {", 'kit = { package = "rsl-ebpf",'))

    # Every hook attribute, read from the table that defines them. Distinct
    # bytecode prevents identical-function folding.
    rows = attributes()
    entries = []
    for i, (name, (kind, verdict, number)) in enumerate(rows.items(), start=18):
        result, value = "", ""
        if verdict:
            result, value = f"-> Verdict<context::{kind}> ", verdict
        elif number:
            result, value = "-> i32 ", "0"
        where = "(close)" if name in SYSTEM_CALLS else ""
        entries.append(f"#[kit::producer::{name}{where}]\nfn observe_{name}(ctx: Context<context::{kind}>) "
                       f"{result}{{ let _ = &ctx; let _ = SEEN.increment({i}); {value} }}")

    # This one becomes a callback of a structure, which the host installs.
    entries.append("#[kit::producer::struct_ops]\nstatic SCHEDULER: sched_ext_ops = "
                   'sched_ext_ops { dequeue: observe_struct_ops, name: "starter", flags: 1 };')

    # Functions that cross programs are no hooks, so the table lacks them.
    entries.append("""
#[kit::producer::replaceable]
fn judge(event: &Event, total: &mut Event, bias: i16, strict: bool) -> bool {
    total.nanos += event.nanos;
    strict && bias < 0
}

#[kit::producer::xdp]
fn judged(ctx: Context<context::Xdp>) -> Verdict<context::Xdp> {
    let mut total = Event { thread: 0, nanos: 0 };
    if judge(&Event { thread: 1, nanos: 2 }, &mut total, -1, true) { ctx.pass() } else { ctx.drop() }
}

#[kit::producer::freplace(judge)]
fn harsh(_: &Event, total: &mut Event, _: i16, _: bool) -> bool {
    total.nanos = 0;
    false
}

#[kit::producer::freplace]
fn anywhere(ctx: Context<context::Xdp>) -> Verdict<context::Xdp> {
    ctx.drop()
}
""")

    # The macros name the toolkit `rsl_ebpf`. One line supports a rename.
    kernel = app / "kernel/src/main.rs"
    kernel.write_text(kernel.read_text().replace("rsl_ebpf::", "kit::") + """
extern crate kit as rsl_ebpf;
use kit::Plain;
use kit::producer::context::{self, Context, Verdict};
use kit::producer::{Global, HashMap, Ring, StackTrace};

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Event {
    thread: u64,
    nanos: u64,
}

#[map]
static DATA: HashMap<u32, u64> = HashMap::new(16);

#[map]
static EVENTS: Ring<Event> = Ring::new(4096);

#[map]
static TEXTS: Ring<[u8]> = Ring::new(4096);

#[map]
static HISTORY: Ring<Event> = Ring::overwriting(4096);

#[map]
static REQUESTS: kit::producer::UserRing<Event> = kit::producer::UserRing::new(4096);

#[map]
static HEAP: kit::producer::Arena<Event> = kit::producer::Arena::new(16);

#[map]
static STACKS: StackTrace<32> = StackTrace::new(256, kit::stack::Format::BuildIds);

#[map]
static SEEN: Counters = Counters::new(200);

// A name the object macro must leave free.
#[allow(dead_code)]
static LICENSE: u32 = 0;

#[kit::producer::kprobe(do_nanosleep)]
fn raw() {
    //! An inner comment stays inside the function.
    // The parameter which carries the context must not be shadowed.
    if let Some(start) = DATA.get(&1) {
        let sent = EVENTS.send(&Event { thread: 1, nanos: start });
        let _ = SEEN.increment(if sent { 15 } else { 16 });
    }
}

// Generated code keeps its own names and lints inside another macro.
#[deny(unsafe_code)]
mod wrapped {
    macro_rules! entry {
        ($name:ident, $context:ty, $argument:tt) => {
            #[kit::producer::fentry(vfs_read)]
            fn $name(_: $context, _: $argument) {}
        };
    }
    entry!(inside, kit::producer::context::Context<kit::producer::context::FEntry>, u64);
}

#[syscall_enter(execve)]
fn parameters(ctx: Context<context::TracePoint>, path: kit::producer::UserPtr<u8>) {
    let _ = ctx;
    if path.read_text::<128>().is_ok_and(|path| path != kit::Text::empty()) {
        let _ = SEEN.increment(17);
    }
}
""" + "\n".join(entries))
    return rows, kernel


class ExternalProject(unittest.TestCase):
    def test_clippy_and_offline_link_in_a_fresh_application(self):
        with tempfile.TemporaryDirectory(prefix="rsl-starter-") as root:
            app = Path(root) / "my observer"
            env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(app / "target"))
            env.pop("RSL_EBPF_GUEST", None)
            generator = Path(__file__).resolve().with_name("new.py")
            subprocess.run([sys.executable, generator, app], check=True, env=env)

            # Run Clippy first. A cached kernel built by cargo run could hide
            # a host clippy-driver selecting the wrong sysroot for build-std.
            subprocess.run(["cargo", "clippy", "--offline", "--all-targets", "--", "-D", "warnings"],
                           cwd=app, check=True, env=env)
            result = subprocess.run(["cargo", "run", "--offline", "--locked"], cwd=app, check=True,
                                    env=env, stdout=subprocess.PIPE, text=True)
            self.assertEqual(result.stdout.strip(), "linked count and CALLS offline")


    def test_renamed_dependency_all_entries_and_moving_fields(self):
        # Compile the producer and every generated host signature in a
        # separate workspace, including the USDT group and stack adapter.
        with tempfile.TemporaryDirectory(prefix="rsl-bindings-") as root:
            app = Path(root) / "app"
            env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(app / "target"))
            env.pop("RSL_EBPF_GUEST", None)
            rows, _ = setup_renamed_kernel(app)

            # A single named integer and a struct with one field. Move it,
            # then change its sign without changing the storage width.
            def layout(offset, signed):
                strings = b"\0int\0task\0pid\0"
                records = struct.pack("<10I", 1, 1 << 24, 4, (signed << 24) | 32,
                                      5, (4 << 24) | 1, 8, 10, 1, offset)
                return (struct.pack("<HBB5I", 0xeb9f, 1, 0, 24, 0, len(records),
                                    len(records), len(strings)) + records + strings)

            for name, data in (("reference", layout(0, 1)), ("moved", layout(32, 1)),
                               ("changed", layout(32, 0))):
                (app / f"{name}.btf").write_bytes(data)
            build = app / "build.rs"
            build.write_text(build.read_text().replace("rsl_ebpf", "kit")
                             .replace("std::io::Result<()>", "Result<(), Box<dyn std::error::Error>>")
                             .replace("Generator::default()",
                                      'Generator::new("kit")?.event("EVENTS", "crate::Event")?'
                                      '.event("TEXTS", "[u8]")?'
                                      '.event("HISTORY", "crate::Event")?'
                                      '.event("REQUESTS", "crate::Event")?'
                                      '.event("HEAP", "crate::Event")?')
                             .replace("    Ok(())", """
    let btf = kit::btf::Btf::parse(include_bytes!("reference.btf"))?;
    let code = kit::bindings::Generator::new("kit")?.fields(&btf, "task", &["pid"])?;
    std::fs::write(std::path::Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("fields.rs"), code)?;
    Ok(())"""))
            host = app / "src/main.rs"
            check = """
    let _ = Observer::prepare(&Config { owner, ..Config::default() })?;
    let before = Fields::resolve(&kit::btf::Btf::parse(include_bytes!("../reference.btf"))?)?;
    let after = Fields::resolve(&kit::btf::Btf::parse(include_bytes!("../moved.btf"))?)?;
    let sample = [(-7i32).to_le_bytes(), 42i32.to_le_bytes()].concat();
    assert_eq!(before.field_pid.read(&sample)?, -7);
    assert_eq!(after.field_pid.read(&sample)?, 42);
    assert!(Fields::resolve(&kit::btf::Btf::parse(include_bytes!("../changed.btf"))?).is_err());
    let _ = |app: &mut Observer| app.history.read().map(|found: Option<Event>| found);
    let _ = (observer::maps::take_data, observer::maps::take_events, observer::maps::take_stacks);
    let _ = (attach, observer::globals::set_owner, observer::maps::take_calls);
"""
            check += "    let _ = observer::programs::install_scheduler;\n"
            check += "".join(f"    let _ = observer::programs::{'install' if target(name) or name in SYSTEM_CALLS else 'load'}"
                             f"_observe_{name};\n" for name in rows if name != "struct_ops")
            targets = "".join(f"        observe_{name}: {target(name)},\n" for name in rows if target(name))
            targets += ("        judged: (index, kit::program::XdpMode::Generic),\n"
                        '        harsh: &other,\n        anywhere: ("filter", &other),\n')
            source = (host.read_text().replace("rsl_ebpf", "kit")
                      .replace("    // A normal cargo", check + "    // A normal cargo")
                      .replace("use observer::", "extern crate kit as rsl_ebpf;\nuse observer::")
                      # Only the entries without a target in the producer ask
                      # for one. Every other argument would be a missing field.
                      .replace("    let links = app.attach()?;", """
    let vmlinux = std::fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = kit::btf::Btf::parse(&vmlinux)?;
    let links = attach(&mut app, &btf)?;""")
                      + '\ninclude!(concat!(env!("OUT_DIR"), "/fields.rs"));\n' + """
#[derive(Clone, Copy, kit::Plain)]
#[repr(C)]
pub struct Event {
    thread: u64,
    nanos: u64,
}

fn attach(app: &mut Observer, btf: &kit::btf::Btf<'_>) -> Result<observer::Links, Box<dyn Error>> {
    let _: &mut kit::loader::Events<Event> = &mut app.events;
    let _: &mut kit::loader::Sender<Event> = &mut app.requests;
    let _: &kit::loader::Arena<Event> = &app.heap;
    let _: &kit::loader::HashMap<[u8; 4], [u8; 8]> = &app.data;
    let index = std::num::NonZeroU32::MIN;
    let file = kit::program::ProbeFile::current()?;
    let function = file.function("main")?;
    let sites = file.usdt("provider", "event")?;
    let probes = [file.at(0)];
    let other = kit::program::ProgramFd::open("/sys/fs/bpf/other")?;
    let group = std::fs::File::open("/sys/fs/cgroup")?;
    let group = std::os::fd::AsFd::as_fd(&group);
    let links = app.attach(observer::Targets {
@TARGETS@        btf,
    })?;
    let _: (&kit::program::Link, &Vec<kit::program::Link>, &std::net::UdpSocket) =
        (&links.raw, &links.observe_usdt, &links.observe_socket);
    Ok(links)
}
""".replace("@TARGETS@", targets))
            host.write_text(source)
            subprocess.run(["cargo", "run", "--offline"], cwd=app, check=True, env=env)

            # Wrong widths and renamed maps fail at the caller before loading.
            for wrong, diagnostic in ((source.replace("Config { owner }", "Config { owner: 1u32 }"),
                                       "mismatched types"),
                                      (source.replace("Config { owner }", "Config {}"),
                                       "missing field `owner`"),
                                      (source.replace("app.calls", "app.callz"), "callz"),
                                      (source.replace("        observe_kprobe: \"name\",\n", ""),
                                       "missing field `observe_kprobe`")):
                host.write_text(wrong)
                result = subprocess.run(["cargo", "check", "--offline", "--locked"], cwd=app, env=env,
                                        stderr=subprocess.PIPE, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(diagnostic, result.stderr)


class BpfCompileRejections(unittest.TestCase):
    """Compile-rejection checks for BPF macros and producer types.

    Needs only the pinned nightly with rust-src (no llc or guest kernel).
    """

    def test_invalid_bpf_producers_are_rejected_with_clear_diagnostics(self):
        with tempfile.TemporaryDirectory(prefix="rsl-bpf-reject-") as root:
            app = Path(root) / "app"
            env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(app / "target"))
            env.pop("RSL_EBPF_GUEST", None)
            _, kernel = setup_renamed_kernel(app)
            # Confirm the valid renamed kernel compiles before mutating it.
            subprocess.run(
                ["cargo", "+nightly-2026-06-17", "check", "--offline", "--locked",
                 "--release", "-Zbuild-std=core", "--target", "bpfel-unknown-none"],
                cwd=app / "kernel", env=env, check=True,
            )

            # Compile-check all BPF-side `text` snippets in guide/*.md using the
            # same compiled `core` + `rsl-ebpf` target directory.
            self._check_guide_bpf_snippets(app, env)

            # These checks use the real BPF compiler with the producer's
            # own lint settings. Every message has to name the mistake.
            original = kernel.read_text()
            later = "\n#[derive(Clone, Copy, Plain)]\n#[repr(C)]\nstruct Later { count: u64, timer: kit::Timer }\n"

            job = "\n#[derive(Clone, Copy, Default, Plain)]\n#[repr(C)]\nstruct Job { cost: u64, node: kit::ListNode }\n"

            def use_later(expression):
                return (later + "#[map]\nstatic BAD: HashMap<u32, Later> = HashMap::new(1);\n"
                        f"#[kit::producer::kprobe]\nfn bad() {{ let _ = {expression}; }}")
            bytes_ring = ("#[map]\nstatic BAD: kit::producer::Ring<[u8]> = kit::producer::Ring::new(4096);\n"
                          "#[kit::producer::kprobe]\nfn bad() { ")
            for invalid, diagnostic in (
                ("#[kit::producer::tracepoint(a::b)]\nfn bad(ctx: Context<context::TracePoint>) "
                 "{ let _ = *ctx.as_ptr(); }", "dereference of raw pointer"),
                ("#[kit::producer::tracepoint(sys_enter)]\nfn bad() {}", "target like #[tracepoint(sched::sched_switch)]"),
                ("#[kit::producer::tracepoint(\"a/b\")]\nfn bad() {}", "without quotes: #[tracepoint(a::b)]"),
                ("#[syscall_enter(exceve)]\nfn bad() {}", "did you mean `execve`?"),
                ("#[kit::producer::tracepoint(a::b)]\nfn bad(_: Context<context::Xdp>) {}", "mismatched types"),
                ("#[syscall_enter(openat)]\nfn bad(filename: kit::producer::UserPtr<u8>) {}",
                 "this one is `dfd`"),
                ("#[syscall_enter(close)]\nfn bad(fd: u32, more: u32) {}", "this system call has only (fd)"),
                ("#[kit::producer::syscall_exit(close)]\nfn bad(fd: u32, result: i64) {}", "only the result of the call"),
                ("#[syscall_enter(close)]\nfn bad(fd: char) {}",
                 "`char` cannot be a parameter of this entry function"),
                ("#[kit::producer::kprobe(a)]\nfn bad(first: u64) {}", "ctx.argument"),
                ("#[map]\nstatic BAD: Ring<kit::Text<10>> = Ring::new(4096);",
                 "a multiple of eight, up to 128"),
                ("#[syscall_enter(chdir)]\nfn bad(path: kit::producer::UserPtr<u8>) "
                 "{ let _ = path.read_text::<256>(); }", "a multiple of eight, up to 128"),
                ("#[kit::producer::fentry]\nfn bad(#[cfg(any())] a: u64) {}", "cannot be conditional"),
                ("#[kit::producer::kprobe]\nfn bad() -> u32 { 0 }", "only observes: return nothing"),
                ("#[kit::producer::xdp]\nfn bad() {}", "return Verdict<Xdp>, for example ctx.pass()"),
                ("#[kit::producer::xdp]\nfn bad() -> u32 { 0 }",
                 "a program of the family `Xdp` cannot return `u32`"),
                ("#[kit::producer::kprobe(a, sleepable)]\nfn bad() {}", "has no option `sleepable`"),
                ("#[kit::producer::tcx_ingress]\nfn bad(_: Context<context::TcxIngress>) "
                 "-> Verdict<context::Xdp> { Verdict::from_code(2) }",
                 "a program of the family `TcxIngress` cannot return `Verdict<Xdp>`"),
                ("#[global]\nstatic BAD: u32 = 0;", "cannot be set by the host"),
                ("#[global]\nstatic BAD: Global<bool> = Global::new(false);",
                 "cannot be set by the host"),
                ("#[map]\nstatic BAD: u32 = 0;", "is not a map"),
                ("#[derive(Clone, Copy, Plain)]\n#[repr(C)]\nstruct Bad { a: u32, b: u64 }",
                 "Bad has padding"),
                ("#[map]\nstatic BAD: kit::producer::UserRing<u64> = kit::producer::UserRing::new(5000);", "bytes.is_power_of_two()"),
                ("#[map]\nstatic BAD: kit::producer::Arena<[u8; 4097]> = kit::producer::Arena::new(1);",
                 "root as u64 <= pages as u64 * PAGE"),
                ("#[map]\nstatic BAD: kit::producer::Arena<kit::Timer> = kit::producer::Arena::new(1);",
                 "only the value of a map can contain a part that belongs to Linux"),
                ("#[map]\nstatic BAD: Ring<bool> = Ring::new(4096);",
                 "cannot cross between the kernel and the host"),
                # What the kernel offers one family is not a method of another.
                ("#[kit::producer::kprobe]\nfn bad(ctx: Context<context::KProbe>) { let _ = ctx.load::<u8>(0); }",
                 "no method named `load`"),
                ("#[kit::producer::netkit_peer]\nfn bad(ctx: Context<context::Netkit>) "
                 "-> Verdict<context::Netkit> { ctx.redirect_peer(1) }", "no method named `redirect_peer`"),
                ("#[kit::producer::netfilter]\nfn bad(ctx: Context<context::Netfilter>) "
                 "-> Verdict<context::Netfilter> { ctx.redirect(1) }", "no method named `redirect`"),
                ("#[kit::producer::replaceable]\nfn bad(_: char) {}",
                 "`char` cannot be a parameter of a function that crosses programs"),
                ("#[kit::producer::replaceable]\nfn bad() -> char { 'a' }",
                 "a function that crosses programs cannot return `char`"),
                ("#[kit::producer::replaceable]\nfn bad(_: Context<context::TracePoint>) {}",
                 "the context of this family cannot be passed"),
                ("#[kit::producer::freplace(judge)]\nfn bad(_: u8, _: u8, _: u8, _: u8, _: u8, _: u8) {}",
                 "at most 5 parameters"),
                ("#[kit::producer::replaceable]\n#[inline]\nfn bad() {}", "inline"),
                ("#[kit::producer::kprobe]\nfn bad() { kit::producer::print!(\"%d %d\", 1u32); }",
                 "one argument for each conversion"),
                ("#[kit::producer::kprobe]\nfn bad() { kit::producer::output!(kit::Stream::Output, \"%d\"); }",
                 "one argument for each conversion"),
                # Reading a struct value can race, so only integers have get.
                ("#[map]\nstatic BAD: HashMap<u32, Event> = HashMap::new(1);\n"
                 "#[kit::producer::kprobe]\nfn bad() { let _ = BAD.get(&1); }", "`get` exists"),
                ("#[map]\nstatic BAD: kit::producer::PrefixMap<4, u64> = kit::producer::PrefixMap::new(1);",
                 "would not be aligned behind an address"),
                ("#[map]\nstatic BAD: kit::producer::ArrayOfMaps<kit::producer::PerfCounters> = "
                 "kit::producer::ArrayOfMaps::new(1, kit::producer::PerfCounters::new());",
                 "a map of maps cannot hold"),
                ("#[map]\nstatic BAD: kit::producer::PerCpuArray<Later> = kit::producer::PerCpuArray::new(1);" + later,
                 "this kind of map does not support a part of its value"),
                ("#[derive(Clone, Copy, Plain)]\n#[repr(C)]\nstruct Bare { jobs: kit::List<Job> }\n"
                 "#[map]\nstatic BAD: HashMap<u32, Bare> = HashMap::new(1);" + job,
                 "a list or a tree needs a `SpinLock` in the same struct"),
                ("#[derive(Clone, Copy, Plain)]\n#[repr(C)]\n"
                 "struct Leaky { jobs: kit::List<Job>, lock: kit::ResilientLock, n: u32 }\n"
                 "#[map]\nstatic BAD: HashMap<u32, Leaky> = HashMap::new(1);" + job,
                 "a list or a tree needs a `SpinLock` in the same struct"),
                ("#[map]\nstatic BAD: HashMap<u32, Job> = HashMap::new(1);" + job,
                 "this kind of map does not support a part of its value"),
                ("#[derive(Clone, Copy, Plain)]\n#[repr(C)]\nstruct Shared { page: kit::UserPage<u64> }\n"
                 "#[map]\nstatic BAD: HashMap<u32, Shared> = HashMap::new(1);",
                 "this type has no name for Linux"),
                ("#[map]\nstatic BAD: HashMap<Later, u64> = HashMap::new(1);" + later,
                 "only the value of a map can contain"),
                ("#[derive(Clone, Copy, Plain)]\n#[repr(C)]\nstruct Many { timers: [kit::Timer; 2] }\n"
                 "#[map]\nstatic BAD: HashMap<u32, Many> = HashMap::new(1);", "Linux allows one timer"),
                (use_later("BAD.get(&1)"), "`get` exists"),
                ("#[map]\nstatic BAD: kit::producer::Ring<Plainless> = kit::producer::Ring::new(4096);\n"
                 "struct Plainless(u32);", "cannot cross between the kernel and the host"),
                (bytes_ring + "let mut kept = None; let _ = BAD.send_with(8, |event| { kept = Some(event); Ok(()) });"
                 " let _ = kept; }", "borrowed data escapes outside of closure"),
                (bytes_ring + "let _ = BAD.send(&1u64); }", "the method `send` exists for struct `Ring<[u8]>`"),
                ("#[kit::producer::lsm(file_open)]\nfn bad(file: kit::producer::KernelPtr<u8>) -> i32 { "
                 "let _ = kit::producer::Bytes::of_file(file, |bytes| bytes.part(0..4, |_| Ok(()))); 0 }",
                 "`part` exists"),
            ):
                with self.subTest(invalid=invalid):
                    kernel.write_text(original + "\n" + invalid)
                    result = subprocess.run(
                        ["cargo", "+nightly-2026-06-17", "check", "--offline", "--locked",
                         "--release", "-Zbuild-std=core", "--target", "bpfel-unknown-none"],
                        cwd=app / "kernel", env=env, stderr=subprocess.PIPE, text=True,
                    )
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(diagnostic, result.stderr)

            # The compiler looks at these when it generates code.
            for invalid, diagnostic in (
                (use_later("unsafe { BAD.lookup(&1) }"), "a program cannot copy a timer"),
                (later + "#[kit::producer::kprobe]\nfn bad() { let _ = kit::Owned::new(&Later { count: 0, "
                 "timer: kit::Timer::new() }); }", "an object cannot have a timer"),
                (job + "#[kit::producer::kprobe]\nfn bad() { let _ = kit::Owned::new(&Job::default())"
                 ".and_then(|job| job.share()); }", "an object with several owners needs a `RefCount`"),
                ("#[derive(Clone, Copy, Default, Plain)]\n#[repr(C)]\nstruct Two { a: kit::ListNode, b: kit::ListNode }\n"
                 "#[derive(Clone, Copy, Plain)]\n#[repr(C)]\nstruct All { items: kit::List<Two>, lock: kit::SpinLock, n: u32 }\n"
                 "#[map]\nstatic BAD: HashMap<u32, All> = HashMap::new(1);\n"
                 "#[kit::producer::kprobe]\nfn bad() { if let Some(all) = BAD.slot(&1) { let all = all.parts(); "
                 "let _ = all.lock.with(|| all.items.pop_front()); } }", "name one node of this kind"),
                (use_later("{ let count = kit::producer::monotonic_ns(); BAD.slot(&1).map(|entry| "
                           "entry.parts().timer.prepare(&BAD, move |_, _, entry| entry.parts().count.set(count))) }"),
                 "the closure runs later"),
                (use_later("BAD.slot(&1).map(|entry| hold(|held| entry.parts().timer.prepare(&BAD, "
                           "move |_, _, entry| entry.parts().count.set(held.work()))))") + """
#[derive(Clone, Copy)]
struct Held<'a>(core::marker::PhantomData<&'a mut &'a ()>);
impl Held<'_> { fn work(self) -> u64 { 1 } }
fn hold<R>(section: impl for<'a> FnOnce(Held<'a>) -> R) -> R { section(Held(core::marker::PhantomData)) }
""", "borrowed data escapes outside of closure"),
            ):
                with self.subTest(invalid=invalid):
                    kernel.write_text(original + "\n" + invalid)
                    result = subprocess.run(
                        ["cargo", "+nightly-2026-06-17", "build", "--offline", "--locked",
                         "--release", "-Zbuild-std=core", "--target", "bpfel-unknown-none"],
                        cwd=app / "kernel", env=env, stderr=subprocess.PIPE, text=True,
                    )
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(diagnostic, result.stderr)

    def _check_guide_bpf_snippets(self, app, env):
        """Extract and compile-check every BPF `text` code block in guide/*.md."""
        guide = Path(__file__).resolve().with_name("guide")

        def blocks(chapter):
            text = (guide / chapter).read_text(encoding="utf-8")
            return [m.group(1) for m in re.finditer(r"```text\n(.*?)```", text, re.S)]

        def no_ellipsis(code):
            return code.replace("-> i32 { … }", "-> i32 { 0 }").replace("{ … }", "{}")

        # Every BPF snippet in guide/*.md, wrapped only with imports/stub context
        # needed to make fragments valid Rust modules.
        modules = [
            ("bindings_full", blocks("bindings.md")[2].replace('rsl_ebpf::object!(license: "GPL");', "")),
            ("bindings_params", """
                use rsl_ebpf::{Plain, Text};
                use rsl_ebpf::producer::{Ring, UserPtr, command, map, syscall_enter, syscall_exit};
                #[derive(Clone, Copy, Plain)] #[repr(C)] struct Open { command: Text<16>, path: Text<128> }
                #[map] static EVENTS: Ring<Open> = Ring::new(4096);
            """ + no_ellipsis(blocks("bindings.md")[3])),
            ("hooks_iter", """
                use rsl_ebpf::producer::maps::Slot;
                use rsl_ebpf::producer::{KernelPtr, iter};
                use rsl_ebpf::producer::context::{Context, Iterator};
            """ + blocks("hooks.md")[0]),
            ("hooks_replace", """
                use rsl_ebpf::Plain;
                use rsl_ebpf::producer::{freplace, replaceable, xdp};
                use rsl_ebpf::producer::context::{Context, Verdict, Xdp};
            """ + blocks("hooks.md")[2] + "\n" + blocks("hooks.md")[3]),
            ("kernel_btf", blocks("kernel.md")[0]),
            ("kernel_extern", blocks("kernel.md")[1]),
            ("kernel_struct_ops", """
                #[struct_ops] fn window(_: Context<StructOps>, _: KernelPtr<u8>) -> u32 { 2 }
                #[struct_ops] fn avoid(_: Context<StructOps>, _: KernelPtr<u8>, _: u32, _: u32) {}
            """ + blocks("kernel.md")[2]),
            ("kernel_tcp_ops", """
                use rsl_ebpf::producer::struct_ops;
                use rsl_ebpf::producer::context::{Context, StructOps};
                #[struct_ops] fn hurry(_: Context<StructOps>, _: u64) -> u32 { 1 }
            """ + blocks("kernel.md")[3]),
            ("kernel_per_cpu", """
                use rsl_ebpf::producer::{field, per_cpu};
                fn check() {
            """ + blocks("kernel.md")[4] + "\nlet _ = this; }"),
            ("kernel_has", """
                use rsl_ebpf::producer::{KernelPtr, field, kernel_has};
                unsafe extern "C" { fn bpf_task_from_vpid(pid: i32) -> *mut u8; }
                fn check(task: KernelPtr<u8>, pid: i32) {
            """ + blocks("kernel.md")[5] + "\nlet _ = state; }"),
            ("kernel_lsm", """
                use rsl_ebpf::producer::{KernelPtr, lsm};
            """ + no_ellipsis(blocks("kernel.md")[6])),
            ("loaded_streams", """
                use rsl_ebpf::producer::tcx_ingress;
                use rsl_ebpf::producer::context::{Context, TcxIngress, Verdict};
            """ + blocks("loaded.md")[0]),
            ("maps_slot", """
                use rsl_ebpf::maps::Update;
                use rsl_ebpf::producer::{HashMap, map};
            """ + blocks("maps.md")[0].replace("if let Some", "fn run(process: u32, bytes: u64) {\nif let Some") + "\n}"),
            ("maps_timer", """
                use rsl_ebpf::{Plain, Timer};
                use rsl_ebpf::producer::{HashMap, map};
            """ + blocks("maps.md")[1].replace("let session =", "fn run(id: u32) -> Option<()> {\nlet session =") + "\nSome(())\n}"),
            ("maps_lock", """
                use rsl_ebpf::{Plain, SpinLock};
                use rsl_ebpf::producer::{Array, map};
                #[map] static TOTALS: Array<Total> = Array::new(1);
            """ + blocks("maps.md")[2].replace("let total =", "fn run(length: u64) -> Option<()> {\nlet total =") + "\nSome(())\n}"),
            ("maps_list", """
                use rsl_ebpf::{List, ListNode, Owned, Plain, SpinLock};
                use rsl_ebpf::producer::{Array, map};
                #[map] static BACKLOG: Array<Backlog> = Array::new(1);
            """ + blocks("maps.md")[3].replace("let backlog =", "fn run() -> Option<()> {\nlet backlog =") + "\nlet _ = cost; Some(())\n}"),
            ("maps_rcu", """
                use rsl_ebpf::{Kept, Plain, Task};
                use rsl_ebpf::producer::{Array, field, map, rcu};
                #[derive(Clone, Copy, Plain)] #[repr(C)] struct Watched { task: Kept<Task> }
                #[map] static WATCHED: Array<Watched> = Array::new(1);
                fn run(pid: i32) -> Option<()> {
                    let watched = WATCHED.slot(0)?.parts();
            """ + blocks("maps.md")[4] + "\nlet _ = pid; Some(())\n}"),
            ("maps_bytes", """
                use rsl_ebpf::producer::{Counters, Ring, map, tc};
                use rsl_ebpf::producer::context::{Classifier, Context, Verdict};
            """ + blocks("maps.md")[5]),
            ("maps_overwriting", """
                use rsl_ebpf::Plain;
                use rsl_ebpf::producer::{Ring, map};
                #[derive(Clone, Copy, Plain)] #[repr(C)] struct Step { value: u64 }
            """ + blocks("maps.md")[6]),
            ("maps_user_ring", """
                use core::ops::ControlFlow;
                use rsl_ebpf::Plain;
                use rsl_ebpf::maps::Update;
                use rsl_ebpf::producer::{HashMap, UserRing, map, syscall};
                #[derive(Clone, Copy, Plain)] #[repr(C)] struct Limit { bytes: u64, process: u32, _pad: u32 }
                #[map] static WATCHED: HashMap<u32, u64> = HashMap::new(16);
            """ + blocks("maps.md")[7]),
            ("maps_arena", """
                use rsl_ebpf::{ArenaPtr, Plain};
                use rsl_ebpf::producer::{Arena, map};
            """ + blocks("maps.md")[8]),
            ("packets_tcx", """
                use rsl_ebpf::producer::{Counters, map, tcx_ingress};
                use rsl_ebpf::producer::context::{Context, TcxIngress, Verdict};
                #[map] static PACKETS: Counters = Counters::new(4);
            """ + blocks("packets.md")[1]),
            ("profiling_branches", """
                use rsl_ebpf::{Plain, branch::Branch};
                use rsl_ebpf::producer::{Ring, map, perf_event};
                use rsl_ebpf::producer::context::{Context, PerfEvent};
                #[derive(Clone, Copy, Plain)] #[repr(C)] struct Sample { count: i64, branches: [Branch; 16] }
                #[map] static SAMPLES: Ring<Sample> = Ring::new(4096);
            """ + blocks("profiling.md")[0]),
            ("profiling_stacks", blocks("profiling.md")[1]),
            ("userspace_filter", blocks("userspace.md")[0]),
        ]

        kernel = app / "kernel/src/main.rs"
        saved = kernel.read_text(encoding="utf-8")
        try:
            body = [
                "#![no_std]",
                "#![no_main]",
                "#![allow(dead_code, unused_imports, unused_variables, clippy::all)]",
                "extern crate kit as rsl_ebpf;",
                'rsl_ebpf::object!(license: "GPL");',
            ]
            for name, code in modules:
                body.append(f"mod {name} {{\n{code}\n}}")
            kernel.write_text("\n".join(body), encoding="utf-8")
            result = subprocess.run(
                ["cargo", "+nightly-2026-06-17", "check", "--offline", "--locked",
                 "--release", "-Zbuild-std=core", "--target", "bpfel-unknown-none"],
                cwd=app / "kernel", env=env, stderr=subprocess.PIPE, text=True,
            )
            self.assertEqual(result.returncode, 0, f"guide BPF snippets failed to compile:\n{result.stderr}")
        finally:
            kernel.write_text(saved, encoding="utf-8")

if __name__ == "__main__":
    unittest.main()
