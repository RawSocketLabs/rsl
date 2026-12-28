//! Choices that go with an attachment, apart from where it is.

use std::num::NonZeroU32;
use std::os::fd::{AsFd, BorrowedFd};

use super::{Link, ProgramError, ProgramFd};
use crate::image::Place;
use crate::sys::link::Neighbour;

/// An attached program that fixes a position in a chain.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Anchor<'a> {
    /// The program behind this link.
    Link(&'a Link),

    /// This program, wherever it is in the chain. A cgroup takes only
    /// [`Self::Link`].
    Program(&'a ProgramFd),
}

/// Place in a chain of programs that run one after the other.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub enum Position<'a> {
    /// After all programs that are attached now.
    #[default]
    Last,

    /// Before all programs that are attached now.
    First,

    /// Directly before another program.
    Before(Anchor<'a>),

    /// Directly after another program.
    After(Anchor<'a>),
}

/// Which members of a cgroup tree an iterator visits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
#[repr(u32)]
pub enum CgroupOrder {
    /// Only the named cgroup.
    Itself = 1,

    /// The cgroup and its descendants, parents first.
    ParentsFirst = 2,

    /// The cgroup and its descendants, children first.
    ChildrenFirst = 3,

    /// The cgroup and its ancestors, up to the root.
    Ancestors = 4,

    /// Only the direct children of the cgroup.
    Children = 5,
}

/// Restriction of an iterator to some of its objects.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Walk<'a> {
    /// The elements of one map, for the iterators over map elements and
    /// over sockets in a map.
    Map(BorrowedFd<'a>),

    /// Part of a cgroup tree.
    Cgroup(BorrowedFd<'a>, CgroupOrder),

    /// One thread, for the iterators over tasks, their files and their memory.
    ///
    /// If one read does not take the whole list of its areas of memory
    /// (`task_vma`), Linux 7.3 and 7.4 repeat the last ones forever. Use
    /// [`Self::Process`], or stop at an address that is not higher than the
    /// one before.
    Thread(NonZeroU32),

    /// All threads of one process.
    Process(NonZeroU32),

    /// The process behind a `pidfd`.
    ProcessFd(BorrowedFd<'a>),
}

impl Walk<'_> {
    /// Does the iterator with this name read such a restriction? The kernel
    /// ignores it silently for the others.
    pub(super) fn suits(self, iterator: &str) -> bool {
        match self {
            Self::Map(_) => matches!(iterator, "bpf_map_elem" | "bpf_sk_storage_map" | "sockmap"),
            Self::Cgroup(..) => iterator == "cgroup",
            Self::Thread(_) | Self::Process(_) | Self::ProcessFd(_) => {
                matches!(iterator, "task" | "task_file" | "task_vma")
            }
        }
    }

    /// `union bpf_iter_link_info` in native words.
    pub(super) fn encode(self) -> [u32; 4] {
        let fd = |fd: BorrowedFd<'_>| {
            use std::os::fd::AsRawFd;
            u32::try_from(fd.as_raw_fd()).expect("live descriptor")
        };
        match self {
            Self::Map(map) => [fd(map), 0, 0, 0],
            Self::Cgroup(group, order) => [order as u32, fd(group), 0, 0],
            Self::Thread(id) => [id.get(), 0, 0, 0],
            Self::Process(id) => [0, id.get(), 0, 0],
            Self::ProcessFd(process) => [0, 0, fd(process), 0],
        }
    }
}

/// Choices for [`super::Hook::attach_with`]. The default attaches like
/// [`super::Hook::attach`]. A choice that the target does not have is an
/// error, so none is lost silently.
///
/// ```no_run
/// # use rsl_ebpf::program::{AttachOptions, Hook, Link, Position, Program, ProgramError};
/// # fn first(index: std::num::NonZeroU32, program: &Program) -> Result<Link, ProgramError> {
/// let options = AttachOptions::new().position(Position::First);
/// Hook::Tcx(index).attach_with(program, &options)
/// # }
/// ```
#[derive(Clone, Copy, Debug, Default)]
pub struct AttachOptions<'a> {
    /// Value for a single target.
    pub(super) cookie: u64,

    /// Values for several targets.
    pub(super) cookies: &'a [u64],

    /// Where to insert into a chain.
    position: Position<'a>,

    /// State that the chain must still have.
    revision: u64,

    /// Run before the programs of descendant cgroups.
    preorder: bool,

    /// Part of the objects of an iterator.
    pub(super) walk: Option<Walk<'a>>,
}

impl<'a> AttachOptions<'a> {
    /// No choices.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cookie: 0,
            cookies: &[],
            position: Position::Last,
            revision: 0,
            preorder: false,
            walk: None,
        }
    }

    /// Give the program a value that tells this attachment from others. It
    /// reads the value with `bpf_get_attach_cookie`.
    #[must_use]
    pub const fn cookie(mut self, cookie: u64) -> Self {
        self.cookie = cookie;
        self
    }

    /// Give each target of a hook with several targets its own value, in the
    /// order of the targets.
    #[must_use]
    pub const fn cookies(mut self, cookies: &'a [u64]) -> Self {
        self.cookies = cookies;
        self
    }

    /// Choose the place in a TCX, netkit or cgroup chain.
    #[must_use]
    pub const fn position(mut self, position: Position<'a>) -> Self {
        self.position = position;
        self
    }

    /// Attach only if the chain still has this revision. A change since then
    /// gives `ESTALE`.
    #[must_use]
    pub const fn revision(mut self, revision: u64) -> Self {
        self.revision = revision;
        self
    }

    /// Run before the programs of descendant cgroups, not after them.
    #[must_use]
    pub const fn preorder(mut self) -> Self {
        self.preorder = true;
        self
    }

    /// Restrict an iterator to some objects.
    #[must_use]
    pub const fn walk(mut self, walk: Walk<'a>) -> Self {
        self.walk = Some(walk);
        self
    }

    /// Refuse a choice that this sort of place would ignore.
    pub(super) fn check(&self, place: Place) -> Result<(), ProgramError> {
        let one = matches!(
            place,
            Place::Function
                | Place::TypedTracePoint
                | Place::SecurityHook
                | Place::TracePoint
                | Place::RawTracePoint
                | Place::KernelProbe
                | Place::UserProbe
                | Place::Counter
        );
        let several = matches!(
            place,
            Place::Functions | Place::KernelProbes | Place::UserProbes
        );
        let cgroup = matches!(place, Place::Cgroup | Place::CgroupSecurityHook);
        let chain = cgroup || matches!(place, Place::TrafficControl | Place::Netkit);
        let ordered = self.revision != 0 || !matches!(self.position, Position::Last);

        // The kernel looks for a cgroup's program only among those without a
        // link, and every attachment here has one.
        let by_program = matches!(
            self.position,
            Position::Before(Anchor::Program(_)) | Position::After(Anchor::Program(_))
        );
        let refused = [
            ("cookie", self.cookie != 0 && !one),
            ("cookies", !self.cookies.is_empty() && !several),
            ("position or revision", ordered && !chain),
            ("position next to a program", by_program && cgroup),
            ("preorder", self.preorder && !cgroup),
            ("walk", self.walk.is_some() && place != Place::Iterator),
        ];
        refused
            .into_iter()
            .find(|(_, refused)| *refused)
            .map_or(Ok(()), |(name, _)| Err(ProgramError::Choice(name)))
    }

    /// Flags and neighbour of an ordered chain.
    pub(super) fn chain(&self) -> (u32, Neighbour<'a>, u64) {
        const PREORDER: u32 = 1 << 6;
        const BEFORE: u32 = 1 << 3;
        const AFTER: u32 = 1 << 4;
        const LINK: u32 = 1 << 13;
        let (side, anchor) = match self.position {
            Position::Last => (0, None),
            Position::First => (BEFORE, None),
            Position::Before(anchor) => (BEFORE, Some(anchor)),
            Position::After(anchor) => (AFTER, Some(anchor)),
        };
        let (kind, neighbour) = match anchor {
            None => (0, Neighbour::None),
            Some(Anchor::Link(link)) => (LINK, Neighbour::Descriptor(link.as_fd())),
            Some(Anchor::Program(program)) => (0, Neighbour::Descriptor(program.as_fd())),
        };
        let preorder = if self.preorder { PREORDER } else { 0 };
        (side | kind | preorder, neighbour, self.revision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_is_refused_where_the_kernel_would_ignore_it() {
        let cookie = AttachOptions::new().cookie(1);
        assert!(cookie.check(Place::KernelProbe).is_ok());
        assert!(cookie.check(Place::Receive).is_err());
        assert!(cookie.check(Place::KernelProbes).is_err());
        assert!(cookie.check(Place::Extension).is_err());
        let first = AttachOptions::new().position(Position::First);
        assert!(first.check(Place::TrafficControl).is_ok());
        assert!(first.check(Place::Namespace).is_err());
        assert!(
            AttachOptions::new()
                .preorder()
                .check(Place::Netkit)
                .is_err()
        );
        assert!(AttachOptions::new().check(Place::Infrared).is_ok());
        assert_eq!(first.chain().0, 1 << 3);
        assert_eq!(AttachOptions::new().preorder().chain().0, 1 << 6);
    }

    #[test]
    fn a_walk_belongs_to_the_iterators_that_read_it() {
        let file = std::fs::File::open(".").unwrap();
        let thread = Walk::Thread(NonZeroU32::MIN);
        assert!(thread.suits("task_vma") && !thread.suits("bpf_map"));
        assert!(Walk::Map(file.as_fd()).suits("sockmap"));
        assert!(!Walk::Map(file.as_fd()).suits("bpf_map"));
        let group = Walk::Cgroup(file.as_fd(), CgroupOrder::Itself);
        assert!(group.suits("cgroup") && !group.suits("task"));
        assert_eq!(thread.encode(), [1, 0, 0, 0]);
    }
}
