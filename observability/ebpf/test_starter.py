"""Opt-in checks for Cargo feature selection and a generated application.

The feature checks only need Cargo with cached dependencies. The application
also needs stable Clippy, the pinned nightly with rust-src, and llc.
Neither check needs a guest or privileges.
"""

import os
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
            generator = Path(__file__).resolve().with_name("new.py")
            subprocess.run([sys.executable, generator, app], check=True, env=env)
            for path in (app / "Cargo.toml", app / "kernel/Cargo.toml"):
                path.write_text(path.read_text().replace("rsl-ebpf = {", 'kit = { package = "rsl-ebpf",'))

            # Every attribute, with and without a target. Distinct bytecode
            # prevents identical-function folding.
            tracing = {"raw_tp": "RawTracePoint", "tp_btf": "BtfTracePoint",
                       "kprobe": "KProbe", "kretprobe": "KRetProbe", "fentry": "FEntry",
                       "fexit": "FExit", "uprobe": "UProbe", "uretprobe": "URetProbe",
                       "usdt": "Usdt", "perf_event": "PerfEvent"}
            packets = {"socket": "SocketFilter", "xdp": "Xdp", "tcx_ingress": "TcxIngress",
                       "tcx_egress": "TcxEgress", "cgroup_ingress": "CgroupIngress",
                       "cgroup_egress": "CgroupEgress"}
            families = [*tracing, *packets]
            entries = [f"#[kit::producer::{name}]\nfn observe_{name}(_: Context<context::{kind}>) "
                       f"{{ let _ = SEEN.increment({i}); }}"
                       for i, (name, kind) in enumerate(tracing.items())]
            entries += [f"#[kit::producer::{name}]\nfn observe_{name}(ctx: Context<context::{kind}>) "
                        f"-> Verdict<context::{kind}> {{ let _ = SEEN.increment({i}); ctx.pass() }}"
                        for i, (name, kind) in enumerate(packets.items(), start=len(tracing))]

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
static STACKS: StackTrace<32> = StackTrace::new(256, kit::stack::Format::BuildIds);

#[map]
static SEEN: Counters = Counters::new(17);

// A name the object macro must leave free.
#[allow(dead_code)]
static LICENSE: u32 = 0;

#[kit::producer::kprobe("do_nanosleep")]
fn raw() {
    //! An inner comment stays inside the function.
    // The parameter which carries the context must not be shadowed.
    if let Some(start) = DATA.get(&1) {
        let sent = EVENTS.send(&Event { thread: 1, nanos: start });
        let _ = SEEN.increment(if sent { 15 } else { 16 });
    }
}
""" + "\n".join(entries))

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
                             .replace("Generator::default()", 'Generator::new("kit")?')
                             .replace("    Ok(())", """
    let btf = kit::btf::Btf::parse(include_bytes!("reference.btf"))?;
    let code = kit::bindings::Generator::new("kit")?.fields(&btf, "task", &["pid"])?;
    std::fs::write(std::path::Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("fields.rs"), code)?;
    Ok(())"""))
            host = app / "src/main.rs"
            check = """
    let before = Fields::resolve(&kit::btf::Btf::parse(include_bytes!("../reference.btf"))?)?;
    let after = Fields::resolve(&kit::btf::Btf::parse(include_bytes!("../moved.btf"))?)?;
    let sample = [(-7i32).to_le_bytes(), 42i32.to_le_bytes()].concat();
    assert_eq!(before.field_pid.read(&sample)?, -7);
    assert_eq!(after.field_pid.read(&sample)?, 42);
    assert!(Fields::resolve(&kit::btf::Btf::parse(include_bytes!("../changed.btf"))?).is_err());
    let _ = (observer::maps::take_data, observer::maps::take_events, observer::maps::take_stacks);
"""
            check += "".join(f"    let _ = observer::programs::install_observe_{kind};\n"
                             for kind in families)
            source = (host.read_text().replace("rsl_ebpf", "kit")
                      .replace("    // A normal cargo", check + "    // A normal cargo")
                      + '\ninclude!(concat!(env!("OUT_DIR"), "/fields.rs"));\n')
            host.write_text(source)
            subprocess.run(["cargo", "run", "--offline"], cwd=app, check=True, env=env)

            # Wrong widths and renamed maps fail at the caller before loading.
            for wrong, diagnostic in ((source.replace("globals, owner)?", "globals, 1u32)?"),
                                       "mismatched types"),
                                      (source.replace("take_calls(", "take_callz("), "take_callz")):
                host.write_text(wrong)
                result = subprocess.run(["cargo", "check", "--offline", "--locked"], cwd=app, env=env,
                                        stderr=subprocess.PIPE, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(diagnostic, result.stderr)

            # These checks use the real BPF compiler with the producer's
            # own lint settings. Every message has to name the mistake.
            original = kernel.read_text()
            for invalid, diagnostic in (
                ("#[tracepoint(\"a/b\")]\nfn bad(ctx: Context<context::TracePoint>) "
                 "{ let _ = *ctx.as_ptr(); }", "dereference of raw pointer"),
                ("#[tracepoint(\"sys_enter\")]\nfn bad() {}", "target like \"category/event\""),
                ("#[tracepoint(\"a/b\")]\nfn bad(_: Context<context::Xdp>) {}", "mismatched types"),
                ("#[kit::producer::kprobe]\nfn bad() -> u32 { 0 }", "only observes: return nothing"),
                ("#[kit::producer::xdp]\nfn bad() {}", "return Verdict<Xdp>"),
                ("#[kit::producer::xdp]\nfn bad() -> u32 { 0 }", "mismatched types"),
                ("#[kit::producer::tcx_ingress]\nfn bad(_: Context<context::TcxIngress>) "
                 "-> Verdict<context::Xdp> { Verdict::from_code(2) }", "mismatched types"),
                ("#[global]\nstatic BAD: u32 = 0;", "cannot be set by the host"),
                ("#[global]\nstatic BAD: Global<bool> = Global::new(false);",
                 "cannot be set by the host"),
                ("#[map]\nstatic BAD: u32 = 0;", "is not a map"),
                ("#[derive(Clone, Copy, Plain)]\n#[repr(C)]\nstruct Bad { a: u32, b: u64 }",
                 "Bad has padding"),
                ("#[map]\nstatic BAD: Ring<bool> = Ring::new(4096);",
                 "cannot cross between the kernel and the host"),
                # Reading a struct value can race, so only integers have get.
                ("#[map]\nstatic BAD: HashMap<u32, Event> = HashMap::new(1);\n"
                 "#[kit::producer::kprobe]\nfn bad() { let _ = BAD.get(&1); }", "`get` exists"),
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

if __name__ == "__main__":
    unittest.main()
