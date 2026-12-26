"""Regression tests for benchmark integrity. No SDK, timers or network required."""

import subprocess
import signal
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from fixtures import Case, D, S, probes, shapes
from run import check_schema, iterations, select_adapters, sibling_ticks, siblings, terminate, timed_command
from timings import Sample, quarter_medians, read_samples, read_warmups, summarize


class TimingTests(unittest.TestCase):
    def test_actual_warmup_count_cannot_displace_the_first_sample(self):
        data = b"1 10 0 0 0 0\n"
        count, records = read_warmups(b"warmups 412\n" + data, 125)
        self.assertEqual(count, 412)
        self.assertEqual(read_samples(records, 1, True)[0].ns, 1)
        for header in (b"", b"warmups 124\n", b"warmups 125 extra\n", b"wrong 125\n"):
            with self.assertRaises(ValueError):
                read_warmups(header + data, 125)

    def test_drift_is_visible_when_pooled_medians_hide_a_tier_transition(self):
        calls = [Sample(200)] * 10 + [Sample(100)] * 10
        self.assertEqual(summarize([calls, calls[::-1]])["median_ns"], 150)
        self.assertEqual(quarter_medians(calls), (200, 100))
        self.assertEqual(quarter_medians(calls[::-1]), (100, 200))
        self.assertEqual(quarter_medians(calls[:19]), (None, None))

    def test_smaller_cases_sample_more_documents_and_overrides_apply(self):
        for rows in (1, 1024, 12000, 20000):
            self.assertEqual(iterations(rows, 12, 42), (12, 42))
        self.assertGreater(iterations(1, None, None)[1], iterations(1024, None, None)[1])
        self.assertGreater(iterations(1024, None, None)[1], iterations(12000, None, None)[1])
        self.assertGreaterEqual(iterations(1, None, None)[0], 30_000)

    def test_sibling_activity_excludes_own_cpu_guests_idle_and_wait(self):
        with patch("run.Path.exists", return_value=True), patch("run.Path.read_text") as read:
            read.return_value = "00000400,00000400\n"
            self.assertEqual(siblings(10), [42])
            read.return_value = ("cpu10 50 10 30 50 50 0 0 0 0 0\n"
                                 "cpu42 10 5 4 40 10 2 1 0 2 1\n")
            self.assertEqual(sibling_ticks([42]), (22, 72))
            self.assertIsNone(sibling_ticks([42, 43]))
            self.assertIsNone(sibling_ticks([]))

    def test_timeouts_interrupts_and_termination_stop_the_timing_process_group(self):
        with self.assertRaises(SystemExit) as error:
            terminate(signal.SIGTERM, None)
        self.assertEqual(error.exception.code, 143)
        for failure in (subprocess.TimeoutExpired("peer", 5), KeyboardInterrupt(), error.exception):
            self.check_worker_cancel(failure)

    def check_worker_cancel(self, failure):
        with self.subTest(error=failure), patch("run.subprocess.Popen") as spawn, patch("run.os.killpg") as kill:
            proc = spawn.return_value.__enter__.return_value
            proc.communicate.side_effect = [failure, (b"", None)]
            with self.assertRaises(type(failure)):
                timed_command(["peer"], b"data", "usage", 5)
            self.assertTrue(spawn.call_args.kwargs["start_new_session"])
            kill.assert_called_once_with(proc.pid, signal.SIGKILL)
            self.assertEqual(proc.communicate.call_count, 2)

    def test_single_extreme_survives_when_p99_hides_it(self):
        runs = [[Sample(100)] * 200 for _ in range(5)]
        runs[3][17] = Sample(50000)
        row = summarize(runs)
        self.assertEqual(row["n"], 1000)
        self.assertEqual(row["p99_ns"], 100)
        self.assertEqual(row["max_ns"], 50000)
        self.assertEqual(row["max_over_median"], 500)
        self.assertEqual((row["ge_2x"], row["ge_5x"]), (1, 1))
        self.assertEqual(row["ge_1ms_over_median"], 0)
        runs[1][7] = Sample(1_000_100)
        self.assertEqual(summarize(runs)["ge_1ms_over_median"], 1)
        self.assertEqual((row["worst_round"], row["worst_sample"]), (4, 18))

    def test_slow_call_time_counts_full_calls_but_streaks_stop_at_process_boundaries(self):
        run = [Sample(ns) for ns in (100, 100, 100, 200, 200)]
        row = summarize([run, run[::-1]])
        self.assertEqual(row["duration_ns"], 1400)
        self.assertEqual(row["ge_2x"], 4)
        self.assertEqual(row["ge_2x_time_share_pct"], 57.142857)
        self.assertEqual(row["ge_2x_max_consecutive"], 2)
        self.assertEqual(row["ge_1ms_over_median_max_consecutive"], 0)
        self.assertEqual(row["ge_1ms_over_median_time_share_pct"], 0)

        run[-2:] = [Sample(1_000_100), Sample(1_000_200)]
        row = summarize([run, run[::-1]])
        self.assertEqual(row["ge_1ms_over_median_max_consecutive"], 2)
        self.assertEqual(row["ge_1ms_over_median_time_share_pct"], round(100 * 2_000_300 / 2_000_600, 6))

    def test_pool_individual_calls_and_expose_a_slow_round(self):
        row = summarize([[Sample(ns) for ns in range(start, start + 250)]
                         for start in (1, 251)])
        self.assertEqual(row["median_ns"], 250.5)
        self.assertEqual(row["mad_ns"], 125)
        self.assertEqual(row["p90_ns"], 450)
        self.assertEqual(row["p95_ns"], 475)
        self.assertEqual(row["p99_ns"], 495)
        self.assertEqual(row["run_median_min_ns"], 125.5)
        self.assertEqual(row["run_median_max_ns"], 375.5)
        self.assertIsNone(row["gc_samples"])

    def test_p999_requires_five_calls_above_its_exact_nearest_rank(self):
        calls = [Sample(ns) for ns in range(1, 10_001)]
        self.assertIsNone(summarize([calls[:4999]])["p999_ns"])
        self.assertEqual(summarize([calls[:5000]])["p999_ns"], 4995)
        self.assertEqual(summarize([calls[:5001]])["p999_ns"], 4996)
        self.assertEqual(summarize([calls[:5000], calls[5000:]])["p999_ns"], 9990)

    def test_short_run_omits_unsupported_percentiles_and_keeps_gc_evidence(self):
        rows = read_samples(b"10 41 0 0 0 0\n20 42 1 0 0 5\n50 43 2 1 1 34\n", 3, True)
        result = summarize([rows])
        for key in ("p90_ns", "p95_ns", "p99_ns", "p999_ns"):
            self.assertIsNone(result[key])
        self.assertEqual(result["median_allocated_bytes"], 42)
        self.assertEqual(result["gc_samples"], 2)
        self.assertEqual(result["gc_ge_2x"], 1)
        self.assertEqual(result["worst_sample_gc_pause_ns"], 34)

    def test_incomplete_or_malformed_results_stop_the_run(self):
        for data in (b"", b"1\n", b"0\n1", b"-1\n2", b"1\n2\n3", b"1\nbad", b"1\n2 3"):
            with self.subTest(data=data), self.assertRaises(ValueError):
                read_samples(data, 2, False)
        for data in (b"1", b"2 -1 0 0 0 0", b"2 2 2 2 2 2 2"):
            with self.subTest(data=data), self.assertRaises(ValueError):
                read_samples(data, 1, True)
        for rounds in ([], [[]], [[Sample(1)], []]):
            with self.subTest(rounds=rounds), self.assertRaises(ValueError):
                summarize(rounds)


