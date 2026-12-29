"""Build the Rust observer and test it as root inside a disposable QEMU guest.

No host BPF, privilege escalation, network interface, writable disk, shared
directory or prebuilt guest image. Supply a static application test and an
optional BPF ELF with --test and --object, or run the bundled suite.
"""

import argparse
import json
import lzma
import os
from pathlib import Path
import platform
import re
import stat
import statistics
import struct
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
KERNEL_CRATE = HERE / "examples/latency/kernel"
NIGHTLY = "nightly-2026-06-17"

# For each machine: the options of QEMU that name its hardware, its console, and
# the number of the system call `getpid`.
MACHINES = {
    "x86_64": ((), "ttyS0", 39),
    "aarch64": (("-machine", "virt,gic-version=max"), "ttyAMA0", 172),
    "riscv64": (("-machine", "virt"), "ttyS0", 172),
    "s390x": ((), "ttysclp0", 20),
    "powerpc64le": ((), "hvc0", 20),
    "loongarch64": (("-machine", "virt"), "ttyS0", 172),
    "arm": (("-machine", "virt"), "ttyAMA0", 20),
    "mips64el": (("-machine", "malta"), "ttyS0", 5038),
    "powerpc": (("-machine", "mac99,via=pmu"), "ttyPZ0", 20),
}

# What QEMU calls a machine, where that differs.
EMULATORS = {"powerpc64le": "ppc64", "powerpc": "ppc"}

# How distributions pack modules, after `.ko`.
SUFFIXES = (".xz", ".zst", "")

# Machines whose programs need a standard library built here, and the names
# that Rust and Zig have for them.
FROM_SOURCE = {
    "riscv64": ("riscv64gc-unknown-linux-musl", "riscv64-linux-musl"),
    "s390x": ("s390x-unknown-linux-musl", "s390x-linux-musl"),
    "powerpc64le": ("powerpc64le-unknown-linux-musl", "powerpc64le-linux-musl"),
    "loongarch64": ("loongarch64-unknown-linux-musl", "loongarch64-linux-musl"),
    "arm": ("armv7-unknown-linux-musleabihf", "arm-linux-musleabihf"),
    "mips64el": ("mips64el-unknown-linux-muslabi64", "mips64el-linux-muslabi64"),
    "powerpc": ("powerpc-unknown-linux-musl", "powerpc-linux-musleabihf"),
}

# The objects with tests of their own, each for a mode of the same name.
TESTS = (
    "functions", "groups", "network", "helpers", "maps", "kernel", "structures", "replace", "timers",
    "objects", "dynptrs", "arenas", "inspect", "token", "jumps", "recent", "netlink", "trials", "signing",
    "offload", "raw", "kfuncs", "resources", "schedulers", "attached", "extensions", "modules", "drivers",
    "latest", "walks", "watches",
)


def binary(command, environment=None):
    """Use Cargo's actual output paths, including configured target dirs."""
    run = subprocess.run(
        [*command, "--message-format=json-render-diagnostics"],
        cwd=ROOT, env={**os.environ, **(environment or {})},
        stdout=subprocess.PIPE, text=True, check=True,
    )
    return {
        message["target"]["name"]: Path(message["executable"])
        for message in map(json.loads, run.stdout.splitlines())
        if message["reason"] == "compiler-artifact" and message["executable"]
    }


def order(machine):
    return "big" if machine in ("s390x", "powerpc") else "little"


