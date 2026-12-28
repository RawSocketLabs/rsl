//! Permission to use BPF inside a user namespace.

use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;

use crate::sys;
use crate::uapi::{AttachType, Command, MapType, ProgramType};

/// Permission from the host to use parts of BPF in a user namespace, such as
/// that of a container.
///
/// Capabilities of a user namespace do not count for BPF. Whoever manages the
/// container can mount a BPF file system for it that names the commands, maps
/// and programs it may use. A process in the container makes a token from that
/// file system and gives it to [`Prepared::token`](crate::image::Prepared::token).
/// It still needs the capabilities themselves, in its own namespace: `CAP_BPF`,
/// for many programs `CAP_PERFMON` or `CAP_NET_ADMIN`, and `CAP_SYS_ADMIN` to
/// reuse pinned maps with timers, locks or pointers and to open the types of
/// modules.
///
/// Needs Linux 6.9.
///
/// ```no_run
/// use rsl_ebpf::{image::Prepared, loader::{Object, Token}};
/// # fn load(mut plan: Prepared<'_>) -> Result<Object, Box<dyn std::error::Error>> {
/// let token = Token::create("/sys/fs/bpf")?;
/// let object = plan.token(token).load()?;
/// # Ok(object) }
/// ```
#[derive(Clone, Debug)]
pub struct Token(Arc<OwnedFd>);

impl Token {
    /// Make a token from the mount point of a BPF file system.
    ///
    /// # Errors
    ///
    /// Returns `PermissionDenied` if the file system belongs to another user
    /// namespace or the process has no `CAP_BPF` in its own, `NotFound` if
    /// there is no such path or the file system permits nothing, `Unsupported` in the initial user
    /// namespace, and `InvalidInput` if the path is not the root of a BPF file
    /// system or Linux is too old.
    pub fn create(bpffs: impl AsRef<Path>) -> io::Result<Self> {
        let root = File::open(bpffs)?;
        sys::token(root.as_fd())
            .map(|token| Self(Arc::new(token)))
            .map_err(explain)
    }

    /// What the host allows with this token. Needs procfs.
    ///
    /// # Errors
    ///
    /// Returns the error of reading `/proc/self/fdinfo`.
    pub fn permissions(&self) -> io::Result<Permissions> {
        read(self.as_fd())
    }
}

impl AsFd for Token {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Use a token that another process of this user namespace made, for example
/// one that came over a Unix socket. Needs procfs.
impl TryFrom<OwnedFd> for Token {
    type Error = io::Error;

    /// Refuses a descriptor of anything else.
    fn try_from(fd: OwnedFd) -> io::Result<Self> {
        read(fd.as_fd())?;
        Ok(Self(Arc::new(fd)))
    }
}

/// Say what the kernel means by its error number.
fn explain(error: io::Error) -> io::Error {
    let (kind, reason) = match error.raw_os_error() {
        Some(libc::EPERM) => (
            ErrorKind::PermissionDenied,
            "a token needs CAP_BPF and a BPF file system of the same user namespace",
        ),
        Some(libc::ENOENT) => (
            ErrorKind::NotFound,
            "this BPF file system permits nothing, so there is no token",
        ),
        Some(libc::EOPNOTSUPP) => (
            ErrorKind::Unsupported,
            "there are no tokens in the initial user namespace",
        ),
        Some(libc::EINVAL) => (
            ErrorKind::InvalidInput,
            "a token needs Linux 6.9 and the mount point of a BPF file system",
        ),
        _ => return error,
    };
    io::Error::new(kind, reason)
}

fn read(fd: BorrowedFd<'_>) -> io::Result<Permissions> {
    let lines = fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()))?;
    Permissions::parse(&lines)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "the descriptor is not a BPF token"))
}

/// What a [`Token`] allows. Linux ignores the token for everything else, and
/// the normal capabilities decide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permissions {
    /// One bit for each [`Command`].
    commands: u64,

    /// One bit for each [`MapType`].
    maps: u64,

    /// One bit for each [`ProgramType`].
    programs: u64,

    /// One bit for each [`AttachType`].
    attachments: u64,
}

impl Permissions {
    /// Whether this command may be used.
    #[must_use]
    pub fn command(&self, command: Command) -> bool {
        has(self.commands, command.number())
    }

    /// Whether maps of this kind may be created. That also takes
    /// [`Command::MapCreate`].
    #[must_use]
    pub fn map(&self, kind: MapType) -> bool {
        has(self.maps, kind.number())
    }

    /// Whether programs of this kind may be loaded for this place. That also
    /// takes [`Command::ProgLoad`].
    ///
    /// For a kind that has no attach type, such as a kprobe, Linux checks the
    /// one with the number 0, [`AttachType::CgroupInetIngress`].
    #[must_use]
    pub fn program(&self, kind: ProgramType, place: AttachType) -> bool {
        has(self.programs, kind.number()) && has(self.attachments, place.number())
    }

    /// Read the lines that Linux shows for a token.
    fn parse(lines: &str) -> Option<Self> {
        let mask = |name: &str| {
            let value = lines
                .lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?
                .trim();
            if value == "any" {
                return Some(u64::MAX);
            }
            u64::from_str_radix(value.strip_prefix("0x")?, 16).ok()
        };
        Some(Self {
            commands: mask("allowed_cmds")?,
            maps: mask("allowed_maps")?,
            programs: mask("allowed_progs")?,
            attachments: mask("allowed_attachs")?,
        })
    }
}

const fn has(mask: u64, number: u32) -> bool {
    number < u64::BITS && mask & (1 << number) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Linux 7.3 shows a token that allows all commands.
    const LINES: &str = "pos:\t0\nflags:\t02000002\nmnt_id:\t30\nino:\t5\n\
        allowed_cmds:\tany\nallowed_maps:\t0x2\nallowed_progs:\t0x40\n\
        allowed_attachs:\t0x2000000000\n";

    #[test]
    fn permissions_come_from_the_masks() {
        let allowed = Permissions::parse(LINES).unwrap();
        assert!(allowed.command(Command::MapCreate));
        assert!(allowed.command(Command::ProgLoad));
        assert!(allowed.map(MapType::Hash));
        assert!(!allowed.map(MapType::Array));
        assert!(allowed.program(ProgramType::Xdp, AttachType::Xdp));
        assert!(!allowed.program(ProgramType::Xdp, AttachType::CgroupInetIngress));
        assert!(!allowed.program(ProgramType::KProbe, AttachType::Xdp));
    }

    #[test]
    fn other_descriptors_are_no_token() {
        assert_eq!(Permissions::parse("pos:\t0\nflags:\t02\n"), None);
        let one_missing = LINES.replace("allowed_progs", "progs");
        assert_eq!(Permissions::parse(&one_missing), None);
        let odd = LINES.replace("0x40", "some");
        assert_eq!(Permissions::parse(&odd), None);

        let file = File::open("/proc/self/status").unwrap();
        let error = Token::try_from(OwnedFd::from(file)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }
}
