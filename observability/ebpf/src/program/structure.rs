//! Structures of kernel callbacks: their registration and replacement.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::sync::{Mutex, PoisonError};

use btf::Btf;

use super::hook::{chain, origin};
use super::{AttachOptions, Link, Origin, Program, ProgramError, ProgramFd, Target};
use crate::image::{Place, ProgramSection, Structure};
use crate::inspect::Attachment;
use crate::loader::{Object, Update};
use crate::sys::query::{self, Kind};
use crate::sys::{self, link, types};
use crate::uapi::AttachType;

/// Verified functions and settings in one of the kernel's structures, such as
/// a TCP congestion algorithm. [`Object::struct_ops`] creates one.
///
/// It does nothing before [`attach`](Self::attach). Once its link is dropped,
/// it can be attached again.
#[derive(Debug)]
pub struct StructOps(OwnedFd);

impl AsFd for StructOps {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl StructOps {
    /// ID of the map that holds it.
    fn id(&self) -> io::Result<u32> {
        let (info, _) = sys::info::<88>(self.as_fd(), 8)?;
        Ok(info.word(4))
    }

    /// Register the structure with the kernel until the link is dropped.
    /// The link keeps the functions loaded.
    ///
    /// The kernel can also stop calling it, for example a CPU scheduler that
    /// fails. The link stays, and the scheduler's `exit` function is told why.
    ///
    /// ```no_run
    /// # use rsl_ebpf::{btf::Btf, loader::Object, program::{Link, ProgramError}};
    /// # fn register(object: &mut Object, kernel: &Btf<'_>) -> Result<Link, ProgramError> {
    /// let algorithm = object.struct_ops("HALVE", kernel)?;
    /// Ok(algorithm.attach()?)
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal, such as a name that is already taken.
    /// Needs Linux 6.4.
    pub fn attach(&self) -> io::Result<Link> {
        link::create(
            self.as_fd(),
            link::Target::Program,
            AttachType::StructOps,
            0,
            link::Details::None,
        )
        .map(Link)
    }

    /// Use the structure for the members of a cgroup and of the groups in it,
    /// until the link is dropped. This is for the structures that Linux makes
    /// for cgroups, such as `bpf_tcp_ops`.
    ///
    /// Several structures can work for one group. The options choose the
    /// position among them, where [`Anchor::Link`](super::Anchor::Link) names
    /// the link of another structure.
    ///
    /// ```no_run
    /// # use rsl_ebpf::{btf::Btf, loader::Object, program::{AttachOptions, Link, ProgramError}};
    /// # fn attach(object: &mut Object, kernel: &Btf<'_>) -> Result<Link, ProgramError> {
    /// let group = std::fs::File::open("/sys/fs/cgroup/web")?;
    /// let options = object.struct_ops("QUICK_START", kernel)?;
    /// options.attach_to(&group, &AttachOptions::new())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Reports a choice that a cgroup does not have, `Unsupported` before
    /// Linux 7.4, and the kernel's refusal, for example of a structure that is
    /// not for cgroups. Without `CAP_NET_ADMIN`, an older kernel can use the
    /// structure for the whole machine for a moment before this reports so.
    pub fn attach_to(
        &self,
        cgroup: impl AsFd,
        options: &AttachOptions<'_>,
    ) -> Result<Link, ProgramError> {
        options.check(Place::Cgroup)?;
        let target = link::Target::Descriptor(cgroup.as_fd());

        // An older kernel ignores the cgroup and registers the structure for
        // the whole machine. It does not know this question either, while a
        // newer one only misses the type with the number zero.
        let known = query::attached(target, AttachType::StructOps, 0, false);
        let old = known.is_err_and(|error| error.raw_os_error() == Some(libc::EINVAL));
        if old {
            return Err(io::Error::from(io::ErrorKind::Unsupported).into());
        }
        let link = chain(self.as_fd(), target, Some(AttachType::StructOps), options).map(Link)?;

        // The question needs CAP_NET_ADMIN, so look at the answer as well.
        match link.info()?.attachment {
            Attachment::Structure { cgroup: None, .. } => {
                Err(io::Error::from(io::ErrorKind::Unsupported).into())
            }
            _ => Ok(link),
        }
    }
}

/// A structure that the kernel uses without a link, until this is dropped.
/// [`Object::register`] creates one.
#[derive(Debug)]
#[must_use = "dropping it ends the registration"]
pub struct Registration(OwnedFd);

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: The map has keys of four bytes.
        let _ = unsafe { sys::delete(self.0.as_fd(), &0u32.to_ne_bytes()) };
    }
}

