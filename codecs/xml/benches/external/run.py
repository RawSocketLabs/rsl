"""Compare the XML crate with generated gSOAP C++ bindings and .NET 10 on Linux."""

import argparse
import csv
import datetime
import hashlib
import json
import os
import platform
import shlex
import shutil
import signal
import subprocess
import tempfile
from pathlib import Path
from statistics import median

import conformance
from fixtures import cases, probes, shapes
from timings import Sample, quarter_medians, read_samples, read_warmups, summarize

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]

# Each row describes one kind of work. Never compare a count with an owned
# model or a tree, even if all three traversed the same input bytes.
ADAPTERS = {
    "report-read": ("rsl", "rsl-deny", "gsoap", "dotnet", "go", "jaxb"),
    "report-write": ("rsl", "gsoap", "dotnet", "go", "jaxb"),
    "soap-read": ("rsl", "rsl-deny", "gsoap", "dotnet", "go", "jaxb"),
    "soap-write": ("rsl", "gsoap", "dotnet"),
    "ids": ("rsl", "dotnet", "go", "stax", "expat", "libxml2-reader", "libxml2-sax"),
    "tree": ("rsl", "pugixml", "libxml2-dom"),
}


def output(*cmd):
    return subprocess.check_output(cmd, cwd=ROOT, text=True).strip()


def build(work):
    messages = output("cargo", "build", "--locked", "--offline", "--profile", "bench",
                      "-p", "xml", "--features", "std", "--bench", "cross_library",
                      "--message-format=json-render-diagnostics")
    rust = next(m["executable"] for line in messages.splitlines()
                if (m := json.loads(line)).get("executable")
                and m["target"]["name"] == "cross_library")

    imports = os.environ.get("GSOAP_IMPORT", "/usr/share/gsoap/import")
    subprocess.run(["soapcpp2", "-2", "-L", "-x", "-w", "-c++17", "-I" + imports,
                    HERE / "model.h"], cwd=work, check=True)
    flags = shlex.split(output("pkg-config", "--cflags", "--libs", "gsoap++"))
    subprocess.run(["g++", "-std=c++23", "-O3", "-Wall", "-Wextra", "-I.",
                    HERE / "gsoap.cpp", "soapC.cpp", *flags, "-o", "gsoap"],
                   cwd=work, check=True)

    # Keep the single-operation WSDL client separate from the bulk XML bindings.
    client = work / "wsdl"
    client.mkdir()
    source = HERE / "wsdl"
    subprocess.run(["wsdl2h", "-c++17", "-L", "-x", "-t", source / "typemap.dat",
                    "-o", "inventory.h", source / "inventory.wsdl"], cwd=client, check=True)
    # wsdl2h already imports soap12.h for this binding.
    subprocess.run(["soapcpp2", "-L", "-C", "-x", "-w", "-c++17", "-I" + imports,
                    "inventory.h"], cwd=client, check=True)
    subprocess.run(["g++", "-std=c++17", "-O2", "-I.", source / "client.cpp", "soapC.cpp",
                    "soapClient.cpp", *flags, "-o", "client"], cwd=client, check=True)

    for name in ("ExternalXml.csproj", "Program.cs"):
        shutil.copy(HERE / name, work)
    subprocess.run(["dotnet", "build", "-c", "Release", "--nologo", "--disable-build-servers"],
                   cwd=work, check=True)
    return {"rsl": [rust, "--external"], "rsl-deny": [rust, "--external", "deny"],
            "gsoap": [work / "gsoap"],
            "dotnet": ["dotnet", work / "bin/Release/net10.0/ExternalXml.dll"]}


def build_peers(work, info):
    source = HERE / "peers"
    packages = ["libxml-2.0", "expat", "pugixml"]
    flags = shlex.split(output("pkg-config", "--cflags", "--libs", *packages))
    subprocess.run(["g++", "-std=c++20", "-O3", "-Wall", "-Wextra", source / "native.cpp",
                    *flags, "-o", "native"], check=True, cwd=work)
    peers = {name: [work / "native", name] for name in
             ("expat", "libxml2-reader", "libxml2-sax", "pugixml", "libxml2-dom")}
    os.environ.update(GOMAXPROCS="1", GOTOOLCHAIN="local", GOPROXY="off")
    subprocess.run(["go", "build", "-o", "go-xml", source / "binding.go"], check=True, cwd=work)
    peers["go"] = [work / "go-xml"]
    jars = []
    for line in (source / "jars.sha256").read_text().splitlines():
        digest, name = line.split()
        jar = Path(os.environ["JAXB_DIR"]).resolve() / name
        if hashlib.sha256(jar.read_bytes()).hexdigest() != digest:
            raise ValueError(f"unexpected content for {jar}")
        jars.append(str(jar))
    classpath = os.pathsep.join([str(work), *jars])
    subprocess.run(["java", "-m", "jdk.compiler/com.sun.tools.javac.Main", "-cp", classpath,
                    "-d", work, source / "Binding.java"], cwd=work, check=True)
    java = ["java", "-XX:ActiveProcessorCount=1", "-Xbatch", "-XX:+UseSerialGC",
            "-Xms256m", "-Xmx512m", "-cp", classpath, "Binding"]
    peers.update(jaxb=java, stax=java)
    info.update({pkg: output("pkg-config", "--modversion", pkg) for pkg in packages})
    info.update(go=output("go", "version"), java=output("java", "--version"), jaxb="4.0.6")
    return peers


