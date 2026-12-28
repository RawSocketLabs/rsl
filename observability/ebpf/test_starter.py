"""Opt-in checks for Cargo feature selection and a generated application.

The feature checks only need Cargo with cached dependencies. The application
also needs stable Clippy, the pinned nightly with rust-src, and llc.
Neither check needs a guest or privileges.
"""

import os
from pathlib import Path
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
            ("rsl-ebpf", "linux", {"linux"}),
            ("rsl-ebpf", "elf", {"btf", "elf"}),
            ("rsl-ebpf", "loader", {"btf", "elf", "linux", "loader"}),
            ("rsl", "", None),
            ("rsl", "full", {"btf"}),
            ("rsl", "ebpf", {"btf"}),
            ("rsl", "ebpf-build", {"btf", "build"}),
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


if __name__ == "__main__":
    unittest.main()