def build(test=None, obj=None, *, demo=None, contracts=False, machine="x86_64"):
    examples = ["--example", "guest"]
    tools = []
    features = "loader"
    if test is None:
        features += ",build"
        tools.extend(["--example", "compile"])
        if not demo:
            examples.extend(["--example", "latency"])
        if contracts:
            examples.extend(["--example", "execsnoop"])
    if contracts or demo == "branches":
        examples.extend(["--example", "branches"])
    if contracts or demo == "signing":
        tools.extend(["--example", "sign"])
    if contracts or demo in ("profile", "pmu"):
        # The guest kernel walks user frame pointers for the CPU profile.
        examples.extend(["--config", f'target.{machine}-unknown-linux-musl.rustflags=["-Cforce-frame-pointers=yes"]'])
    cargo = ["cargo", "build", "--release", "--locked", "-p", "rsl-ebpf", "--features", features, "--target"]
    if machine == "x86_64":
        host = binary([*cargo, "x86_64-unknown-linux-musl", *examples, *tools])
    elif machine in FROM_SOURCE:
        # Rust has no static C library for these, or not even its own standard
        # library. Build that one, and take the C library and the linker from
        # Zig, which would strip all symbols where Cargo asks to strip only
        # debug information.
        target, zig = FROM_SOURCE[machine]
        linker = {"CARGO_PROFILE_RELEASE_STRIP": "none",
                  f"CARGO_TARGET_{target.upper().replace('-', '_')}_LINKER": str(HERE / "zig_linker.py"),
                  "RSL_ZIG_TARGET": zig,
                  "RUSTFLAGS": "-Clink-self-contained=no -Ctarget-feature=+crt-static"
                               + (" -Cforce-frame-pointers=yes" if "--config" in examples else "")}
        examples = [part for part in examples if part != "--config" and not part.startswith("target.")]
        # The signer has to run on a machine with the byte order of the guest.
        foreign = order(machine) != "little"
        signer = ["--example", "sign"] if foreign and "sign" in tools else []
        host = binary([cargo[0], f"+{NIGHTLY}", *cargo[1:], target, *examples, *signer,
                       "-Zbuild-std=std,panic_unwind", "-Zbuild-std-features=llvm-libunwind"], linker)
        if tools:
            host = binary([*cargo, "x86_64-unknown-linux-musl", *tools]) | host
    else:
        # The compiler and the signer run here, the rest in the guest. LLD
        # comes with Rust and links for every machine.
        host = binary([*cargo, f"{machine}-unknown-linux-musl", *examples,
                       "--config", f'target.{machine}-unknown-linux-musl.linker="rust-lld"'])
        if tools:
            host |= binary([*cargo, "x86_64-unknown-linux-musl", *tools])
    if test is not None:
        files = {"init": host["guest"], "test": test}
        if obj:
            files["test.o"] = obj
        return files
    # Use the public build helper for the same compiler pipeline as an
    # application's build.rs. Cargo chooses the root of the output tree.
    output = host["compile"].parent / "bpf"
    files = {"init": host["guest"]}
    if contracts or demo == "branches":
        files["branches"] = host["branches"]
    if demo:
        target = {"pmu": "profile", "driver": "packets"}.get(demo, demo)
        programs = [(f"{demo}.o", target)] if demo != "clang" else []
        if demo == "token":
            programs += [("jumps.o", "jumps"), ("modules.o", "modules")]
    else:
        files["latency"] = host["latency"]
        programs = [("latency.o", "rsl-latency-kernel"), ("paired.o", "paired")]
        if contracts:
            files["execsnoop"] = host["execsnoop"]
            programs.append(("execsnoop.o", "execsnoop"))
            programs.append(("arguments.o", "arguments"))
            programs.append(("userspace.o", "userspace"))
            programs.append(("profile.o", "profile"))
            programs.append(("branches.o", "branches"))
            programs.append(("packets.o", "packets"))
            programs.extend((f"{name}.o", name) for name in TESTS)
    for name, target in programs:
        cpu = ["v4"] if target == "jumps" else []
        subprocess.run([host["compile"], KERNEL_CRATE, target, NIGHTLY, order(machine), output, *cpu],
                       cwd=ROOT, stdout=subprocess.DEVNULL, check=True)
        files[name] = output / target
    if contracts:
        missing = uncalled([files[name] for name, _ in programs])
        if missing:
            raise SystemExit(f"no guest program calls these helpers: {', '.join(missing)}")
    signed = {}
    if "signing.o" in files:
        runner = [f"qemu-{EMULATORS.get(machine, machine)}"] if order(machine) != "little" else []
        for name in ("advance", "answer"):
            run = subprocess.run([*runner, host["sign"], files["signing.o"], name], stdout=subprocess.PIPE, check=True)
            signed[name] = run.stdout
    if "resources.o" in files:
        signed["text"] = b"signed\n"
    if signed:
        files.update(sign(signed, output))
    return files


def uncalled(objects):
    """Name the helpers of producer::raw that no program in these objects calls.

    This finds the calls, not whether they ran. The guest prints "not tested"
    for the few that depend on how its kernel was built.
    """
    source = (HERE / "src/producer/raw.rs").read_text(encoding="utf-8")
    names = {int(number): name for number, name in re.findall(r"^    (\d+) => ([\w#]+)\(", source, re.MULTILINE)}
    if not names:
        raise SystemExit("found no helpers in producer::raw")
    for path in objects:
        data = path.read_bytes()
        # The sixth byte of an ELF file tells its order. In the second byte of
        # an instruction, both registers change places with it.
        little = data[5] == 1
        prefix = "<" if little else ">"
        start, = struct.unpack_from(f"{prefix}Q", data, 40)
        count, = struct.unpack_from(f"{prefix}H", data, 60)
        for index in range(count):
            _, kind, flags, _, offset, size = struct.unpack_from(f"{prefix}IIQQQQ", data, start + 64 * index)
            # Look at sections with instructions, SHT_PROGBITS and SHF_EXECINSTR.
            if kind != 1 or not flags & 4:
                continue
            at, end = offset, offset + size
            while at < end:
                code, registers, _, value = struct.unpack_from(f"{prefix}BBhi", data, at)
                # A call whose source register is zero is a call of a helper.
                if code == 0x85 and (registers >> 4 if little else registers & 15) == 0:
                    names.pop(value, None)
                at += 16 if code == 0x18 else 8
    return list(names.values())


