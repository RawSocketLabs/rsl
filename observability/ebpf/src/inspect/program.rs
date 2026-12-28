//! What Linux tells about one program.

use std::fs::{self, File};
use std::io::{self, Read};
use std::iter;
use std::num::{NonZeroU32, NonZeroU64};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::time::Duration;

use btf::Btf;

use super::Stats;
use crate::Stream;
use crate::loader::MapData;
use crate::program::ProgramFd;
use crate::sys::query::{self, Code};
use crate::sys::{self, Buffer, types};
use crate::uapi::ProgramType;

/// What Linux tells about one program.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ProgramInfo {
    /// ID while the program is loaded.
    pub id: u32,

    /// Kind of program, or `None` for one newer than this crate.
    pub kind: Option<ProgramType>,

    /// The first 15 bytes of its name.
    pub name: String,

    /// Digest of its instructions, the same for the same code.
    pub tag: [u8; 8],

    /// When it was loaded, as time since the system started. This includes
    /// time in which the system slept.
    pub loaded: Duration,

    /// User who loaded it.
    pub user: u32,

    /// IDs of the maps that it uses. This includes the maps behind `static`
    /// items.
    pub maps: Vec<u32>,

    /// The only interface that it can run on, for a program in hardware.
    /// `None` also if this process lacks `CAP_BPF`.
    pub interface: Option<NonZeroU32>,

    /// The network namespace of that interface. `None` also if this process
    /// lacks `CAP_BPF`.
    pub namespace: Option<Namespace>,

    /// Its license is compatible with the GPL.
    pub gpl: bool,

    /// ID of its type information, for [`types`](super::types).
    pub types: Option<NonZeroU32>,

    /// The function that it was loaded for. `None` if there is none, or if this
    /// process lacks `CAP_BPF`.
    pub target: Option<Target>,

    /// Instructions that the verifier looked at, zero before Linux 5.16.
    pub verified_instructions: u32,
}

/// A network namespace, as the file that stands for it. Compare it with
/// [`MetadataExt::dev`](std::os::unix::fs::MetadataExt::dev) and `ino` of
/// `/proc/self/ns/net` to learn whether it is your own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Namespace {
    /// Number of the file system with the file.
    pub device: u64,

    /// Number of the file.
    pub inode: u64,
}

impl Namespace {
    /// Read the two numbers from information of Linux. Both are zero for
    /// anything that is not in hardware.
    pub(super) fn read<const N: usize>(info: &Buffer<N>, at: usize) -> Option<Self> {
        let (device, inode) = (info.wide(at), info.wide(at + 8));
        (inode != 0).then_some(Self { device, inode })
    }

    /// The namespace of the calling thread.
    pub(crate) fn current() -> io::Result<Self> {
        let file = fs::metadata("/proc/thread-self/ns/net")?;
        Ok(Self {
            device: file.dev(),
            inode: file.ino(),
        })
    }
}

/// A function that a program was loaded for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target {
    /// ID of the type information with the function. It belongs to the kernel,
    /// a module or another program.
    pub types: u32,

    /// Type ID of the function, or of the tracepoint.
    pub id: u32,
}

/// Where instructions of a program come from.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct SourceLine {
    /// Index of the first of these instructions in
    /// [`translated`](ProgramFd::translated).
    pub instruction: u32,

    /// Address of their native code. `None` if Linux hides it, or interprets
    /// the program.
    pub address: Option<NonZeroU64>,

    /// Path of the file, as the compiler saw it.
    pub file: String,

    /// Number of the line, from one, or zero for code without a line.
    pub line: u32,

    /// Number of the column, from one, or zero if unknown.
    pub column: u32,

    /// The line itself, or nothing if the compiler had no access to the file.
    pub text: String,
}

/// One function of a loaded program. The first one is the program itself.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct LoadedFunction {
    /// Name in the type information of the program. In a stack trace, Linux
    /// shows `bpf_prog_`, a digest and this name.
    pub name: Option<String>,

    /// Index of its first instruction in
    /// [`translated`](ProgramFd::translated), if the program was loaded with
    /// type information.
    pub instruction: Option<u32>,

    /// Address of its native code. `None` if Linux hides it, or interprets
    /// the program.
    pub address: Option<NonZeroU64>,

    /// Bytes of native code, zero if Linux hides them or interprets the
    /// program.
    pub size: u32,

    /// Digest of its instructions. Stack traces show this one, except for the
    /// first function, where they show [`ProgramInfo::tag`].
    pub tag: [u8; 8],
}

