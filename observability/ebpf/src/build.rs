//! Compile a companion Rust BPF binary from a host crate's Cargo build script.
//! This feature uses the standard library, rustup and LLVM's `llc`.
//!
//! ```no_run
//! // build.rs, with rsl-ebpf's build feature as a build dependency
//! fn main() -> std::io::Result<()> {
//!     rsl_ebpf::build::kernel("../kernel", "observer", "nightly-2026-06-17")?;
//!     println!("cargo:rerun-if-changed=../shared/src");
//!     Ok(())
//! }
//! ```
//!
//! In the host program use `include_bytes!(concat!(env!("OUT_DIR"), "/observer"))`.
//! Keep the kernel package in a separate workspace with a checked-in
//! lockfile and a release profile using LTO, debug info and panic abort.
//! Install `rust-src` on the selected nightly and put LLVM's `llc` on PATH.
//! Set `RSL_BPF_LLC` to select another installed LLVM executable.
//! A host `cargo clippy` checks the host and its build script. Lint the
//! kernel workspace separately with its own nightly and BPF target.
//! The caller declares any additional local dependencies or generated inputs
//! to Cargo. This helper watches the kernel package, including custom
//! binary paths, except for its top-level target and Git directories
//! and the subtree containing the outer build's output.

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Instruction set of BPF, which decides on the oldest kernel that can run
/// the object. LLVM's own choice is used without one, [`Cpu::V3`] today.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cpu {
    /// The first instructions, for any kernel.
    V1,

    /// More comparisons, since Linux 4.14.
    V2,

    /// Comparisons of 32 bits and atomics that return a value, since
    /// Linux 5.12.
    V3,

    /// Signed division, loads that extend the sign and long jumps, since
    /// Linux 6.6. An `Acquire` load and a `Release` store need Linux 6.15,
    /// and the jump table that a long `match` can become needs Linux 6.19.
    V4,
}

impl Cpu {
    fn argument(self) -> &'static str {
        match self {
            Self::V1 => "-mcpu=v1",
            Self::V2 => "-mcpu=v2",
            Self::V3 => "-mcpu=v3",
            Self::V4 => "-mcpu=v4",
        }
    }
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

fn target(endian: &str) -> io::Result<&'static str> {
    match endian {
        "little" => Ok("bpfel-unknown-none"),
        "big" => Ok("bpfeb-unknown-none"),
        _ => Err(invalid("expected a little- or big-endian Cargo target")),
    }
}

fn validate(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.starts_with('-')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(invalid("expected an ASCII Cargo binary name"));
    }
    Ok(())
}

fn watch(root: &Path, out: &Path, mut emit: impl Write) -> io::Result<()> {
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_name() == "target" || entry.file_name() == ".git" || out.starts_with(&path) {
            continue;
        }
        let input = path
            .to_str()
            .filter(|s| !s.contains(['\r', '\n']))
            .ok_or_else(|| invalid("invalid Cargo source path"))?;
        writeln!(emit, "cargo:rerun-if-changed={input}")?;
    }
    Ok(())
}

/// Compile a trusted kernel crate to `OUT_DIR/<binary>`. Cargo runs from
/// `directory` with an independent target directory to avoid deadlocking
/// the invoking Cargo. The target byte order follows the userspace target,
/// including during a cross build. The host process's CWD is unchanged.
///
/// # Errors
///
/// Rejects invalid Cargo environment variables, names and source paths.
/// See [`compile`] for compiler and artifact errors.
pub fn kernel<P: AsRef<Path>>(directory: P, binary: &str, toolchain: &str) -> io::Result<PathBuf> {
    build(directory.as_ref(), binary, toolchain, None)
}

/// Like [`kernel`], with instructions that only newer kernels have.
///
/// ```no_run
/// use rsl_ebpf::build::{Cpu, kernel_for};
///
/// # fn main() -> std::io::Result<()> {
/// kernel_for(Cpu::V4, "../kernel", "observer", "nightly-2026-06-17")?;
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Those of [`kernel`].
pub fn kernel_for<P: AsRef<Path>>(
    cpu: Cpu,
    directory: P,
    binary: &str,
    toolchain: &str,
) -> io::Result<PathBuf> {
    build(directory.as_ref(), binary, toolchain, Some(cpu))
}

