#!/usr/bin/env python3
"""Link a static program with the C library that comes with Zig.

rustc runs this as a linker, so it is a program of its own and needs nothing but
Python: `uv run` would look for a project in the folder of each build. rustc
names its own target, whose spelling Zig does not know, so guest.py passes Zig's
name in RSL_ZIG_TARGET.
"""

import os
import sys

arguments = [argument for argument in sys.argv[1:] if not argument.startswith("--target=")]
os.execvp("zig", ["zig", "cc", "-target", os.environ["RSL_ZIG_TARGET"], *arguments])