/// Most bytes of names to copy for one program. Many records can refer to one
/// long name, so the size of the type information is no bound.
const MAX_NAMES: usize = 64 << 20;

/// Read records with the names of the type information that they refer to.
fn source(records: &[([u32; 4], u64)], types: &[u8]) -> io::Result<Vec<SourceLine>> {
    let word = |at: usize| Some(u32::from_ne_bytes(*types.get(at..)?.first_chunk()?) as usize);
    let names = || {
        types
            .get(word(4)?.checked_add(word(16)?)?..)?
            .get(..word(20)?)
    };
    let names = names().ok_or_else(|| sys::invalid("type information of a program"))?;
    let mut left = MAX_NAMES;
    let mut name = |at: u32| -> io::Result<String> {
        // Look no further than what is left, or the time has no bound.
        let rest = names.get(at as usize..).unwrap_or_default();
        let end = rest.iter().take(left + 1).position(|&b| b == 0);
        let end = end.unwrap_or(rest.len());
        left = left
            .checked_sub(end)
            .ok_or_else(|| sys::invalid("too much text in the source of a program"))?;
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    };
    let line = |&([instruction, file, text, place], address): &([u32; 4], u64)| {
        Ok(SourceLine {
            instruction,
            address: NonZeroU64::new(address),
            file: name(file)?,
            line: place >> 10,
            column: place & 0x3ff,
            text: name(text)?,
        })
    };
    records.iter().map(line).collect()
}

/// Size of `struct bpf_prog_info` without its last padding.
const SIZE: usize = 232;

/// Statistics of a program, from its information.
pub(super) fn stats(info: &Buffer<SIZE>, written: u32) -> Stats {
    Stats {
        id: info.word(4),
        runtime: Duration::from_nanos(info.wide(192)),
        runs: info.wide(200),
        recursion_misses: (written >= 216).then(|| info.wide(208)),
    }
}

fn describe(info: &Buffer<SIZE>, maps: Vec<u32>) -> ProgramInfo {
    let name = info.0[64..80].split(|&b| b == 0).next().unwrap_or_default();
    ProgramInfo {
        id: info.word(4),
        kind: ProgramType::from_number(info.word(0)),
        name: String::from_utf8_lossy(name).into_owned(),
        tag: info.0[8..16].try_into().expect("eight bytes"),
        loaded: Duration::from_nanos(info.wide(40)),
        user: info.word(48),
        maps,
        interface: NonZeroU32::new(info.word(80)),
        namespace: Namespace::read(info, 88),
        // One bit, whose place in the word depends on the byte order.
        gpl: info.word(84) != 0,
        types: NonZeroU32::new(info.word(128)),
        target: (info.word(224) != 0).then(|| Target {
            types: info.word(220),
            id: info.word(224),
        }),
        verified_instructions: info.word(216),
    }
}

impl ProgramFd {
    /// What Linux tells about this program.
    ///
    /// # Errors
    ///
    /// Returns kernel or short-information errors.
    pub fn info(&self) -> io::Result<ProgramInfo> {
        let (info, _) = sys::info::<SIZE>(self.as_fd(), 208)?;
        Ok(describe(&info, query::maps(self.as_fd())?))
    }

    /// How often and how long this program ran while someone
    /// [measured](super::measure_runtime).
    ///
    /// # Errors
    ///
    /// Returns kernel or short-information errors.
    pub fn stats(&self) -> io::Result<Stats> {
        let (info, written) = sys::info::<SIZE>(self.as_fd(), 208)?;
        Ok(stats(&info, written))
    }

