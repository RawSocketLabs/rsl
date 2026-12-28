"""Create a Rust tracepoint application in a new directory using this checkout."""

import argparse
import json
from pathlib import Path
import shutil

HERE = Path(__file__).resolve().parent


def lockfile(source, name):
    """Reuse the toolkit kernel's tested versions for a package called `name`.

    The two kernel packages have the same dependencies, so only the entry for
    the package itself differs.
    """
    return source.replace('name = "rsl-latency-kernel"', f'name = "{name}"')


def create(destination):
    """Refuse to overwrite even an empty directory or a dangling symlink."""
    destination.mkdir()
    host = destination / "src"
    kernel = destination / "kernel"
    host.mkdir()
    (kernel / "src").mkdir(parents=True)
    shutil.copyfile(HERE / "starter/main.rs", host / "main.rs")
    shutil.copyfile(HERE / "starter/build.rs", destination / "build.rs")
    shutil.copyfile(HERE / "examples/latency/kernel/src/bin/count.rs", kernel / "src/main.rs")

    # The build helper uses --locked, so the lockfile must exist up front.
    lock = (HERE / "examples/latency/kernel/Cargo.lock").read_text(encoding="utf-8")
    (kernel / "Cargo.lock").write_text(lockfile(lock, "count"), encoding="utf-8")
    (destination / ".gitignore").write_text("target/\n", encoding="utf-8")

    # Keep both packages independent of any enclosing Cargo workspace.
    # JSON quoting also escapes quotes and backslashes for a TOML basic string.
    path = json.dumps(str(HERE), ensure_ascii=False)
    (destination / "Cargo.toml").write_text(f"""[package]
name = "observer"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
libc = "0.2"
rsl-ebpf = {{ path = {path}, features = ["loader"] }}

[build-dependencies]
rsl-ebpf = {{ path = {path}, features = ["build", "bindings"] }}
""", encoding="utf-8")
    (kernel / "Cargo.toml").write_text(f"""[package]
name = "count"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
rsl-ebpf = {{ path = {path}, default-features = false }}

[profile.release]
lto = true
codegen-units = 1
debug = 2
panic = "abort"
""", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="new application directory")
    args = parser.parse_args()
    try:
        create(args.directory)
    except OSError as error:
        parser.error(str(error))
    print(f"Created {args.directory.resolve()}")
    print("In the new directory, run cargo run to build and link offline.")


if __name__ == "__main__":
    main()