/// Held while a link gets another structure. Without the right to open the
/// present structure, this is what keeps two threads from registering the same
/// one, one after the other.
static REPLACING: Mutex<()> = Mutex::new(());

impl Link {
    /// Register another structure of the same kind in place of the present
    /// one, without a gap.
    ///
    /// This does nothing if the structure is registered already, since Linux
    /// 7.3 would damage its list of congestion algorithms. Without
    /// `CAP_SYS_ADMIN`, only this process is kept from doing so. If several
    /// processes replace the structures of one link, use
    /// [`replace_from`](Self::replace_from) in all of them.
    ///
    /// # Errors
    ///
    /// The kernel refuses another kind of link or structure, and a kind whose
    /// structures cannot be replaced. A TCP congestion algorithm has to keep
    /// its name.
    pub fn replace(&self, structure: &StructOps) -> io::Result<()> {
        let _guard = REPLACING.lock().unwrap_or_else(PoisonError::into_inner);
        let next = structure.id()?;
        loop {
            let present = self.structure()?;
            if present == Some(next) {
                return Ok(());
            }

            // Naming the present structure keeps another process from
            // registering this one in between. Opening it needs
            // CAP_SYS_ADMIN.
            let old = match present.map(|id| query::open(Kind::Map, id)).transpose() {
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => None,
                Err(_) if self.structure()? != present => continue,
                old => old?,
            };
            match link::update(
                self.as_fd(),
                structure.as_fd(),
                old.as_ref().map(AsFd::as_fd),
            ) {
                Err(_) if old.is_some() && self.structure()? != present => {}
                result => return result,
            }
        }
    }

    /// As [`replace`](Self::replace), but only if `expected` is registered.
    ///
    /// # Errors
    ///
    /// As for [`replace`](Self::replace), and `PermissionDenied` if the link
    /// has another structure.
    pub fn replace_from(&self, expected: &StructOps, structure: &StructOps) -> io::Result<()> {
        let _guard = REPLACING.lock().unwrap_or_else(PoisonError::into_inner);
        let next = structure.id()?;
        if expected.id()? == next {
            match self.structure()? {
                Some(present) if present == next => return Ok(()),
                Some(_) => return Err(io::Error::from_raw_os_error(libc::EPERM)),

                // Linux says what is wrong with the link.
                None => {}
            }
        }
        link::update(self.as_fd(), structure.as_fd(), Some(expected.as_fd()))
    }

    /// ID of the map with the registered structure. `None` for other links and
    /// after `detach`.
    fn structure(&self) -> io::Result<Option<u32>> {
        Ok(match self.info()?.attachment {
            Attachment::Structure { map, .. } if map != 0 => Some(map),
            _ => None,
        })
    }
}

impl ProgramFd {
    /// Choose the structure that this program means when it calls a kernel
    /// function which acts on one. A `struct_ops` program already belongs to
    /// its own. Needs Linux 7.0.
    ///
    /// # Errors
    ///
    /// The kernel refuses a `struct_ops` program and a second structure.
    pub fn associate(&self, structure: &StructOps) -> io::Result<()> {
        sys::associate(self.as_fd(), structure.as_fd())
    }
}

/// What the verifier has to know about each function.
fn targets<'a>(
    object: &Object,
    callbacks: impl Iterator<Item = (&'a str, u32)>,
    type_id: u32,
    origin: Origin,
) -> Result<Vec<(&'a str, Target)>, ProgramError> {
    callbacks
        .map(|(name, member)| {
            let program = object
                .program(name)
                .filter(|program| program.entry().section == ProgramSection::StructOps)
                .ok_or_else(|| ProgramError::Missing(name.into()))?;
            let target = Target {
                attach: member,
                type_id,
                origin,
                ..Target::new(program.entry())
            };
            Ok((name, target))
        })
        .collect()
}

