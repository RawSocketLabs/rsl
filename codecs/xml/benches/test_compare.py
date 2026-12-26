"""Exercise the timing report with deterministic samples, without timing tests."""

import io
import unittest
from contextlib import redirect_stdout
from unittest.mock import patch

from compare import compare, read_results

HEADER = "case bytes median_ns min_ns max_ns\n"
ROW = "report 50 10 8 13\n"
GROUP = "rows=1 bytes=67 median_ns [min,max]\n"
LARGE = "rows=20000 bytes=1137797 median_ns [min,max]\n"
SAMPLE = "async_read 355 [353,358]\n"


class ComparisonTests(unittest.TestCase):
    def test_grouped_case_identity(self):
        report = GROUP + SAMPLE + "async_write 230 [220,240]\n" + LARGE + SAMPLE
        self.assertEqual(read_results(report), {
            "async_read@1": (67, 355),
            "async_write@1": (67, 230),
            "async_read@20000": (1137797, 355),
        })

    def test_invalid_groups(self):
        for report in (
            SAMPLE * 2, GROUP + LARGE + SAMPLE, GROUP + SAMPLE + LARGE,
            (GROUP + SAMPLE) * 2, GROUP + SAMPLE * 2, GROUP + SAMPLE[:-3],
            GROUP.replace("=1", "=0") + SAMPLE, GROUP.replace("67", "0") + SAMPLE,
            GROUP.replace("min,max", "max,min") + SAMPLE, GROUP + "x 5 [6,7]",
        ):
            with self.subTest(report=report), self.assertRaises(ValueError):
                read_results(report)

    def test_grouped_workload_mismatch(self):
        for group in (GROUP.replace("=1", "=2"), GROUP.replace("67", "68")):
            with self.subTest(group=group), patch(
                "subprocess.check_output", side_effect=[GROUP + SAMPLE, group + SAMPLE]
            ), self.assertRaisesRegex(ValueError, "case set or wire size changed"):
                compare(["before", "after"], [], 1)

    def test_invalid_reports(self):
        for body in ("", ROW * 2, "x 1 8 9 10", "x 23", "x -1 8 7 9"):
            with self.subTest(body=body), self.assertRaises(ValueError):
                read_results(HEADER + body)

    def test_workload_mismatch(self):
        for row in ("other 50 10 8 13", "report 51 10 8 13", ROW + "x 1 9 8 10"):
            with self.subTest(row=row), patch(
                "subprocess.check_output", side_effect=[HEADER + ROW, HEADER + row]
            ), self.assertRaises(ValueError):
                compare(["before", "after"], [], 1)

    def test_reversed_order_stays_attributed_to_the_right_binary(self):
        runs = [HEADER + f"report 50 {ns} 1 100" for ns in [10, 8, 12, 20, 15, 18]]
        with patch("subprocess.check_output", side_effect=runs) as run, redirect_stdout(
            io.StringIO()
        ) as output:
            compare(["a", "b"], ["--service-only"], 3)
        self.assertEqual([call.args[0] for call in run.call_args_list],
                         [[binary, "--service-only"] for binary in "abbaab"])
        self.assertEqual(output.getvalue().splitlines()[1], "report 50 15 12 -20.0 2 3")


if __name__ == "__main__":
    unittest.main()