def peers(workers, case):
    return [name for name in ADAPTERS[case.name] if name in workers]


def select_adapters(workers, workloads, requested):
    """Keep preflight independent of which comparable operations get timed."""
    if not requested:
        return workers, workloads
    selected = {name: cmd for name, cmd in workers.items() if name in requested}
    available = {name for case in workloads for name in peers(selected, case)}
    missing = set(requested) - available
    if missing:
        raise ValueError(f"no matching workload for {sorted(missing)}. Check --extended, --rows and --shapes")
    return selected, [case for case in workloads if peers(selected, case)]


def check_schema(worker, directory, exchange, base):
    """Contrast typed binding with the WSDL's single Device sequence, outside timing."""
    documents = {name: wire for name, wire, _ in probes(base)}
    documents.update(exchange)
    valid = [*exchange, "prefix", "default", "numeric-boolean", "character-reference",
             "mixed-cdata", "entity-id", "whitespace-bool", "must-understand"]
    invalid = ["out-of-order", "foreign-same-name", "qualified-id", "missing-id", "missing-model",
               "nil-required", "nonzero-boolean", "overflow", "duplicate-scalar", "unknown-field"]
    command = [*worker, "check-device", HERE / "wsdl/inventory.wsdl"]
    with (directory / "payloads.csv").open("w", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(["document", "dotnet_device_xsd"])
        # The published XSD 1.0 and 1.1 descriptions differ on a leading plus.
        for name in [*valid, *invalid, "plus-uint"]:
            result = subprocess.run(command, input=documents[name], timeout=10)
            accepted = result.returncode == 0
            if result.returncode not in (0, 3):
                result.check_returncode()
            writer.writerow([name, "accepted" if accepted else "rejected"])
            if (name in valid and not accepted) or (name in invalid and accepted):
                raise ValueError(f"unexpected Device schema result for {name}")


def preflight(workers, workloads, directory, client):
    for case in workloads:
        for name in peers(workers, case):
            semantic = case.name == "soap-read" and name in ("go", "jaxb")
            status = case.run(workers[name], expanded_names=semantic)
            if status != "match":
                raise ValueError(f"{name} {case.label} rows={case.rows}: {status}")
    base = next(c for c in workloads if c.name == "soap-read" and c.rows == 1)
    # Missing attributes must not accidentally match a default zero in the binding.
    base = base._replace(wire=base.wire.replace(b'id="0"', b'id="37"'),
                         expected=base.expected.replace(b'id="0"', b'id="37"'))
    request = subprocess.check_output([client, "request"], timeout=10)
    exchange = {"gsoap-request": request}
    for name in ("rsl-deny", "dotnet"):
        reply = subprocess.check_output(base._replace(wire=request).argv(workers[name]),
                                        input=request, timeout=10)
        subprocess.run([client, "response"], input=reply, check=True, timeout=10)
        exchange[f"{name}-reply"] = reply
    check_schema(workers["dotnet"], directory, exchange, base)
    with (directory / "probes.csv").open("w", newline="") as f:
        writer = csv.writer(f)
        primary = ("rsl", "rsl-deny", "gsoap", "dotnet")
        writer.writerow(["probe", *primary])
        for probe, wire, required in probes(base):
            if wire == base.wire:
                raise ValueError(f"ineffective probe {probe}")
            case = base._replace(wire=wire)
            if probe == "fault":
                subprocess.run([client, "fault"], input=wire, check=True, timeout=10)
            results = {name: case.run(workers[name]) for name in primary}
            writer.writerow([probe, *results.values()])
            if any(results[key] != value for key, value in required.items()):
                raise ValueError(f"probe {probe} expected {required}: {results}")


def siblings(cpu):
    """Other logical CPUs sharing this core, when Linux exposes the topology."""
    path = Path(f"/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings")
    if not path.exists():
        return []
    mask = int(path.read_text().replace(",", ""), 16)
    return [i for i in range(mask.bit_length()) if i != cpu and mask & (1 << i)]


def sibling_ticks(cpus):
    """Sample busy and total ticks around a process, never inside a timed call."""
    if not cpus:
        return None
    wanted = {f"cpu{n}" for n in cpus}
    busy = total = 0
    for line in Path("/proc/stat").read_text().splitlines():
        if not line.startswith("cpu"):
            continue
        name, *fields = line.split()
        if name in wanted:
            # Guest times are already included in user and nice. Exclude idle and iowait.
            ticks = list(map(int, fields[:8]))
            total += sum(ticks)
            busy += sum(ticks) - ticks[3] - ticks[4]
            wanted.remove(name)
    return None if wanted else (busy, total)


def metadata(cpu, rounds):
    policy = Path(f"/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_governor")
    return {
        "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "commit": output("git", "rev-parse", "HEAD"),
        "dirty": bool(output("git", "status", "--porcelain")),
        "system": platform.platform(),
        "cpu": cpu,
        "siblings": siblings(cpu),
        "model": next((v.split(":", 1)[1].strip() for v in Path("/proc/cpuinfo").read_text()
                       .splitlines() if v.startswith("model name")), None),
        "governor": policy.read_text().strip() if policy.exists() else None,
        "rust": output("rustc", "--version"),
        "gsoap": output("pkg-config", "--modversion", "gsoap++"),
        "compiler": output("g++", "--version").splitlines()[0],
        "dotnet_sdk": output("dotnet", "--version"),
        "runtimes": [line.partition(" [")[0] for line in output("dotnet", "--list-runtimes").splitlines()],
        "rounds": rounds,
        "dotnet_tiered_compilation": os.environ["DOTNET_TieredCompilation"] == "1",
        "dotnet_processor_count": 1,
    }


def iterations(rows, warmups, samples):
    """Observe rare slow calls even on documents that take less than a microsecond."""
    # Shorter runs measured initial JIT compilation and managed heap growth.
    # Use identical warmup work across stacks, about 1.5M rows on the larger cases.
    defaults = {1: (30_000, 10_000), 1024: (1500, 1000), 12000: (125, 200), 20000: (75, 200)}
    warm, count = defaults[rows]
    return warmups or warm, samples or count


def terminate(signum, _frame):
    """Unwind the active worker and temporary directory on a termination request."""
    raise SystemExit(128 + signum)


def timed_command(cmd, wire, usage, timeout):
    """Stop GNU time and its worker together if the benchmark gets stuck."""
    argv = ["/usr/bin/time", "-o", usage, "-f", "%M %c %w %F %R", *cmd]
    with subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          start_new_session=True) as proc:
        try:
            data, _ = proc.communicate(wire, timeout=timeout)
        except (subprocess.TimeoutExpired, KeyboardInterrupt, SystemExit):
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.communicate()
            raise
        if proc.returncode:
            raise subprocess.CalledProcessError(proc.returncode, argv)
        return data