fn build(root: &Path, binary: &str, toolchain: &str, cpu: Option<Cpu>) -> io::Result<PathBuf> {
    let endian = env::var("CARGO_CFG_TARGET_ENDIAN")
        .map_err(|_| invalid("missing CARGO_CFG_TARGET_ENDIAN"))?;
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or_else(|| invalid("missing OUT_DIR"))?)
        .canonicalize()?;
    let root = root.canonicalize()?;
    watch(&root, &out, io::stdout().lock())?;
    writeln!(
        io::stdout().lock(),
        "cargo:rerun-if-env-changed=RSL_BPF_LLC"
    )?;
    emit(&root, binary, toolchain, &endian, &out, cpu)
}

/// Publish bindings next to the object returned by [`kernel`]. For
/// `OUT_DIR/count` this writes `OUT_DIR/count.rs`. Include the latter
/// in a host module. It provides `Observer`, described at
/// [`Generator::observer`](crate::bindings::Generator::observer), and for
/// individual steps `OBJECT` (the embedded object), `globals`, `maps` and
/// `programs`. Only use a dedicated build output directory.
///
/// # Errors
///
/// Rejects invalid binary names and propagates file, inventory and name
/// collision errors. On error, no partial Rust source replaces a good file.
#[cfg(feature = "bindings")]
pub fn bindings(
    object: impl AsRef<Path>,
    generator: &crate::bindings::Generator,
) -> io::Result<PathBuf> {
    let object = object.as_ref();
    let name = object
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("missing BPF binary name"))?;
    validate(name)?;
    let mut bytes = Vec::new();
    fs::File::open(object)?
        .take(crate::image::MAX_OBJECT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let image = crate::image::Image::parse(&bytes).map_err(io::Error::other)?;
    let modules = generator.object(&image).map_err(io::Error::other)?;
    let observer = generator.observer(&image).map_err(io::Error::other)?;
    let source = format!(
        "/// BPF object used to generate these bindings.\npub const OBJECT: &[u8] = include_bytes!({name:?});\n{observer}{modules}"
    );
    let path = object.with_extension("rs");
    let artifacts = Artifacts::new(
        object
            .parent()
            .ok_or_else(|| invalid("missing output directory"))?,
    )?;
    fs::write(&artifacts.object, source)?;
    fs::rename(&artifacts.object, &path)?;
    Ok(path)
}

/// Fresh artifacts, separate from Cargo's reusable build cache. Keep both
/// files on the destination filesystem so publication is a single rename.
struct Artifacts {
    /// Unique per invocation, even for parallel builds in the same process.
    dir: PathBuf,

    /// Rust's whole program after LTO, as LLVM's text.
    program: PathBuf,

    /// LLVM's relocatable BPF object before validation.
    object: PathBuf,
}

impl Artifacts {
    fn new(out: &Path) -> io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = out.join(format!(".bpf-{}-{id}", std::process::id()));
        fs::create_dir(&dir)?;
        Ok(Self {
            program: dir.join("program.ll"),
            object: dir.join("program.o"),
            dir,
        })
    }

    fn publish(&self, path: &Path, endian: &str) -> io::Result<()> {
        let mut header = [0; 64];
        fs::File::open(&self.object)?.read_exact(&mut header)?;
        let little = endian == "little";
        let word = |n: u16| {
            if little {
                n.to_le_bytes()
            } else {
                n.to_be_bytes()
            }
        };
        if !header.starts_with(b"\x7fELF\x02")
            || header[5] != if little { 1 } else { 2 }
            || header[6] != 1
            || header[16..18] != word(1)
            || header[18..20] != word(247)
            || header[52..54] != word(64)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a relocatable ELF64 BPF object in the selected byte order",
            ));
        }
        fs::rename(&self.object, path)
    }
}

impl Drop for Artifacts {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.program);
        let _ = fs::remove_file(&self.object);
        let _ = fs::remove_dir(&self.dir);
    }
}

/// Compile a locked Rust binary to `output/<binary>` outside a build
/// script. Use `"little"` or `"big"` for `endian`. The caller owns the
/// output directory and serializes writes to the same binary name.
///
/// The pinned nightly and its `rust-src` build a single optimized module.
/// LLVM `llc` needs the BPF backend and must understand the text that the
/// compiler's LLVM writes. Select a versioned binary with `RSL_BPF_LLC`.
/// No linker is invoked. Successful compilation checks the ELF header
/// only. Use `Image::bind` for offline linking before loading a program.
///
/// # Errors
///
/// Rejects invalid names or byte order. Returns I/O errors, compiler
/// failures and missing or mismatched artifacts. A failed compile leaves
/// any previous output untouched. Tool diagnostics go to stderr.
pub fn compile(
    directory: impl AsRef<Path>,
    binary: &str,
    toolchain: &str,
    endian: &str,
    output: impl AsRef<Path>,
) -> io::Result<PathBuf> {
    let (directory, output) = (directory.as_ref(), output.as_ref());
    emit(directory, binary, toolchain, endian, output, None)
}

