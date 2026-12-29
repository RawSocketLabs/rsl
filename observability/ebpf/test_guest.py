"""Guest runner regressions. These tests require neither QEMU nor Rust."""

import contextlib
import io
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest import mock

import guest
import new


class StarterTests(unittest.TestCase):
    def test_separate_workspaces_and_feature_sets(self):
        with tempfile.TemporaryDirectory() as root:
            destination = Path(root) / "example observer"
            new.create(destination)
            host = tomllib.loads((destination / "Cargo.toml").read_text(encoding="utf-8"))
            kernel = tomllib.loads((destination / "kernel/Cargo.toml").read_text(encoding="utf-8"))
            self.assertIn("workspace", host)
            self.assertIn("workspace", kernel)
            for path in ("build.rs", "src/main.rs", "kernel/src/main.rs"):
                self.assertTrue((destination / path).is_file(), path)
            dependency = {"path": str(guest.HERE)}
            self.assertEqual(host["dependencies"]["rsl-ebpf"], dependency | {"features": ["loader"]})
            self.assertEqual(host["build-dependencies"]["rsl-ebpf"], dependency | {"features": ["build", "bindings"]})
            self.assertEqual(kernel["dependencies"]["rsl-ebpf"], dependency | {"default-features": False})

    def test_existing_directory_is_never_reused(self):
        with tempfile.TemporaryDirectory() as root:
            destination = Path(root)
            manifest = destination / "Cargo.toml"
            manifest.write_bytes(b"existing work")
            with self.assertRaises(FileExistsError):
                new.create(destination)
            self.assertEqual(manifest.read_bytes(), b"existing work")
            self.assertEqual(list(destination.iterdir()), [manifest])

    def test_kernel_lockfile_pins_the_tested_versions(self):
        with tempfile.TemporaryDirectory() as root:
            destination = Path(root) / "app"
            new.create(destination)
            created = (destination / "kernel/Cargo.lock").read_text(encoding="utf-8")
        tested = tomllib.loads((guest.KERNEL_CRATE / "Cargo.lock").read_text(encoding="utf-8"))
        packages = tomllib.loads(created)["package"]
        names = [package["name"] for package in packages]
        self.assertIn("count", names)

        def dependencies(rows, own):
            return {row["name"]: row for row in rows if row["name"] != own}

        self.assertEqual(dependencies(packages, "count"),
                         dependencies(tested["package"], "rsl-latency-kernel"))