impl Object {
    /// Verify the functions of a structure that the object declares with
    /// `#[struct_ops]`, and fill it in as the kernel wants it. `types` has the
    /// kernel's structure: the kernel's own types, or those of the module that
    /// defines it.
    ///
    /// The functions stay loaded in the object until [`Object::unload`].
    /// Several structures can share them. From Linux 7.0, a function belongs to
    /// the first structure that it is in, and to none once it is in a second
    /// one. Kernel functions that look for the structure of their caller, such
    /// as those of `sched_ext`, then find none or fall back to another.
    /// Preparing the same structure again also counts as a second one. Call
    /// [`Object::unload`] before that to load the functions anew.
    ///
    /// # Errors
    ///
    /// Reports an unknown name, a structure or member that the kernel does not
    /// have, a value that does not fit, a function that is loaded for another
    /// member, and refusals of the verifier or the kernel. Functions that this
    /// call loaded are then released.
    pub fn struct_ops(&mut self, name: &str, types: &Btf<'_>) -> Result<StructOps, ProgramError> {
        self.fill(name, types, true).map(StructOps)
    }

    /// Prepare a structure like [`Self::struct_ops`] and register it at once,
    /// without a link. Use this for what refuses links, which the handshake
    /// control of SMC does, and before Linux 6.4.
    ///
    /// A process that is killed leaves the structure registered.
    ///
    /// # Errors
    ///
    /// Reports what [`Self::struct_ops`] and [`StructOps::attach`] do.
    pub fn register(&mut self, name: &str, types: &Btf<'_>) -> Result<Registration, ProgramError> {
        self.fill(name, types, false).map(Registration)
    }

    /// Create the map with the structure. On failure, release the functions
    /// that this loaded.
    fn fill(&mut self, name: &str, types: &Btf<'_>, link: bool) -> Result<OwnedFd, ProgramError> {
        let structure = self
            .structure(name)
            .ok_or_else(|| ProgramError::Missing(name.into()))?
            .clone();
        let mut loaded = Vec::new();
        let result = self.store(name, &structure, types, link, &mut loaded);
        if result.is_err() {
            for program in loaded {
                if let Some(program) = self.program_mut(program) {
                    program.release();
                }
            }
        }
        result
    }

    /// Load the functions, note which, and hand the structure to the kernel.
    fn store<'a>(
        &mut self,
        name: &str,
        structure: &'a Structure,
        types: &Btf<'_>,
        link: bool,
        loaded: &mut Vec<&'a str>,
    ) -> Result<OwnedFd, ProgramError> {
        let mut layout = structure
            .layout(types)
            .map_err(|source| ProgramError::Structure {
                name: name.into(),
                source,
            })?;

        // The types of a module continue those of the kernel, which can
        // define the structure as well.
        let shared = types
            .base()
            .is_some_and(|base| layout.value as usize <= base.type_count());
        let origin = if shared {
            Origin::Kernel
        } else {
            origin(types)?
        };
        let callbacks = layout.callbacks.iter().map(|c| (c.program, c.index));
        let targets = targets(self, callbacks, layout.structure, origin)?;
        let offsets: Vec<usize> = layout.callbacks.iter().map(|c| c.offset).collect();
        for (offset, (program, target)) in offsets.into_iter().zip(targets) {
            let entry = self
                .program_mut(program)
                .ok_or_else(|| ProgramError::Missing(program.into()))?;
            if entry.prepare(target)? {
                loaded.push(program);
            }
            let fd = u32::try_from(entry.fd()?.as_fd().as_raw_fd()).expect("live descriptor");
            layout.fill(offset, fd);
        }

        let module = match origin {
            Origin::Module(id) => Some(types::by_id(id, self.token())?),
            _ => None,
        };
        let btf = self
            .types()
            .ok_or_else(|| sys::invalid("the object has no type information"))?;
        let size = u32::try_from(layout.bytes.len()).expect("invariant: the layout is bounded");
        let module = module.as_ref().map(AsFd::as_fd);
        let map = sys::create_structure(name, size, layout.value, btf, module, link, self.token())?;

        // SAFETY: The map has keys of four bytes and values of this length.
        unsafe {
            sys::update(
                map.as_fd(),
                &0u32.to_ne_bytes(),
                &layout.bytes,
                Update::Any as u64,
            )?;
        }
        Ok(map)
    }
}

impl Program {
    /// Verify for this target unless that has happened. Returns whether this
    /// call did it.
    fn prepare(&mut self, target: Target) -> Result<bool, ProgramError> {
        match &self.loaded {
            Some((_, known)) if *known == target => Ok(false),
            Some(_) => Err(ProgramError::Shared(self.name.clone())),
            None => self.verify(target).map(|()| true),
        }
    }
}