def measure(workers, workloads, args, work, sibling_cpus):
    # One fresh process per adapter, size, operation and round. The RSS high
    # water mark includes the runtime and warmup, but no other workload.
    totals = {}
    rss = {}
    usage = work / "usage"
    with ((args.out / "samples.csv").open("w", newline="") as raw,
          (args.out / "processes.csv").open("w", newline="") as processes):
        sample_csv = csv.writer(raw)
        process_csv = csv.writer(processes)
        keys = ["workload", "rows", "adapter"]
        sample_csv.writerow([*keys, "round", "sample", *Sample._fields])
        process_csv.writerow([*keys, "round", "warmups", "samples", "median_ns", "max_ns",
                              "peak_kib", "involuntary_switches", "voluntary_switches",
                              "major_faults", "minor_faults", "sibling_busy_ticks", "sibling_total_ticks",
                              "first_quarter_median_ns", "last_quarter_median_ns"])
        for index in range(args.rounds):
            for case in workloads:
                requested, count = iterations(case.rows, args.warmups, args.samples)
                names = peers(workers, case)
                offset = index % len(names)
                for name in names[offset:] + names[:offset]:
                    key = case.label, case.rows, name
                    cmd = case.argv(workers[name], requested, count)
                    time_floor = args.dotnet_warmup_ms if name == "dotnet" else 0
                    if time_floor:
                        cmd.append(str(time_floor))
                    before = sibling_ticks(sibling_cpus)
                    timeout = max(300, (requested + count) * case.rows // 10_000)
                    data = timed_command(cmd, case.wire, usage, timeout)
                    after = sibling_ticks(sibling_cpus)
                    ticks = (None, None)
                    if before and after and after[0] >= before[0] and after[1] > before[1]:
                        ticks = (after[0] - before[0], after[1] - before[1])
                    warmups = requested
                    if time_floor:
                        warmups, data = read_warmups(data, requested)
                    samples = read_samples(data, count, name == "dotnet")
                    stats = list(map(int, usage.read_text().split()))
                    for i, sample in enumerate(samples, 1):
                        sample_csv.writerow([*key, index + 1, i, *sample])
                    process_csv.writerow([*key, index + 1, warmups, count,
                                          median(s.ns for s in samples), max(s.ns for s in samples),
                                          *stats, *ticks, *quarter_medians(samples)])
                    totals.setdefault(key, []).append(samples)
                    rss[key] = max(rss.get(key, 0), stats[0])
                    raw.flush()
                    processes.flush()
            print(f"Round {index + 1}/{args.rounds} complete", flush=True)

    with (args.out / "summary.csv").open("w", newline="") as summary:
        writer = csv.writer(summary)
        for case in workloads:
            size = len(case.expected if case.name.endswith("-write") else case.wire)
            for name in peers(workers, case):
                key = case.label, case.rows, name
                row = summarize(totals[key])
                if not summary.tell():
                    writer.writerow([*keys, "bytes", "input_sha256", "peak_kib", *row])
                writer.writerow([*key, size, hashlib.sha256(case.wire).hexdigest(), rss[key],
                                 *row.values()])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True, help="new or empty results directory")
    parser.add_argument("--cpu", type=int, default=min(os.sched_getaffinity(0)))
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--samples", type=int, help="override samples per process for all sizes")
    parser.add_argument("--warmups", type=int, help="override warmup count for all sizes")
    scope = parser.add_mutually_exclusive_group()
    scope.add_argument("--rows", type=int, nargs="+", choices=[1, 1024, 12000, 20000],
                       help="time only these sizes, still verify the entire corpus")
    scope.add_argument("--shapes", action="store_true",
                       help="time SOAP spelling and payload variations with 1024 devices")
    parser.add_argument("--extended", action="store_true", help="include Go, Java and native peers")
    parser.add_argument("--adapter", nargs="+", metavar="NAME",
                        choices=sorted(set().union(*ADAPTERS.values())),
                        help="time selected adapters (e.g. rsl rsl-deny), keeping the full preflight")
    parser.add_argument("--dotnet-tiered", action="store_true",
                        help="enable the default .NET tiered JIT for a sensitivity comparison")
    parser.add_argument("--w3c", type=Path, help="local xmlts20130923.zip to check before timing")
    parser.add_argument("--check", action="store_true", help="verification only")
    args = parser.parse_args()

    # With tiering on, even five seconds of warmup left the large SOAP
    # reader changing speed by more than 2x within a measured round.
    # An explicit --warmups remains an exact count for controlled repeats.
    args.dotnet_warmup_ms = 15_000 if args.dotnet_tiered and args.warmups is None else 0
    if any(n is not None and n <= 0 for n in (args.rounds, args.samples, args.warmups)):
        parser.error("rounds, samples and warmups must be positive")
    if args.cpu not in os.sched_getaffinity(0):
        parser.error("CPU outside current process affinity")
    if args.extended and not os.environ.get("JAXB_DIR"):
        parser.error("set JAXB_DIR to the directory containing the jars listed in peers/jars.sha256")
    args.out.mkdir(parents=True, exist_ok=True)
    if any(args.out.iterdir()):
        parser.error("output directory is not empty")

    with tempfile.TemporaryDirectory(prefix="xml-external-") as directory:
        work = Path(directory)
        os.environ.update(DOTNET_CLI_TELEMETRY_OPTOUT="1", DOTNET_NOLOGO="1",
                          DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE="1", DOTNET_CLI_HOME=directory,
                          DOTNET_TieredCompilation="1" if args.dotnet_tiered else "0",
                          DOTNET_PROCESSOR_COUNT="1")
        workers = build(work)
        info = metadata(args.cpu, args.rounds)
        if args.extended:
            workers.update(build_peers(work, info))
        info.update(rows=args.rows, shapes=args.shapes, adapters=args.adapter,
                    dotnet_minimum_warmup_ms=args.dotnet_warmup_ms,
                    extended=args.extended, check_only=args.check)
        (args.out / "environment.json").write_text(json.dumps(info, indent=2) + "\n")
        os.sched_setaffinity(0, {args.cpu})
        workloads = list(cases(workers["rsl"], args.extended))
        if args.shapes:
            base = next(c for c in workloads if c.name == "soap-read" and c.rows == 1024)
            selected = list(shapes(base))
            workloads.extend(selected)
        else:
            selected = [w for w in workloads if not args.rows or w.rows in args.rows]
        try:
            timed, selected = select_adapters(workers, selected, args.adapter)
        except ValueError as e:
            parser.error(str(e))
        preflight(workers, workloads, args.out, work / "wsdl/client")
        if args.w3c:
            conformance.check(args.w3c, workers["rsl"], args.out)
        print("Verified all fixtures and required probes", flush=True)
        if not args.check:
            measure(timed, selected, args, work, info["siblings"])


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    main()