class BuildTests(unittest.TestCase):
    def test_hook_tour_builds_one_rust_object_and_no_latency_app(self):
        paths = {name: Path("/target") / name for name in ("guest", "compile")}
        with mock.patch.object(guest, "binary", return_value=paths) as build:
            with mock.patch.object(guest.subprocess, "run") as run:
                files = guest.build(demo="hooks")
        self.assertNotIn("latency", build.call_args.args[0])
        self.assertEqual(run.call_count, 1)
        self.assertEqual(run.call_args.args[0][2], "hooks")
        self.assertEqual(files, {"init": paths["guest"], "hooks.o": Path("/target/bpf/hooks")})

    def test_custom_guest_test_does_not_build_a_kernel_program(self):
        with mock.patch.object(guest, "binary", return_value={"guest": Path("/init")}) as build:
            with mock.patch.object(guest.subprocess, "run") as run:
                files = guest.build(Path("/custom"), Path("/input.o"))
                run.assert_not_called()
                self.assertNotIn("compile", build.call_args.args[0])
                self.assertEqual(files, {"init": Path("/init"), "test": Path("/custom"),
                                         "test.o": Path("/input.o")})

    def test_standalone_demos_are_also_in_the_full_contract_run(self):
        paths = {name: Path("/target") / name for name in ("guest", "compile", "latency", "execsnoop", "branches", "sign")}
        with mock.patch.object(guest, "binary", return_value=paths), \
                mock.patch.object(guest.subprocess, "run"), \
                mock.patch.object(guest, "uncalled", return_value=[]) as uncalled, \
                mock.patch.object(guest, "sign", return_value={"answer.p7s": Path("/answer")}) as sign:
            full = guest.build(contracts=True)
            sign.assert_called_once()
            self.assertIn(full["helpers.o"], uncalled.call_args.args[0])
            uncalled.return_value = ["override_return"]
            with self.assertRaisesRegex(SystemExit, "override_return"):
                guest.build(contracts=True)
            sign.assert_called_once()
            self.assertIn("answer.p7s", full)
            for demo in ("userspace", "profile", "packets", "functions", "groups", "network"):
                files = guest.build(demo=demo)
                self.assertEqual(files, {"init": paths["guest"], f"{demo}.o": full[f"{demo}.o"]})

    def test_only_a_call_of_the_helper_itself_counts(self):
        # Load a number of 64 bits whose second half looks like a call, call
        # helper 1, then a function of the program at distance 2.
        for order, name, call in (("<", 1, 0x10), (">", 2, 0x01)):
            wide = bytes([0x18, 1, 0, 0, 0, 0, 0, 0])
            code = struct.pack(f"{order}8sBBhiBBhiBBhi", wide, 0x85, 0, 0, 3,
                               0x85, 0, 0, 1, 0x85, call, 0, 2)
            header = bytearray(64)
            header[5] = name
            struct.pack_into(f"{order}Q", header, 40, 64)
            struct.pack_into(f"{order}H", header, 60, 1)
            section = struct.pack(f"{order}IIQQQQ", 0, 1, 4, 0, 128, len(code)).ljust(64, b"\0")
            with self.subTest(order=order), tempfile.TemporaryDirectory() as root:
                path = Path(root) / "object"
                path.write_bytes(bytes(header) + section + code)
                everything, rest = guest.uncalled([]), guest.uncalled([path])
                self.assertEqual(everything[:3], ["map_lookup_elem", "map_update_elem", "map_delete_elem"])
                self.assertEqual(rest, everything[1:])

    def test_optional_hardware_checks_reuse_the_observation_programs(self):
        paths = {name: Path("/target") / name for name in ("guest", "compile")}
        for demo, producer in (("pmu", "profile"), ("driver", "packets")):
            with self.subTest(demo=demo), mock.patch.object(guest, "binary", return_value=paths) as build, \
                    mock.patch.object(guest.subprocess, "run") as run:
                files = guest.build(demo=demo)
                self.assertEqual(files, {"init": paths["guest"], f"{demo}.o": Path("/target/bpf") / producer})
                self.assertEqual(run.call_args.args[0][2], producer)
                self.assertEqual("force-frame-pointers=yes" in " ".join(build.call_args.args[0]), demo == "pmu")

    def test_module_requires_a_module_file_and_one_kernel(self):
        for options, message in ((["tun.ko", "--kernel", "a", "--kernel", "b"], "requires a single guest kernel"),
                                 (["tun.txt"], "supply a matching .ko, .ko.xz or .ko.zst file")):
            with self.subTest(options=options), mock.patch("sys.argv", ["guest.py", "--module", *options]), \
                    contextlib.redirect_stderr(io.StringIO()) as err, mock.patch.object(guest, "build") as build:
                with self.assertRaises(SystemExit):
                    guest.main()
                self.assertIn(message, err.getvalue())
                build.assert_not_called()

    def test_another_machine_needs_its_kernel_and_is_emulated(self):
        for options, message in ((["--machine", "aarch64"], "needs a kernel for it"),
                                 (["--machine", "aarch64", "--kernel", "a", "--accel", "kvm"], "only x86_64 guests"),
                                 (["--modules", "a", "--kernel", "b"], "already names the kernel")):
            with self.subTest(options=options), mock.patch("sys.argv", ["guest.py", *options]), \
                    contextlib.redirect_stderr(io.StringIO()) as err, mock.patch.object(guest, "build") as build:
                with self.assertRaises(SystemExit):
                    guest.main()
                self.assertIn(message, err.getvalue())
                build.assert_not_called()

    def test_tools_are_built_for_the_host_and_tests_for_the_guest(self):
        paths = {name: Path("/target") / name for name in ("guest", "compile")}
        with mock.patch.object(guest, "binary", return_value=paths) as build, \
                mock.patch.object(guest.subprocess, "run"):
            guest.build(demo="hooks", machine="aarch64")
        tests, tools = (call.args[0] for call in build.call_args_list)
        self.assertIn("aarch64-unknown-linux-musl", tests)
        self.assertNotIn("compile", tests)
        self.assertIn("x86_64-unknown-linux-musl", tools)
        self.assertIn("compile", tools)

    def test_machines_without_a_ready_library_get_one_and_a_linker(self):
        paths = {name: Path("/target") / name for name in ("guest", "compile", "sign")}
        for machine, target, order in (("riscv64", "riscv64gc-unknown-linux-musl", "little"),
                                       ("s390x", "s390x-unknown-linux-musl", "big")):
            signed = subprocess.CompletedProcess([], 0, stdout=b"signature")
            with self.subTest(machine=machine), mock.patch.object(guest, "binary", return_value=paths) as build, \
                    mock.patch.object(guest, "sign", return_value={}), \
                    mock.patch.object(guest.subprocess, "run", return_value=signed) as run:
                guest.build(demo="signing", machine=machine)
            (tests, environment), (tools,) = (call.args for call in build.call_args_list)
            self.assertIn(target, tests)
            self.assertIn("-Zbuild-std=std,panic_unwind", tests)
            self.assertEqual(environment["RSL_ZIG_TARGET"], f"{machine}-linux-musl")
            self.assertIn("x86_64-unknown-linux-musl", tools)

            # The signature needs the byte order of the guest.
            self.assertEqual("sign" in tests, order == "big")
            commands = [call.args[0] for call in run.call_args_list]
            self.assertIn(order, commands[0])
            self.assertEqual(commands[1][0] == f"qemu-{machine}", order == "big")

    @unittest.skipIf(shutil.which("zstd") is None, "needs zstd")
    def test_a_kernel_inside_a_firmware_program_is_unpacked(self):
        with tempfile.TemporaryDirectory() as root:
            packed = subprocess.run(["zstd", "-cq"], input=b"kernel", stdout=subprocess.PIPE, check=True).stdout
            wrapped, plain = Path(root) / "vmlinuz", Path(root) / "plain"
            header = struct.pack("<2sH4sII8s4s", b"MZ", 0, b"zimg", 64, len(packed), b"", b"zstd")
            wrapped.write_bytes(header.ljust(64, b"\0") + packed + b"rest")
            plain.write_bytes(b"MZ" + bytes(100))
            self.assertEqual(guest.bootable(wrapped, root).read_bytes(), b"kernel")
            self.assertEqual(guest.bootable(plain, root), plain)

    def test_tap_device_and_unpacked_module_are_specific_to_driver_test(self):
        import lzma
        with tempfile.TemporaryDirectory() as root:
            ramdisk = Path(root) / "initramfs"
            obj = Path(root) / "sample.o"
            obj.write_bytes(b"observer")
            guest.archive({"packets.o": obj}, ramdisk)
            self.assertNotIn(b"dev/net/tun\0", ramdisk.read_bytes())
            data = b"fixture module content"
            unpacked = mock.Mock(stdout=data)
            for name, content in (("tun.ko", data), ("tun.ko.xz", lzma.compress(data)), ("tun.ko.zst", b"packed")):
                module = Path(root) / name
                module.write_bytes(content)
                with mock.patch.object(guest.subprocess, "run", return_value=unpacked) as run:
                    guest.archive({"driver.o": obj, "module0.ko": module}, ramdisk)
                self.assertEqual(run.called, name.endswith(".zst"))
                archive = ramdisk.read_bytes()
                self.assertIn(b"dev/net/tun\0", archive)
                self.assertIn(b"module0.ko\0", archive)
                self.assertIn(data, archive)

    def test_modules_come_after_what_they_need(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            for name, needs in (("first", "low-level"), ("low-level", ""), ("lonely", "gone")):
                (root / f"{name}.ko").write_bytes(b"license=GPL\0depends=" + needs.encode() + b"\0")
            first, low = root / "first.ko", root / "low-level.ko"
            self.assertEqual(guest.with_needed([first, low], root), [low, first])
            with self.assertRaisesRegex(SystemExit, "needs the module gone"):
                guest.with_needed([root / "lonely.ko"], root)

    def test_both_programs_go_through_the_public_compiler(self):
        paths = {name: Path("/target") / name for name in ("guest", "latency", "compile")}
        with mock.patch.object(guest, "binary", return_value=paths):
            with mock.patch.object(guest.subprocess, "run") as run:
                files = guest.build()
        self.assertEqual(run.call_count, 2)
        for call, target in zip(run.call_args_list, ("rsl-latency-kernel", "paired"), strict=True):
            self.assertEqual(call.args[0], [paths["compile"], guest.KERNEL_CRATE, target,
                                            guest.NIGHTLY, "little", Path("/target/bpf")])
            self.assertTrue(call.kwargs["check"])
        self.assertEqual(files["latency.o"], Path("/target/bpf/rsl-latency-kernel"))
        self.assertEqual(files["paired.o"], Path("/target/bpf/paired"))


def example_samples():
    lines = []
    for i in range(11):
        for paired in (i % 2, 1 - i % 2):
            lines.append(
                f"calls=50000 paired={paired} submitted={(2-paired) * 50000} dropped=0 "
                f"p50_ns=1 p99_ns=2 max_ns=3 loop_ns={(i + 10 + paired) * 50000} "
                "bare_ns=100000 plan_ns=10 maps_ns=12 hooks_ns=50"
            )
    return lines


class BenchmarkTests(unittest.TestCase):
    def test_packet_benchmark_includes_warmup_in_counts_and_pairs_before_summarizing(self):
        counters = [f"reads=2048 packed={packed} total=3 loop_ns={(i + 5 - packed) * 2048}"
                    for i in range(11) for packed in (i % 2, 1 - i % 2)]
        rows = [f"packets=10000 attached={enabled} each={enabled * 10128} "
                f"loop_ns={(i + 1 + 2 * enabled) * 10000}"
                for i in range(11) for enabled in (i % 2, 1 - i % 2)]
        with contextlib.redirect_stdout(io.StringIO()) as output:
            guest.packet_report(counters + rows)
        self.assertIn("two get calls median=10.00", output.getvalue())
        self.assertIn("counter median=9.00", output.getvalue())
        self.assertIn("counter difference median=-1.00", output.getvalue())
        self.assertIn("baseline median=6.00", output.getvalue())
        self.assertIn("attached median=8.00", output.getvalue())
        self.assertIn("paired difference median=2.00", output.getvalue())
        for broken in (counters + rows[:-1], counters + rows[1::-1] + rows[2:],
                       counters + rows[:-1] + [rows[-1].replace("10128", "10000")],
                       counters + rows[:-1] + [rows[-1] + " each=10128"],
                       counters[:-1] + rows, counters[1::-1] + counters[2:] + rows,
                       [counters[0].replace("total=3", "total=0")] + counters[1:] + rows):
            with contextlib.redirect_stdout(io.StringIO()) as output, self.assertRaises(SystemExit):
                guest.packet_report(broken)
            self.assertEqual(output.getvalue(), "")

    def test_alternating_runs_are_paired_before_taking_the_median(self):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            guest.report(["booting", *example_samples(), "RSL_EBPF_PASS"])
        self.assertIn("loop_ns median=15.00", output.getvalue())
        self.assertIn("loop_ns median=16.00", output.getvalue())
        self.assertIn("(kernel - userspace) median=1.00 min=1.00 max=1.00", output.getvalue())

    def test_loss_bad_order_and_malformed_reports_produce_no_summary(self):
        valid = example_samples()
        cases = [valid[:-1], valid + [valid[-1]], valid[1::-1] + valid[2:]]
        for end in ("dropped=1", "submitted=1", "wrong", "loop_ns=-1", "p99_ns=9"):
            field = end.split("=")[0]
            parts = [p for p in valid[-1].split() if not p.startswith(field + "=")]
            cases.append(valid[:-1] + [" ".join([*parts, end])])
        for case in cases:
            with self.subTest(last=case[-1]), contextlib.redirect_stdout(io.StringIO()) as output:
                with self.assertRaises(SystemExit):
                    guest.report(case)
                self.assertEqual(output.getvalue(), "")


class BootTests(unittest.TestCase):
    def boot(self, text, code=0, **options):
        result = subprocess.CompletedProcess([], code, stdout=text.encode())
        with mock.patch.object(guest.subprocess, "run", return_value=result) as run:
            with contextlib.redirect_stdout(io.StringIO()):
                guest.boot("kernel", "initramfs", "tcg", 10, None, **options)
        return run.call_args

    def test_pass_requires_exactly_one_marker_and_a_successful_exit(self):
        for text, code in [
            ("", 0),
            ("okRSL_EBPF_PASS\n", 0),
            ("RSL_EBPF_PASS\n", 1),
            ("RSL_EBPF_PASS\nRSL_EBPF_PASS\n", 0),
            ("RSL_EBPF_PASS\npartial\nRSL_EBPF_FAIL error\n", 0),
        ]:
            with self.subTest(text=text, code=code), self.assertRaises(SystemExit):
                self.boot(text, code)

    def test_guest_has_a_deadline_and_no_network_or_shared_directory(self):
        args = self.boot("partial\r\nRSL_EBPF_PASS\r\n")
        command = args.args[0]
        self.assertEqual(args.kwargs["timeout"], 10)
        self.assertEqual(command[command.index("-nic") + 1], "none")
        self.assertIn("-nodefaults", command)
        self.assertIn("-no-user-config", command)
        self.assertTrue({"-virtfs", "-fsdev", "-drive", "-hda"}.isdisjoint(command))

    def test_parameters_reach_the_kernel(self):
        line = lambda command: command[command.index("-append") + 1].split()
        usual = line(self.boot("RSL_EBPF_PASS\n").args[0])
        added = line(self.boot("RSL_EBPF_PASS\n", parameters=("a.b=1", "c")).args[0])
        self.assertEqual(added, [*usual, "a.b=1", "c"])

    def test_the_bpf_keyring_belongs_to_the_test_of_signatures(self):
        for mode in ([], ["--latest"]):
            words = ["guest.py", "--bpf-keyring", *mode]
            with self.subTest(mode=mode), mock.patch.object(sys, "argv", words), \
                    contextlib.redirect_stderr(io.StringIO()) as output:
                with self.assertRaises(SystemExit):
                    guest.main()
                self.assertIn("--signing", output.getvalue())

    def test_the_emulated_cards_reach_no_host(self):
        drivers = [f"/m/{name}.ko.xz" for name in ("igb", "virtio_net", "vmxnet3", "e1000e")]
        for modules, count in [(drivers, 4), (drivers[:2] + drivers[3:], 3), (drivers[1:], 0), ([], 0)]:
            args = guest.cards(modules)
            wires = [args[at + 1] for at, word in enumerate(args) if word == "-netdev"]
            with self.subTest(modules=modules):
                self.assertEqual(len(wires), count)
                self.assertTrue(all(wire.startswith("hubport,") for wire in wires))

    def test_the_machine_selects_the_emulator_and_console(self):
        result = subprocess.CompletedProcess([], 0, stdout=b"RSL_EBPF_PASS\n")
        with mock.patch.object(guest.subprocess, "run", return_value=result) as run, \
                contextlib.redirect_stdout(io.StringIO()):
            guest.boot("kernel", "initramfs", "tcg", 10, None, "aarch64")
        command = run.call_args.args[0]
        self.assertEqual(command[0], "qemu-system-aarch64")
        self.assertTrue(any("console=ttyAMA0" in word for word in command))

    def test_partial_output_cannot_turn_a_timeout_into_success(self):
        expired = subprocess.TimeoutExpired([], 1, output=b"RSL_EBPF_PASS\n")
        with mock.patch.object(guest.subprocess, "run", side_effect=expired):
            with contextlib.redirect_stdout(io.StringIO()), self.assertRaisesRegex(SystemExit, "exceeded"):
                guest.boot("kernel", "initramfs", "tcg", 1, None)

    def test_unexpected_skips_fail_even_with_pass_marker(self):
        for line, machine, kernel, modules in [
            ("not tested without nf_conntrack: module kfuncs", "x86_64", "vmlinuz-7.3", [Path("nf_conntrack.ko.xz")]),
            ("not tested on this processor: unwinding", "x86_64", "vmlinuz-7.4", []),
            ("not tested before Linux 7.4: what it added", "x86_64", "vmlinuz-7.4", []),
            ("not tested on this machine: watching data", "x86_64", "vmlinuz-7.3", []),
            ("not tested on this machine: branch records", "powerpc64le", "vmlinuz-7.3", []),
            ("not tested for some unknown reason", "x86_64", "vmlinuz-7.3", []),
        ]:
            text = f"{line}\nRSL_EBPF_PASS\n"
            result = subprocess.CompletedProcess([], 0, stdout=text.encode())
            with self.subTest(line=line, machine=machine, kernel=kernel), \
                    mock.patch.object(guest.subprocess, "run", return_value=result), \
                    contextlib.redirect_stdout(io.StringIO()), \
                    self.assertRaisesRegex(SystemExit, "unexpected guest skips"):
                guest.boot(kernel, "initramfs", "tcg", 10, None, machine, modules=modules)

        # Expected skips pass.
        expected = "\n".join([
            "not tested on this machine: branch records",
            "not tested on this machine: branch_snapshot",
            "not tested before Linux 7.4: what it added",
            "not tested without nf_conntrack: module kfuncs",
            "RSL_EBPF_PASS",
        ]) + "\n"
        result = subprocess.CompletedProcess([], 0, stdout=expected.encode())
        with mock.patch.object(guest.subprocess, "run", return_value=result), \
                contextlib.redirect_stdout(io.StringIO()):
            guest.boot("vmlinuz-7.3", "initramfs", "tcg", 10, None, "x86_64", modules=[])

    def test_guest_tests_table_matches_rust_runner(self):
        import re
        main_rs = (guest.HERE / "examples/guest/main.rs").read_text(encoding="utf-8")
        body = main_rs.split("fn tests() -> Result<bool> {", 1)[1].split("fn run()", 1)[0]
        rust_objects = set(re.findall(r'\("/([a-z]+)\.o",', body))
        # clang.o is compiled from C under --clang, and branches.o also packs the /branches example binary.
        self.assertEqual(set(guest.TESTS), rust_objects - {"clang", "branches"})
