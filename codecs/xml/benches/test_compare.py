"""Exercise the timing report with deterministic samples, without timing tests."""

import io
import unittest
from contextlib import redirect_stdout
from unittest.mock import patch

from compare import compare, read_results

HEADER = "case bytes median_ns min_ns max_ns\n"
ROW = "report 50 10 8 13\n"


class ComparisonTests(unittest.TestCase):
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
