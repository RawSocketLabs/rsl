//! What Linux tells about one program.

use std::io::{self, Read};
use std::num::NonZeroU32;
use std::os::fd::AsFd;
use std::time::Duration;

use super::Stats;
use crate::Stream;
use crate::loader::MapData;
use crate::program::ProgramFd;
use crate::sys::query::{self, Code};
use crate::sys::{self, Buffer};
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
    pub interface: Option<NonZeroU32>,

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

/// A function that a program was loaded for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target {
    /// ID of the type information with the function. It belongs to the kernel,
    /// a module or another program.
    pub types: u32,

    /// Type ID of the function, or of the tracepoint.
    pub id: u32,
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