/// Like [`compile`], with instructions that only newer kernels have.
///
/// # Errors
///
/// Those of [`compile`].
pub fn compile_for(
    cpu: Cpu,
    directory: impl AsRef<Path>,
    binary: &str,
    toolchain: &str,
    endian: &str,
    output: impl AsRef<Path>,
) -> io::Result<PathBuf> {
    let (directory, output) = (directory.as_ref(), output.as_ref());
    emit(directory, binary, toolchain, endian, output, Some(cpu))
}

fn emit(
    directory: &Path,
    binary: &str,
    toolchain: &str,
    endian: &str,
    output: &Path,
    cpu: Option<Cpu>,
) -> io::Result<PathBuf> {
    validate(binary)?;
    let target = target(endian)?;
    fs::create_dir_all(output)?;
    let out = output.canonicalize()?;
    let files = Artifacts::new(&out)?;
    let mut emit = std::ffi::OsString::from("--emit=llvm-ir=");
    emit.push(&files.program);

    // Fat LTO folds in Rust dependencies before llc turns the single module
    // into a BPF ELF.
    let status = Command::new("rustup")
        .current_dir(directory)
        .args([
            "run",
            toolchain,
            "cargo",
            "rustc",
            "--locked",
            "--release",
            "--bin",
            binary,
            "--target",
            target,
            "-Z",
            "build-std=core",
            "--target-dir",
        ])
        .arg(out.join(".bpf-target"))
        .args(["--", "-Zno-link"])
        .arg(emit)
        // A host cargo clippy sets a workspace wrapper tied to its own
        // sysroot. Let the separate kernel workspace select its own.
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env_remove("RUSTC")
        .env_remove("RUSTDOC")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTFLAGS")
        .env("CARGO_PROFILE_RELEASE_LTO", "fat")
        .env("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "1")
        .env("CARGO_PROFILE_RELEASE_DEBUG", "2")
        .env("CARGO_PROFILE_RELEASE_PANIC", "abort")
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "building {binary} for {target} failed with {status}"
        )));
    }

    let program = fs::read_to_string(&files.program)?;
    fs::write(&files.program, extend_returns(&program))?;

    // By default llc adds the address of a jump table to each entry, which
    // Linux refuses. Clang chooses the static model too.
    let llc = env::var_os("RSL_BPF_LLC").unwrap_or_else(|| "llc".into());
    let status = Command::new(&llc)
        .args(cpu.map(Cpu::argument))
        .args(["-relocation-model=static", "-filetype=obj", "-o"])
        .arg(&files.object)
        .arg(&files.program)
        .status()
        .map_err(|error| io::Error::new(error.kind(), format!("starting {llc:?}: {error}")))?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "compiling {binary} with {llc:?} failed with {status}"
        )));
    }
    let path = out.join(binary);
    files.publish(&path, endian)?;
    Ok(path)
}

/// Make callers extend the small integers that outside functions return.
///
/// Rust tells LLVM that such a function has filled the whole register. The
/// kernel's functions fill only as many bits as their result has, so a `false`
/// could count as true. Without the promise LLVM clears the rest, as it does
/// for C. Functions of the program itself keep it, since they do as it says.
fn extend_returns(program: &str) -> String {
    let mut text = String::with_capacity(program.len());
    for line in program.split_inclusive('\n') {
        // The attribute of a result stands before its type, perhaps with a
        // range between them, and that of a parameter after it.
        let mut rest = line;
        if line.starts_with("declare ") || line.starts_with("  ") {
            while let Some(at) = rest.find("ext ") {
                let (before, after) = rest.split_at(at + "ext ".len());
                let kept = ["zeroext ", "signext "]
                    .iter()
                    .find_map(|promise| before.strip_suffix(promise))
                    .filter(|_| starts_with_integer(after));
                text.push_str(kept.unwrap_or(before));
                rest = after;
            }
        }
        text.push_str(rest);
    }
    text
}