    /// Take text that this program wrote with
    /// [`output!`](macro@crate::output), or that Linux wrote about it. Needs
    /// Linux 6.17.
    ///
    /// Reading removes the text, so two readers each get a part of it. A read
    /// of zero bytes means that there is nothing now. Text can be any bytes:
    ///
    /// ```no_run
    /// use std::io::Read;
    ///
    /// use rsl_ebpf::Stream;
    /// # fn show(program: &rsl_ebpf::program::ProgramFd) -> std::io::Result<()> {
    /// let mut bytes = Vec::new();
    /// program.output(Stream::Errors).read_to_end(&mut bytes)?;
    /// eprint!("{}", String::from_utf8_lossy(&bytes));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub const fn output(&self, stream: Stream) -> Output<'_> {
        Output {
            program: self,
            stream,
        }
    }

    /// Open what the program writes as a file, so that a thread can wait for
    /// the next text. [`output`](Self::output) never waits.
    ///
    /// Reading blocks until there is text. It ends with zero bytes once the
    /// program is gone and all text was read. The program stays for as long as
    /// anything holds it, which includes `self`, a link and a pin. All readers
    /// of a program share its text, so each part reaches one of them.
    ///
    /// ```no_run
    /// use std::io::{BufRead, BufReader};
    ///
    /// use rsl_ebpf::Stream;
    /// # fn show(program: &rsl_ebpf::program::ProgramFd) -> std::io::Result<()> {
    /// for line in BufReader::new(program.follow(Stream::Errors)?).lines() {
    ///     eprintln!("{}", line?);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns kernel errors. Needs Linux 7.4 and `CAP_PERFMON`.
    pub fn follow(&self, stream: Stream) -> io::Result<File> {
        query::open_stream(self.as_fd(), stream as u32, true).map(File::from)
    }

    /// [`follow`](Self::follow) for `poll`, `epoll` or an async runtime:
    /// reading reports `WouldBlock` while there is no text.
    ///
    /// The file is readable when there is text and hung up when the program is
    /// gone.
    ///
    /// # Errors
    ///
    /// As for [`follow`](Self::follow).
    pub fn follow_nonblocking(&self, stream: Stream) -> io::Result<File> {
        query::open_stream(self.as_fd(), stream as u32, false).map(File::from)
    }

    /// Keep a map for as long as this program is loaded, although the program
    /// does not use it. The map can then be found through
    /// [`ProgramInfo::maps`]. Repeating this changes nothing.
    ///
    /// An array of programs still loses its entries when its last descriptor
    /// and pin are gone.
    ///
    /// # Errors
    ///
    /// Returns kernel errors.
    pub fn bind_map(&self, map: &MapData) -> io::Result<()> {
        query::bind_map(self.as_fd(), map.as_fd())
    }

    /// The BPF instructions after the verifier changed them, 8 bytes each.
    ///
    /// # Errors
    ///
    /// Reports `PermissionDenied` if the kernel hides them. They need
    /// `CAP_BPF`, and hardened ones also need the right to see addresses.
    pub fn translated(&self) -> io::Result<Vec<u8>> {
        query::code(self.as_fd(), Code::Translated)
    }

    /// The source of [`translated`](Self::translated), in the order of the
    /// instructions. This is empty for a program that was loaded without it.
    ///
    /// ```no_run
    /// # fn show(program: &rsl_ebpf::program::ProgramFd) -> std::io::Result<()> {
    /// for line in program.lines()? {
    ///     println!("{:4} {}:{} {}", line.instruction, line.file, line.line, line.text);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Reports `InvalidInput` for more than 64 MiB of text, and
    /// `PermissionDenied` without `CAP_BPF`, or without
    /// `CAP_SYS_ADMIN`, which opening the type information needs.
    pub fn lines(&self) -> io::Result<Vec<SourceLine>> {
        let records = query::lines(self.as_fd())?;
        let (info, _) = sys::info::<SIZE>(self.as_fd(), 208)?;
        match NonZeroU32::new(info.word(128)) {
            Some(id) if !records.is_empty() => {
                source(&records, &types::read(types::by_id(id, None)?.as_fd())?)
            }
            _ => Ok(Vec::new()),
        }
    }

    /// The functions of this program, with the addresses of their native code.
    /// A profiler needs these to name an address in a stack. Of a program that
    /// Linux interprets, this lists only the first.
    ///
    /// ```no_run
    /// # fn show(program: &rsl_ebpf::program::ProgramFd) -> std::io::Result<()> {
    /// for function in program.functions()? {
    ///     println!("{:x?} {:6} {:?}", function.address, function.size, function.name);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Reports `PermissionDenied` without `CAP_BPF`, or without
    /// `CAP_SYS_ADMIN`, which opening the type information needs. Without the
    /// right to see addresses, only those and the sizes are missing.
    pub fn functions(&self) -> io::Result<Vec<LoadedFunction>> {
        let found = query::functions(self.as_fd())?;
        let (info, _) = sys::info::<SIZE>(self.as_fd(), 208)?;
        let types = match NonZeroU32::new(info.word(128)) {
            Some(id) if !found.records.is_empty() => types::read(types::by_id(id, None)?.as_fd())?,
            _ => Vec::new(),
        };

        // Another application's types can have kinds that this crate does not
        // know. Its functions then have no names.
        let types = Btf::parse(&types).ok();
        let name = |id| {
            let types = types.as_ref()?;
            let offset = types.definition_by_id(id).ok()?.name_offset();
            Some(String::from_utf8_lossy(types.string_at(offset)?).into_owned())
        };
        let records = found
            .records
            .into_iter()
            .map(Some)
            .chain(iter::repeat(None));
        let code = found.addresses.into_iter().zip(found.sizes).zip(found.tags);
        let function = |(((address, size), tag), record): (((u64, u32), _), Option<[u32; 2]>)| {
            LoadedFunction {
                name: record.and_then(|[_, id]| name(id)),
                instruction: record.map(|[at, _]| at),
                // An interpreted program has the address of the interpreter.
                address: NonZeroU64::new(address).filter(|_| size != 0),
                size,
                tag,
            }
        };
        Ok(code.zip(records).map(function).collect())
    }

    /// The instructions of the processor, all functions one after the other.
    /// This is empty if the kernel interprets the program.
    ///
    /// # Errors
    ///
    /// Reports `PermissionDenied` if the kernel hides them. They need
    /// `CAP_BPF` and the right to see addresses.
    pub fn native(&self) -> io::Result<Vec<u8>> {
        query::code(self.as_fd(), Code::Native)
    }
}

