"""Guest runner regressions. These tests require neither QEMU nor Rust."""

import contextlib
import io
from pathlib import Path
import subprocess
import unittest
from unittest import mock

import guest


class BuildTests(unittest.TestCase):
    def test_custom_guest_test_does_not_build_a_kernel_program(self):
        with mock.patch.object(guest, "binary", return_value={"guest": Path("/init")}) as build:
            with mock.patch.object(guest.subprocess, "run") as run:
                files = guest.build(Path("/custom"), Path("/input.o"))
                run.assert_not_called()
                self.assertNotIn("compile", build.call_args.args[0])
                self.assertEqual(files, {"init": Path("/init"), "test": Path("/custom"),
                                         "test.o": Path("/input.o")})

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
    def boot(self, text, code=0):
        result = subprocess.CompletedProcess([], code, stdout=text.encode())
        with mock.patch.object(guest.subprocess, "run", return_value=result) as run:
            with contextlib.redirect_stdout(io.StringIO()):
                guest.boot("kernel", "initramfs", "tcg", 10, False)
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

    def test_partial_output_cannot_turn_a_timeout_into_success(self):
        expired = subprocess.TimeoutExpired([], 1, output=b"RSL_EBPF_PASS\n")
        with mock.patch.object(guest.subprocess, "run", side_effect=expired):
            with contextlib.redirect_stdout(io.StringIO()), self.assertRaisesRegex(SystemExit, "exceeded"):
                guest.boot("kernel", "initramfs", "tcg", 1, False)