/// Whether LLVM text goes on with an integer type, such as `i8` or
/// `range(i8 0, 3) i8`.
fn starts_with_integer(text: &str) -> bool {
    let ranged = text
        .strip_prefix("range(")
        .and_then(|range| range.split_once(')'))
        .and_then(|(_, after)| after.strip_prefix(' '));
    ranged
        .unwrap_or(text)
        .strip_prefix('i')
        .is_some_and(|width| width.starts_with(|digit: char| digit.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callers_extend_small_results_of_outside_functions() {
        let program = "\
@text = constant [12 x i8] c\"zeroext i1 a\"
define noundef zeroext i1 @own(i1 noundef zeroext %flag) {
  %a = tail call noundef zeroext i1 @outside(i8 noundef signext %b, i1 zeroext true)
  %b = call signext i16 @other()
  %c = zext i1 %a to i64
  %d = call noundef zeroext range(i8 0, 3) i8 @kind(i8 zeroext range(i8 0, 3) %e, i8 signext %f)
}
declare noundef zeroext range(i8 0, 3) i8 @kind(i8 zeroext range(i8 0, 3), i8 signext)
declare noundef zeroext i1 @outside(i8 noundef signext, i1 zeroext)
declare signext i16 @other()
";
        let expected = "\
@text = constant [12 x i8] c\"zeroext i1 a\"
define noundef zeroext i1 @own(i1 noundef zeroext %flag) {
  %a = tail call noundef i1 @outside(i8 noundef signext %b, i1 zeroext true)
  %b = call i16 @other()
  %c = zext i1 %a to i64
  %d = call noundef range(i8 0, 3) i8 @kind(i8 zeroext range(i8 0, 3) %e, i8 signext %f)
}
declare noundef range(i8 0, 3) i8 @kind(i8 zeroext range(i8 0, 3), i8 signext)
declare noundef i1 @outside(i8 noundef signext, i1 zeroext)
declare i16 @other()
";
        assert_eq!(extend_returns(program), expected);
    }

    #[test]
    fn a_failed_build_cannot_replace_a_good_object_or_reuse_an_earlier_result() {
        let out = tempfile::tempdir().unwrap();
        let published = out.path().join("probe");
        fs::write(&published, b"previous").unwrap();
        let files = Artifacts::new(out.path()).unwrap();
        let second = Artifacts::new(out.path()).unwrap();
        assert_ne!(files.dir, second.dir);
        let mut bytes = [0; 64];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x02\x01");
        bytes[16..18].copy_from_slice(&1u16.to_be_bytes());
        bytes[18..20].copy_from_slice(&247u16.to_be_bytes());
        bytes[52..54].copy_from_slice(&64u16.to_be_bytes());
        fs::write(&files.object, &bytes[..20]).unwrap();
        assert!(files.publish(&published, "big").is_err());
        fs::write(&files.object, bytes).unwrap();
        assert!(files.publish(&published, "little").is_err());
        assert!(second.publish(&published, "big").is_err());
        assert_eq!(fs::read(&published).unwrap(), b"previous");
        files.publish(&published, "big").unwrap();
        assert_eq!(fs::read(&published).unwrap(), bytes);
        drop((files, second));
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 1);
    }

    #[test]
    fn track_custom_targets_and_sibling_modules_without_watching_build_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["kernel.rs", "Cargo.toml", "adjacent.rs"] {
            std::fs::write(root.join(name), "").unwrap();
        }
        for folder in ["programs", "target", ".git", "outer-target"] {
            std::fs::create_dir(root.join(folder)).unwrap();
        }
        let mut directives = Vec::new();
        watch(root, &root.join("outer-target/out"), &mut directives).unwrap();
        let directives = String::from_utf8(directives).unwrap();
        let mut tracked: Vec<_> = directives.lines().collect();
        tracked.sort_unstable();
        assert_eq!(
            tracked,
            ["Cargo.toml", "adjacent.rs", "kernel.rs", "programs"]
                .map(|s| format!("cargo:rerun-if-changed={}", root.join(s).display()))
        );
    }

    #[test]
    fn select_the_target_and_keep_output_in_cargos_directory() {
        assert_eq!(target("little").unwrap(), "bpfel-unknown-none");
        assert_eq!(target("big").unwrap(), "bpfeb-unknown-none");
        assert!(target("native").is_err());
        assert!(validate("latency-kernel_1").is_ok());
        for bad in ["", ".", "../foo", "/bin", "-flag", "evil\nline"] {
            assert!(validate(bad).is_err());
        }
    }
}