/// Text from a program, see [`ProgramFd::output`].
#[derive(Clone, Copy, Debug)]
pub struct Output<'a> {
    /// The program that wrote it.
    program: &'a ProgramFd,

    /// Which of its texts.
    stream: Stream,
}

impl Read for Output<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        query::read_stream(self.program.as_fd(), self.stream as u32, buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_in_many_records_is_refused() {
        let size = 1u32 << 20;
        let mut types = vec![0; 24];
        types[4..8].copy_from_slice(&24u32.to_ne_bytes());
        types[20..24].copy_from_slice(&size.to_ne_bytes());
        types.resize(24 + size as usize, b'x');
        types[24] = 0;
        assert_eq!(source(&[([0, 1, 0, 0], 0); 64], &types).unwrap().len(), 64);
        let error = source(&[([0, 1, 0, 0], 0); 65], &types).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn records_of_lines_refer_to_names_of_the_types() {
        let mut types = vec![0; 24];
        types[4..8].copy_from_slice(&24u32.to_ne_bytes());
        types[16..20].copy_from_slice(&4u32.to_ne_bytes());
        types[20..24].copy_from_slice(&15u32.to_ne_bytes());
        types.extend([0xff; 4]);
        types.extend(b"\0main.rs\0a + b\0");
        let lines = source(
            &[
                ([3, 1, 9, 7 << 10 | 5], 0xff00),
                ([4, 1, 0, 0], 0),
                ([5, 99, 0, 0], 0),
            ],
            &types,
        );
        let lines = lines.unwrap();
        let expected = SourceLine {
            instruction: 3,
            address: NonZeroU64::new(0xff00),
            file: "main.rs".into(),
            line: 7,
            column: 5,
            text: "a + b".into(),
        };
        assert_eq!(lines[0], expected);
        assert_eq!((lines[1].line, lines[1].text.as_str()), (0, ""));
        assert_eq!(lines[2].file, "", "an offset behind the names");
        types.truncate(30);
        assert!(source(&[], &types).is_err());
    }

    #[test]
    fn a_program_is_described_from_its_fields() {
        let mut info = Buffer([0; SIZE]);
        let mut put = |at: usize, value: u32| {
            info.0[at..at + 4].copy_from_slice(&value.to_ne_bytes());
        };
        put(0, 6);
        put(4, 12);
        put(48, 1000);
        put(84, 1);
        put(128, 77);
        put(216, 500);
        put(220, 1);
        put(224, 90);
        info.0[8..16].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        info.0[40..48].copy_from_slice(&5_000_000_000u64.to_ne_bytes());
        info.0[64..68].copy_from_slice(b"drop");
        info.0[200..208].copy_from_slice(&3u64.to_ne_bytes());

        let seen = describe(&info, vec![4]);
        assert_eq!((seen.id, seen.kind), (12, Some(ProgramType::Xdp)));
        assert_eq!(
            (seen.name.as_str(), seen.user, seen.gpl),
            ("drop", 1000, true)
        );
        assert_eq!(seen.tag, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(seen.loaded, Duration::from_secs(5));
        assert_eq!((seen.maps, seen.interface), (vec![4], None));
        assert_eq!(seen.types, NonZeroU32::new(77));
        assert_eq!(seen.target, Some(Target { types: 1, id: 90 }));
        assert_eq!(seen.verified_instructions, 500);

        assert_eq!(stats(&info, 215).recursion_misses, None);
        assert_eq!(stats(&info, 216).recursion_misses, Some(0));
        assert_eq!(stats(&info, 216).runs, 3);
    }
}