def sign(contents, output):
    """Make a key and a certificate, and sign each of the contents."""
    key, certificate = output / "signer.pem", output / "signer.crt"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "3650",
                    "-subj", "/CN=RSL guest test", "-addext", "keyUsage=critical,digitalSignature",
                    "-keyout", key, "-out", certificate], stderr=subprocess.DEVNULL, check=True)
    files = {"signer.der": output / "signer.der"}
    subprocess.run(["openssl", "x509", "-in", certificate, "-outform", "DER",
                    "-out", files["signer.der"]], check=True)
    for name, data in contents.items():
        signature = files[f"{name}.p7s"] = output / f"{name}.p7s"
        content = output / f"{name}.bytes"
        content.write_bytes(data)
        subprocess.run(["openssl", "smime", "-sign", "-binary", "-noattr", "-nocerts", "-md", "sha256",
                        "-in", content, "-signer", certificate, "-inkey", key,
                        "-outform", "DER", "-out", signature], check=True)
    return files


def module(path):
    """Contents of a module of the kernel, unpacked."""
    data = path.read_bytes()
    if path.suffix == ".xz":
        data = lzma.decompress(data)
    elif path.suffix == ".zst":
        data = subprocess.run(["zstd", "-dcq"], input=data, stdout=subprocess.PIPE, check=True).stdout
    return data


def with_needed(paths, modules):
    """These modules, each after the ones that it needs."""
    known = {path.name.split(".")[0].replace("-", "_"): path for path in modules.rglob("*.ko*")}
    ordered = []

    def visit(path):
        if path not in ordered:
            needed = re.search(rb"\0depends=([^\0]*)\0", b"\0" + module(path))
            for name in filter(None, needed[1].decode().split(",") if needed else ()):
                if (other := known.get(name.replace("-", "_"))) is None:
                    raise SystemExit(f"{path.name} needs the module {name}, which is not in {modules}")
                visit(other)
            ordered.append(path)

    for path in paths:
        visit(path)
    return ordered


def archive(files, path):
    """Write a minimal uncompressed newc archive, including the serial console."""
    with path.open("wb") as out:
        def add(name, mode, data=b"", device=(0, 0)):
            encoded = name.encode("ascii") + b"\0"
            values = (out.tell() + 1, mode, 0, 0, 1, 0, len(data), 0, 0,
                      *device, len(encoded), 0)
            out.write(b"070701" + "".join(f"{n:08x}" for n in values).encode("ascii"))
            for part in (encoded, data):
                out.write(part)
                out.write(b"\0" * (-out.tell() % 4))

        for name in ("dev", "proc", "sys", "tmp"):
            add(name, stat.S_IFDIR | 0o755)
        add("dev/console", stat.S_IFCHR | 0o600, device=(5, 1))
        add("dev/null", stat.S_IFCHR | 0o666, device=(1, 3))
        if "driver.o" in files:
            add("dev/net", stat.S_IFDIR | 0o755)
            add("dev/net/tun", stat.S_IFCHR | 0o600, device=(10, 200))
        for name, source in files.items():
            mode = 0o444 if name.endswith((".o", ".ko")) else 0o755
            data = module(source) if name.endswith(".ko") else source.read_bytes()
            add(name, stat.S_IFREG | mode, data)
        add("TRAILER!!!", 0)


def series(lines, prefix, fields):
    """Require exactly eleven pairs of complete, nonnegative samples."""
    samples = []
    for line in lines:
        if not line.startswith(prefix):
            continue
        parts = line.split()
        try:
            sample = {key: int(value) for key, value in (part.split("=") for part in parts)}
        except ValueError as error:
            raise SystemExit("malformed guest benchmark sample") from error
        if sample.keys() != fields or len(parts) != len(fields) or min(sample.values()) < 0:
            raise SystemExit("invalid guest benchmark sample")
        samples.append(sample)
    if len(samples) != 22:
        raise SystemExit("incomplete guest benchmark")
    return samples