class FixtureTests(unittest.TestCase):
    def setUp(self):
        wire = (b'<s:Envelope ' + S + b' ' + D + b'><s:Body><d:Device id="37">'
                b'<d:Model>Field &amp; Lab 0</d:Model><d:SerialNumber>100000</d:SerialNumber>'
                b'<d:Enabled>true</d:Enabled></d:Device></s:Body></s:Envelope>')
        self.case = Case("soap-read", 1, wire, wire)

    def test_all_probes_are_distinct_and_change_the_input(self):
        variants = list(probes(self.case))
        self.assertEqual(len(variants), 44)
        self.assertEqual(len(set(p[0] for p in variants)), len(variants))
        self.assertEqual(len(set(p[1] for p in variants) | {self.case.wire}), len(variants) + 1)
        for name, _, required in variants:
            with self.subTest(probe=name):
                self.assertTrue({"rsl", "rsl-deny"} <= required.keys())
                self.assertTrue(set(required.values()) <= {"match", "different", "rejected"})

    def test_filter_keeps_preflight_and_skips_unsupported_operations(self):
        read = self.case
        write = read._replace(name="soap-write")
        workers = {"rsl": ["rsl"], "rsl-deny": ["rsl", "deny"], "dotnet": ["dotnet"]}
        all_cases = [read, write]
        timed, selected = select_adapters(workers, all_cases, ["rsl-deny"])
        self.assertEqual(timed, {"rsl-deny": ["rsl", "deny"]})
        self.assertEqual(selected, [read])
        self.assertEqual(len(workers), 3)
        self.assertEqual(all_cases, [read, write])
        for names in (["dotnet", "jaxb"], ["rsl-deny"]):
            with self.assertRaises(ValueError):
                select_adapters(workers, [write], names)

    def test_wire_shapes_change_only_the_intended_variable(self):
        row = self.case.wire.split(b"<s:Body>")[1].split(b"</s:Body>")[0]
        compact = self.case.wire.replace(row, row * 3)
        doc = compact.replace(b"><", b">\n<")
        variants = list(shapes(Case("soap-read", 3, doc, compact)))
        self.assertEqual(len(variants), 13)
        by_label = {v.label: v for v in variants}
        self.assertEqual(len(by_label), len(variants))
        for suffix in ("indented", "compact", "cdata", "references", "local-prefix"):
            self.assertEqual(by_label["soap-read/" + suffix].expected, compact)
        self.assertEqual(by_label["soap-read/local-prefix"].wire.count(D), 3)
        self.assertEqual(by_label["soap-read/compact"].wire, compact)
        for suffix in ("plain", "unicode", "dense", "skewed"):
            read, write = by_label["soap-read/" + suffix], by_label["soap-write/" + suffix]
            self.assertEqual(len(read.wire), len(doc) + 480)
            self.assertEqual(len(write.expected), len(compact) + 480)
            self.assertEqual(read._replace(name="soap-write"), write)
            self.assertEqual(write.argv(["peer"])[1], "soap-write")
        self.assertIn(b"x" * 480, by_label["soap-read/skewed"].wire)
        self.assertNotIn(b"x" * 161, by_label["soap-read/plain"].wire)

    def test_rust_policy_and_xml_validity_are_distinct(self):
        checks = {name: outcomes for name, _, outcomes in probes(self.case)}
        self.assertEqual(checks["prefix"], dict.fromkeys(("rsl", "rsl-deny", "gsoap", "dotnet"), "match"))
        self.assertEqual(checks["fault"], {"rsl": "different", "rsl-deny": "rejected"})
        self.assertEqual(checks["must-understand"], {"rsl": "match", "rsl-deny": "rejected"})
        for name in ("duplicate-expanded", "invalid-ref", "invalid-utf8", "bad-comment", "junk"):
            self.assertEqual(checks[name], {"rsl": "rejected", "rsl-deny": "rejected"})

    def test_schema_control_fails_on_missing_validation_or_worker_error(self):
        exchange = {"request": self.case.wire}
        with tempfile.TemporaryDirectory() as directory:
            for code, error, label in ((0, ValueError, "out-of-order"), (3, ValueError, "request"),
                                       (1, subprocess.CalledProcessError, "non-zero")):
                with self.subTest(code=code), self.assertRaisesRegex(error, label), \
                        patch("subprocess.run", return_value=subprocess.CompletedProcess(["peer"], code)):
                    check_schema(["peer"], Path(directory), exchange, self.case)

    def test_only_the_root_declaration_order_is_flexible(self):
        swapped = self.case.wire.replace(S + b" " + D, D + b" " + S)
        for result, expected in [(swapped, "match"), (swapped[:-1], "different"),
                                 (swapped.replace(b"37", b"0"), "different"),
                                 (swapped.replace(b"v1", b"v2"), "different")]:
            with patch("subprocess.run", return_value=subprocess.CompletedProcess([], 0, result)):
                self.assertEqual(self.case.run(["peer"]), expected)

    def test_worker_crash_is_never_a_parser_rejection(self):
        for code, expected in ((3, "rejected"), (4, "suffix")):
            with patch("subprocess.run", return_value=subprocess.CompletedProcess([], code)):
                self.assertEqual(self.case.run(["peer"]), expected)
        for code in (1, 2, -11):
            with patch("subprocess.run", return_value=subprocess.CompletedProcess([], code)):
                with self.assertRaises(RuntimeError):
                    self.case.run(["peer"])


if __name__ == "__main__":
    unittest.main()