def report(lines):
    """Validate the full series before publishing any summary."""
    fields = {"calls", "paired", "submitted", "dropped", "plan_ns", "maps_ns", "hooks_ns",
              "bare_ns", "loop_ns", "p50_ns", "p99_ns", "max_ns"}
    samples = series(lines, "calls=", fields)
    differences = []
    for i in range(len(samples) // 2):
        pair = samples[2 * i:2 * i + 2]
        if i % 2:
            pair.reverse()
        for mode, sample in enumerate(pair):
            if (not sample["p50_ns"] <= sample["p99_ns"] <= sample["max_ns"]
                    or sample["paired"] != mode or sample["dropped"] or sample["calls"] != 50000
                    or sample["submitted"] != (2 - mode) * 50000):
                raise SystemExit("out-of-order or incomplete guest benchmark pair")
        differences.append((pair[1]["loop_ns"] - pair[0]["loop_ns"]) / 50000)
    for paired in (0, 1):
        print("kernel pairing" if paired else "userspace pairing")
        summarize([sample for sample in samples if sample["paired"] == paired])
    print(f"paired loop difference (kernel - userspace) median={statistics.median(differences):.2f} "
          f"min={min(differences):.2f} max={max(differences):.2f} ns/call")


def summarize(samples):
    for field in ("plan_ns", "maps_ns", "hooks_ns", "bare_ns", "loop_ns", "p50_ns", "p99_ns"):
        per_call = field in ("bare_ns", "loop_ns")
        values = [s[field] / s["calls"] if per_call else s[field] for s in samples]
        unit = "ns/call" if per_call else "ns"
        print(f"{field} median={statistics.median(values):.2f} min={min(values):.2f} "
              f"max={max(values):.2f} {unit}")


def paired_costs(lines, unit, count, mode, result, totals):
    """Validate both halves and subtract in execution pairs before summarizing."""
    samples = series(lines, f"{unit}=", {unit, mode, result, "loop_ns"})
    baseline, observed, difference = [], [], []
    for i in range(11):
        pair = samples[2 * i:2 * i + 2]
        if i % 2:
            pair.reverse()
        for enabled, sample in enumerate(pair):
            if (sample[unit] != count or sample[mode] != enabled
                    or sample[result] != totals[enabled] or not sample["loop_ns"]):
                raise SystemExit(f"invalid benchmark pair for {unit}")
        base, active = (row["loop_ns"] / count for row in pair)
        baseline.append(base)
        observed.append(active)
        difference.append(active - base)
    return baseline, observed, difference


def packet_report(lines):
    """Check both workloads completely before emitting any summary."""
    counters = paired_costs(lines, "reads", 2048, "packed", "total", (3, 3))
    packets = paired_costs(lines, "packets", 10000, "attached", "each", (0, 10128))
    for unit, names, values in [
        ("total", ("two get calls", "counter", "counter difference"), counters),
        ("datagram", ("baseline", "attached", "paired difference"), packets),
    ]:
        for name, times in zip(names, values, strict=True):
            print(f"{name} median={statistics.median(times):.2f} min={min(times):.2f} "
                  f"max={max(times):.2f} ns/{unit}")


def cards(modules):
    """Network cards on a wire of their own, which reaches no host.

    There is one for each driver among the modules, or none where a driver is
    missing that the test cannot do without.

    QEMU's Intel cards pick frames for one receiver, too, by the hash of the
    multicast groups that they joined, which covers the last two bytes. The
    addresses here share none with a usual group, such as 33:33:00:00:00:02,
    which a card joins when the guest forwards IPv6.
    """
    devices = {"igb": "igb", "vmxnet3": "vmxnet3",
               "virtio_net": "virtio-net-pci,iommu_platform=on,disable-legacy=on", "e1000e": "e1000e"}
    found = {Path(module).name.split(".")[0] for module in modules}
    if devices.keys() - found - {"vmxnet3"}:
        return []
    args = []
    for index, device in enumerate(device for driver, device in devices.items() if driver in found):
        args += ["-netdev", f"hubport,id=port{index},hubid=0",
                 "-device", f"{device},netdev=port{index},romfile=,mac=02:00:00:00:01:5{index}"]
    return args


def firmware(machine):
    """UEFI firmware for a machine, which QEMU's packages describe in JSON."""
    for description in sorted(Path("/usr/share/qemu/firmware").glob("*.json")):
        found = json.loads(description.read_text())
        if (any(target["architecture"] == machine for target in found["targets"])
                and "executable" in found["mapping"]):
            return found["mapping"]["executable"]["filename"]
    raise SystemExit(f"install QEMU's UEFI firmware for {machine}")


def bootable(kernel, folder):
    """Unpack a kernel that only firmware could start.

    Fedora's kernels for some processors are programs for UEFI with the real
    image inside. They start with `MZ`, `zimg`, the place and size of the image,
    and how it is packed. QEMU unpacks this itself for arm64 but not for riscv64.
    """
    data = kernel.read_bytes()
    if data[:2] != b"MZ" or data[4:8] != b"zimg" or not data[24:].startswith(b"zstd\0"):
        return kernel
    start, size = struct.unpack_from("<II", data, 8)
    image = Path(folder) / "Image"
    with image.open("wb") as output:
        subprocess.run(["zstd", "-dcq"], input=data[start:start + size], stdout=output, check=True)
    return image


def kernel_version(kernel):
    """Best-effort (major, minor) tuple parsed from a kernel image path."""
    match = re.search(r"(\d+)\.(\d+)", str(kernel))
    return (int(match.group(1)), int(match.group(2))) if match else None


def skip_allowed(line, machine, kernel, modules=()):
    """Whether a guest `not tested ...` line is expected on this machine/kernel."""
    loaded = {Path(module).name.split(".")[0].replace("-", "_") for module in modules}
    version = kernel_version(kernel)
    if line.startswith("not tested without "):
        rest = line.removeprefix("not tested without ")
        subject = rest.split(":", 1)[0].strip()
        if subject.startswith("CONFIG_"):
            return True
        if subject == "64-bit atomics in this process":
            return machine in ("arm", "powerpc")
        if subject in ("joint trampolines", "native code"):
            return machine != "x86_64"
        if subject == "the cards":
            return not {"igb", "virtio_net", "e1000e"}.issubset(loaded)
        if subject == "vmxnet3":
            return "vmxnet3" not in loaded
        return subject.replace("-", "_") not in loaded
    if line.startswith("not tested with 32 bits:"):
        return machine in ("arm", "powerpc")
    if line.startswith(("not tested with one CPU:", "not tested with one processor:")):
        return machine in ("mips64el", "powerpc")
    if line.startswith("not tested before Linux 7.4:"):
        return version is None or version < (7, 4)
    if line == "not tested on this machine: branch records":
        return machine != "powerpc64le"
    if line == "not tested on this machine: branch_snapshot":
        return True
    if line.startswith("not tested on this machine: watching "):
        return machine in ("loongarch64", "powerpc")
    if line == "not tested on this kernel: crash_kexec":
        return True
    if line.startswith("not tested on this kernel:"):
        return version is None or version < (7, 4)
    if line.startswith(("not tested on this processor:", "not tested, as Linux is wrong here:")):
        return machine != "x86_64"
    return False


def check_skips(lines, machine, kernel, modules=()):
    """Fail if the guest skipped anything unexpected for this machine and kernel."""
    unexpected = [
        line for line in lines
        if line.startswith("not tested") and not skip_allowed(line, machine, kernel, modules)
    ]
    if unexpected:
        joined = "; ".join(unexpected)
        raise SystemExit(f"unexpected guest skips on {kernel} ({machine}): {joined}")


def boot(kernel, ramdisk, accel, timeout, reporter, machine="x86_64", devices=(), image=None,
         parameters=(), modules=()):
    hardware, console, _ = MACHINES[machine]
    cpu = "host" if accel == "kvm" else "max"
    if machine == "riscv64":
        # With tagged addresses, Linux 7.3 crashes where a work queue's program
        # reads user memory: it asks a thread without any for the size of a tag.
        cpu += ",smnpm=off,ssnpm=off"
    if machine == "loongarch64":
        # Without UEFI, Linux finds only a part of the memory here and cannot
        # turn the machine off.
        hardware = (*hardware, "-bios", firmware(machine))
    if machine == "powerpc64le":
        # QEMU has no `max` for this machine.
        cpu = "power10"
    if machine == "mips64el":
        cpu = "5KEf"
    if machine == "powerpc":
        cpu = "7447a"
    if machine == "arm":
        # Linux does not know the debug registers of `max`, and so would have
        # no watchpoints.
        cpu = "cortex-a15"
    cmdline = f"console={console} quiet panic=-1 rdinit=/init RSL_EBPF_GUEST=1"
    cmdline = " ".join([cmdline, *parameters])
    if machine in ("powerpc64le", "arm", "mips64el", "powerpc"):
        # Without a check of its memory, Linux 7.3 has no storage for threads,
        # sockets and files here: its allocator wants to exchange two words.
        cmdline += " slab_debug=F"
    if reporter:
        cmdline += " RSL_EBPF_BENCH=1"
    memory = "2G" if machine in ("powerpc64le", "loongarch64") else "768M"
    system = EMULATORS.get(machine, machine)
    args = [
        f"qemu-system-{system}", *hardware, "-nodefaults", "-no-user-config", "-no-reboot",
        "-accel", accel, "-cpu", cpu, "-smp", "1" if machine in ("mips64el", "powerpc") else "2", "-m", memory,
        *(devices or ("-nic", "none")), "-display", "none", "-serial", "stdio", "-monitor", "none",
        "-kernel", image or kernel, "-initrd", ramdisk,
        "-append", cmdline,
    ]
    start = time.monotonic()
    try:
        result = subprocess.run(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=timeout)
    except subprocess.TimeoutExpired as error:
        print((error.stdout or b"").decode(errors="replace"), flush=True)
        raise SystemExit(f"guest exceeded {timeout}s") from error
    output = result.stdout.decode(errors="replace")
    print(output, end="", flush=True)
    lines = output.splitlines()
    if (result.returncode or lines.count("RSL_EBPF_PASS") != 1
            or any(line.startswith("RSL_EBPF_FAIL") for line in lines)):
        raise SystemExit(f"guest failed on {kernel}")
    check_skips(lines, machine, kernel, modules)
    if reporter:
        reporter(lines)
    print(f"{kernel} passed under {accel} in {time.monotonic() - start:.2f}s", flush=True)


def optional_modules(args):
    """Modules of the guest's kernel that some checks need and skip without."""
    if args.test or args.observer_only or args.bench or args.packet_bench or args.check:
        return []
    if args.demo not in (None, *TESTS):
        return []
    modules = args.modules
    names = ("drivers/media/rc/rc-loopback", "drivers/net/veth", "net/ipv4/netfilter/nf_defrag_ipv4",
             "net/ipv6/netfilter/nf_defrag_ipv6", "net/netfilter/nf_conntrack",
             "net/netfilter/nf_tables", "net/netfilter/nft_ct", "drivers/hid/uhid",
             "drivers/infiniband/core/ib_core", "drivers/dibs/dibs", "drivers/s390/cio/ccwgroup", "arch/s390/net/pnet", "net/smc/smc",
             "net/sched/sch_ingress", "net/sched/cls_bpf", "net/sched/cls_matchall", "net/sched/act_bpf",
             "net/psample/psample", "net/ipv4/esp4", "drivers/block/loop",
             "net/netfilter/nf_nat", "net/netfilter/nf_flow_table", "net/ipv4/tunnel4", "net/ipv6/tunnel6",
             "net/ipv6/xfrm6_tunnel", "net/xfrm/xfrm_interface", "net/xfrm/xfrm_user",
             "crypto/crypto_null", "crypto/authenc", "net/ipv4/ip_tunnel", "net/ipv4/udp_tunnel",
             "net/ipv6/ip6_udp_tunnel", "net/ipv4/fou", "net/ipv4/tcp_bbr", "net/ipv4/tcp_dctcp",
             "net/netfilter/nft_flow_offload", "net/netfilter/nf_flow_table_inet")
    # Drivers of the cards that only this test and the full suite have.
    drivers = ("net/core/failover", "drivers/net/net_failover", "drivers/net/virtio_net",
               "drivers/ptp/ptp", "drivers/dca/dca", "drivers/i2c/algos/i2c-algo-bit",
               "drivers/net/ethernet/intel/igb/igb", "drivers/net/ethernet/intel/e1000e/e1000e",
               "drivers/net/vmxnet3/vmxnet3")
    if args.demo in (None, "drivers"):
        names += drivers
    # Fedora has these two in its package kernel-modules-internal.
    internal = ("drivers/ptp/ptp_mock", "drivers/net/netdevsim/netdevsim")
    places = [(folder, name) for name in names + internal for folder in ("kernel", "internal")]
    paths = [modules / folder / f"{name}.ko{suffix}" for folder, name in places for suffix in SUFFIXES]
    return with_needed([path for path in paths if path.is_file()], modules)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--check", action="store_true", help="format and lint the BPF target without linking or booting")
    modes.add_argument("--hooks", dest="demo", action="store_const", const="hooks",
                       help="try seven Rust tracing programs on one getpid workload")
    modes.add_argument("--userspace", dest="demo", action="store_const", const="userspace",
                       help="observe a guest function and both of its USDT sites")
    modes.add_argument("--profile", dest="demo", action="store_const", const="profile",
                       help="sample a CPU workload and decode both stack map formats")
    modes.add_argument("--pmu", dest="demo", action="store_const", const="pmu",
                       help="sample cycles and retired instructions with the guest's hardware PMU")
    modes.add_argument("--branches", dest="demo", action="store_const", const="branches",
                       help="read the branches that the processor recorded before an event")
    modes.add_argument("--packets", dest="demo", action="store_const", const="packets",
                       help="exercise six pass-through hooks using guest-only loopback traffic")
    modes.add_argument("--xdp-driver", dest="demo", action="store_const", const="driver",
                       help="exercise native XDP on an isolated guest TAP device")
    modes.add_argument("--functions", dest="demo", action="store_const", const="functions",
                       help="observe and change functions, security decisions and kernel objects")
    modes.add_argument("--groups", dest="demo", action="store_const", const="groups",
                       help="let a cgroup decide about the calls of its members")
    modes.add_argument("--network", dest="demo", action="store_const", const="network",
                       help="decide about packets and sockets on guest-only interfaces")
    modes.add_argument("--helpers", dest="demo", action="store_const", const="helpers",
                       help="call every safe helper function once and check its effect")
    modes.add_argument("--maps", dest="demo", action="store_const", const="maps",
                       help="use every kind of map from a program and from the host")
    modes.add_argument("--kernel-api", dest="demo", action="store_const", const="kernel",
                       help="call functions of the kernel and of a module, and read kernel structures by name")
    modes.add_argument("--struct-ops", dest="demo", action="store_const", const="structures",
                       help="control congestion, schedule CPUs and extend other parts of the kernel")
    modes.add_argument("--replace", dest="demo", action="store_const", const="replace",
                       help="replace functions of loaded programs with other programs (needs clang)")
    modes.add_argument("--timers", dest="demo", action="store_const", const="timers",
                       help="run code later with timers and queued work, and guard values with locks")
    modes.add_argument("--objects", dest="demo", action="store_const", const="objects",
                       help="allocate objects and keep them in lists, trees and pointers")
    modes.add_argument("--dynptrs", dest="demo", action="store_const", const="dynptrs",
                       help="view packets, events and files whose sizes are known only when a program runs")
    modes.add_argument("--arenas", dest="demo", action="store_const", const="arenas",
                       help="build lists in memory that programs and the host share")
    modes.add_argument("--inspect", dest="demo", action="store_const", const="inspect",
                       help="find what is loaded, see where it runs and read what it wrote")
    modes.add_argument("--tokens", dest="demo", action="store_const", const="token",
                       help="load programs in a user namespace with the permission of the host")
    modes.add_argument("--jumps", dest="demo", action="store_const", const="jumps",
                       help="use jump tables and the other newest instructions")
    modes.add_argument("--clang", dest="demo", action="store_const", const="clang",
                       help="run an object that Clang made from C, with an arena and jump tables")
    parser.add_argument("--gcc", metavar="COMMAND",
                        help="compile the C fixtures with GCC for BPF, except for the one with an arena")
    parser.add_argument("--bpf-keyring", action="store_true",
                        help="with --signing on Linux 7.4: trust the keys of the keyring `.bpf` in place of others")
    parser.add_argument("--module", type=Path, action="append",
                        help="trusted .ko, .ko.xz or .ko.zst file of the guest kernel to load first, repeat in order. "
                             "The default kernel brings the ones that the checks use, except for --xdp-driver")
    modes.add_argument("--recent", dest="demo", action="store_const", const="recent",
                       help="test rings that programs overwrite")
    modes.add_argument("--netlink", dest="demo", action="store_const", const="netlink",
                       help="attach programs to classic traffic control and to routes")
    modes.add_argument("--signing", dest="demo", action="store_const", const="signing",
                       help="load programs with a signature and keep maps for one program")
    modes.add_argument("--offload", dest="demo", action="store_const", const="offload",
                       help="run programs in a simulated network card, which needs the module netdevsim")
    modes.add_argument("--raw", dest="demo", action="store_const", const="raw",
                       help="call the helper functions that have no safe version")
    modes.add_argument("--kfuncs", dest="demo", action="store_const", const="kfuncs",
                       help="call functions of the kernel through declarations")
    modes.add_argument("--resources", dest="demo", action="store_const", const="resources",
                       help="call the kernel's functions for memory, cgroups, sockets and keys")
    modes.add_argument("--schedulers", dest="demo", action="store_const", const="schedulers",
                       help="schedule tasks with the kernel's functions for schedulers")
    modes.add_argument("--attached", dest="demo", action="store_const", const="attached",
                       help="call the kernel's functions that belong to certain hooks")
    modes.add_argument("--extensions", dest="demo", action="store_const", const="extensions",
                       help="call the kernel's functions for packet queues, TCP, io_uring and input devices")
    modes.add_argument("--module-functions", dest="demo", action="store_const", const="modules",
                       help="call the functions of seven kernel modules, for connections, tunnels and TCP")
    modes.add_argument("--test-runs", dest="demo", action="store_const", const="trials",
                       help="run programs repeatedly, on one CPU, with contexts and on live frames")
    modes.add_argument("--test", type=Path, help="run a trusted, static x86-64 Linux test in the guest")
    modes.add_argument("--bench", action="store_true", help="measure 11 paired runs of 50000 calls in one guest")
    modes.add_argument("--packet-bench", action="store_true",
                       help="measure per-CPU reads and 11 pairs of 10000 loopback datagrams with and without observers")
    modes.add_argument("--drivers", dest="demo", action="store_const", const="drivers",
                       help="run programs in the drivers of the network cards that QEMU emulates")
    modes.add_argument("--latest", dest="demo", action="store_const", const="latest",
                       help="use what Linux 7.4 added, on a kernel that has it")
    modes.add_argument("--walks", dest="demo", action="store_const", const="walks",
                       help="list every kind of kernel object, also with few permissions, and cross into another network")
    modes.add_argument("--watches", dest="demo", action="store_const", const="watches",
                       help="run a program when an address is read, written, executed or missing in memory")
    parser.add_argument("--object", type=Path, help="pass this ELF as the test's sole argument /test.o")
    parser.add_argument("--kernel", type=Path, action="append", help="repeat to test more kernels")
    parser.add_argument("--modules", type=Path, metavar="DIR",
                        help="test the kernel in this folder with its modules, instead of the one that runs")
    parser.add_argument("--machine", choices=sorted(MACHINES), default="x86_64",
                        help="processor of the guest, emulated unless it is x86_64. Needs --modules or --kernel")
    parser.add_argument("--accel", choices=("kvm", "tcg"), help="default: kvm where that works, else tcg")
    parser.add_argument("--timeout", type=int, default=90, help="deadline per boot in seconds")
    parser.add_argument("--build-only", action="store_true", help="print paths without starting QEMU")
    modes.add_argument("--observer-only", action="store_true", help="run just the Rust application, no Clang required")
    args = parser.parse_args()
    if args.object and not args.test:
        parser.error("--object requires --test")
    if args.bpf_keyring and args.demo != "signing":
        parser.error("--bpf-keyring requires --signing")
    if args.machine != "x86_64":
        if not (args.modules or args.kernel):
            parser.error("--machine needs a kernel for it, with --modules or --kernel")
        if args.accel == "kvm":
            parser.error("--accel kvm runs only x86_64 guests here")
        args.accel = "tcg"
    args.accel = args.accel or ("kvm" if os.access("/dev/kvm", os.R_OK | os.W_OK) else "tcg")
    if args.modules and args.kernel:
        parser.error("--modules already names the kernel")
    args.modules = args.modules or Path("/usr/lib/modules") / platform.release()
    if args.module is None:
        args.module = [] if args.kernel else optional_modules(args)
    if args.module and len(args.kernel or []) > 1:
        parser.error("--module requires a single guest kernel")
    if not all(module.name.endswith(tuple(f".ko{suffix}" for suffix in SUFFIXES)) for module in args.module):
        parser.error("supply a matching .ko, .ko.xz or .ko.zst file for --module")
    if args.timeout <= 0:
        parser.error("--timeout must be positive")
    for source in (args.test, args.object, *args.module):
        if source and not source.is_file():
            parser.error(f"missing guest input {source}")
    if args.check:
        subprocess.run(["cargo", "fmt", "--check"], cwd=KERNEL_CRATE, check=True)
        subprocess.run(["cargo", f"+{NIGHTLY}", "clippy", "--locked", "--release",
                        "-Z", "build-std=core", "--target", "bpfel-unknown-none", "--",
                        "-D", "warnings"], cwd=KERNEL_CRATE, check=True)
        return
    reporter = report if args.bench else None
    if args.packet_bench:
        args.demo = "packets"
        reporter = packet_report
    contracts = not (args.test or args.observer_only or args.bench or args.demo)
    files = build(args.test, args.object, demo=args.demo, contracts=contracts, machine=args.machine)
    for index, module in enumerate(args.module):
        files[f"module{index}.ko"] = module
    for name, source in files.items():
        print(f"{name} = {source}", flush=True)
    if args.build_only:
        return
    kernels = args.kernel or [args.modules / "vmlinuz"]
    with tempfile.TemporaryDirectory(prefix="rsl-ebpf-") as tmp:
        if contracts or args.demo in ("replace", "clang"):
            native, foreign = ("bpfeb", "bpfel") if order(args.machine) == "big" else ("bpfel", "bpfeb")
            units = [(native, "contracts", "native.o"),
                     (foreign, "contracts", "foreign.o"),
                     (native, "core", "core.o")]
            arenas = [(native, "clang", "clang.o", "-mcpu=v4"),
                      (native, "clang", "placed.o", "-mcpu=v4", "-DPLACE=0x1000000000")]
            chosen = {"replace": units[:1], "clang": arenas}.get(args.demo, units + arenas)
            for target, unit, name, *options in chosen:
                source = HERE / f"examples/guest/{unit}.bpf.c"
                files[name] = Path(tmp) / name
                compiler = ["clang", "-target", target]
                if args.gcc and unit != "clang":
                    endian = "big" if target == "bpfeb" else "little"
                    compiler = [args.gcc, f"-m{endian}-endian", "-gbtf", "-mco-re"]
                subprocess.run([*compiler, "-O2", "-g", "-Wall", "-Werror",
                                f"-DGETPID={MACHINES[args.machine][2]}", *options,
                                "-c", source, "-o", files[name]], check=True)
        ramdisk = Path(tmp) / "initramfs"
        archive(files, ramdisk)
        for kernel in kernels:
            if not kernel.is_file():
                parser.error(f"provide --kernel PATH, missing {kernel}")
            boot(kernel, ramdisk, args.accel, args.timeout, reporter, args.machine,
                 cards(args.module) if "drivers.o" in files else (),
                 bootable(kernel, tmp) if args.machine == "riscv64" else None,
                 ("bpf.keyring_unsealed=1",) if args.bpf_keyring else (),
                 args.module)


if __name__ == "__main__":
    main()
