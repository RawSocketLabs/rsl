//! Keep the resolved file open until perf has taken its own reference.
//! By default an event uses pid 0 and cpu -1 with inheritance disabled.
//! The Linux uprobe filter matches an address space. Sibling threads can
//! run the program. Filter in the producer before touching any data.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::Path;

use super::hook::number;
use super::{Hook, Link, Object, Program, ProgramError};
use crate::image::ProgramSection;
use crate::probe::{self, Executable, UsdtSite};
use crate::sys::{self, link, signed};

/// Processes whose use of a function triggers a [`Probe`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum ProbeScope {
    /// The calling application, including its other threads.
    #[default]
    ThisProcess,

    /// Another process.
    Process(NonZeroU32),

    /// Every process that runs the file, also a later one.
    Everyone,
}

impl ProbeScope {
    /// Process and CPU arguments of `perf_event_open`. A uprobe without a
    /// process covers all CPUs, although one has to be named.
    pub(crate) fn perf(self) -> (i32, i32) {
        match self {
            Self::ThisProcess => (0, -1),
            Self::Process(id) => (signed(id.get()), -1),
            Self::Everyone => (-1, 0),
        }
    }

    /// Process of a link with several addresses, zero for all.
    fn process(self) -> u32 {
        match self {
            Self::ThisProcess => std::process::id(),
            Self::Process(id) => id.get(),
            Self::Everyone => 0,
        }
    }
}

/// An executable owned by this application. Resolution reads a snapshot.
/// During attachment Linux receives a path to the same open descriptor,
/// even if a subsequent deployment has replaced the original path.
/// Keep the file contents immutable throughout the operation.
pub struct ProbeFile {
    /// The original inode, retained independently of its path.
    file: File,

    /// Bytes read through the same open descriptor.
    bytes: Vec<u8>,
}

impl ProbeFile {
    /// Open this process's executable via procfs.
    ///
    /// # Errors
    ///
    /// Returns the open or read error if procfs or the executable is unavailable.
    pub fn current() -> io::Result<Self> {
        Self::open("/proc/self/exe")
    }

    /// Open a trusted executable or library used by the calling application.
    /// Sibling threads can trigger the event. To select one thread, use
    /// [`crate::producer::ThreadFilter`] in the producer.
    ///
    /// # Errors
    ///
    /// Returns the underlying file error. Rejects non-regular files.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let mut file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(sys::invalid("probe target must be a regular file"));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Self { file, bytes })
    }

    /// Inspect the same snapshot without attaching an event.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Executable::parse`].
    pub fn image(&self) -> Result<Executable<'_>, probe::Error> {
        Executable::parse(&self.bytes)
    }

    /// Resolve a direct function entry for [`Hook::UProbe`] or [`Hook::URetProbe`].
    ///
    /// # Errors
    ///
    /// Rejects invalid files, missing names and conflicting definitions.
    pub fn function(&self, name: &str) -> Result<Probe<'_>, probe::Error> {
        Ok(self.at(self.image()?.function(name)?))
    }

    /// Probe the instruction at a file offset, found by other means. The
    /// kernel rejects an offset that is not in executable code.
    #[must_use]
    pub fn at(&self, offset: u64) -> Probe<'_> {
        Probe {
            file: self.file.as_fd(),
            offset,
            note: None,
            cookie: 0,
            counters: false,
            scope: ProbeScope::ThisProcess,
        }
    }

    /// Resolve all static sites of one provider and event in file offset
    /// order. Check the arguments at **each** site before loading a handler.
    ///
    /// # Errors
    ///
    /// Reports invalid ELF, malformed notes or an absent event.
    pub fn usdt(&self, provider: &str, name: &str) -> Result<Usdt<'_>, probe::Error> {
        let sites: Vec<_> = self
            .image()?
            .usdt()?
            .into_iter()
            .filter(|site| site.provider == provider && site.name == name)
            .enumerate()
            .map(|(index, note)| Probe {
                file: self.file.as_fd(),
                offset: note.offset,
                note: Some(note),
                cookie: index as u64 + 1,
                counters: false,
                scope: ProbeScope::ThisProcess,
            })
            .collect();
        if sites.is_empty() {
            return Err(probe::Error::Missing(format!("{provider}:{name}")));
        }
        Ok(Usdt { sites })
    }
}

/// A validated site borrowing the open executable. The link returned
/// after attachment has its own lifetime and can outlive this handle.
#[derive(Clone, Copy, Debug)]
pub struct Probe<'a> {
    /// Used to build a procfs path when attaching.
    file: BorrowedFd<'a>,

    /// File offset of the instruction.
    offset: u64,

    /// Static event metadata, absent at an ordinary function entry.
    note: Option<UsdtSite<'a>>,

    /// One-based index for a static event, zero for a function.
    cookie: u64,

    /// Explicit provider guarantee for a semaphore write.
    counters: bool,

    /// Processes that trigger it.
    scope: ProbeScope,
}

impl<'a> Probe<'a> {
    /// Observe other processes that run the same file.
    #[must_use]
    pub fn within(mut self, scope: ProbeScope) -> Self {
        self.scope = scope;
        self
    }

    /// File offset, independent of the application's runtime load address.
    #[must_use]
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Corresponding static event description, if any.
    #[must_use]
    pub fn note(&self) -> Option<UsdtSite<'a>> {
        self.note
    }

    /// Site identifier supplied to `bpf_get_attach_cookie`. Static sites
    /// start at one in increasing file offset order. Functions use zero.
    #[must_use]
    pub fn cookie(&self) -> u64 {
        self.cookie
    }

    pub(super) fn check(&self) -> io::Result<()> {
        if !self.counters && self.note.and_then(|note| note.semaphore).is_some() {
            return Err(sys::invalid(
                "USDT reference counter requires Usdt::enable_semaphores",
            ));
        }
        Ok(())
    }

    /// Path that keeps naming the open file while it exists.
    fn path(&self) -> CString {
        CString::new(format!("/proc/self/fd/{}", self.file.as_raw_fd()))
            .expect("decimal file descriptor")
    }

    /// Attach to many addresses of one file with one link.
    pub(super) fn attach_all(
        sites: &[Self],
        program: BorrowedFd<'_>,
        section: ProgramSection,
        cookies: &[u64],
    ) -> Result<OwnedFd, ProgramError> {
        let first = sites
            .first()
            .ok_or_else(|| sys::invalid("no address to probe"))?;
        let same = |site: &Self| {
            site.file.as_raw_fd() == first.file.as_raw_fd() && site.scope == first.scope
        };
        if !sites.iter().all(same) {
            return Err(sys::invalid("probes of one link need the same file and scope").into());
        }
        let offsets: Vec<_> = sites.iter().map(|site| site.offset).collect();
        let counter = |site: &Self| {
            let semaphore = site.note.and_then(|note| note.semaphore);
            semaphore.map_or(0, |offset| u64::from(offset.get()))
        };
        let own: Vec<_> = sites.iter().map(|site| site.cookie).collect();
        let details = link::Details::UserFunctions {
            flags: u32::from(section.returns()),
            path: &first.path(),
            offsets: &offsets,
            counters: &sites.iter().map(counter).collect::<Vec<_>>(),
            cookies: if cookies.is_empty() { &own } else { cookies },
            process: first.scope.process(),
        };
        let attach = section.attach_type().ok_or(ProgramError::Mismatch)?;
        Ok(link::create(
            program,
            link::Target::Program,
            attach,
            0,
            details,
        )?)
    }

    pub(super) fn attach(
        &self,
        program: BorrowedFd<'_>,
        ret: bool,
        cookie: u64,
    ) -> io::Result<OwnedFd> {
        let root = Path::new("/sys/bus/event_source/devices/uprobe");
        let pmu = number(root.join("type"))?;
        let format = |name: &str, expected: &str| -> io::Result<()> {
            if std::fs::read_to_string(root.join("format").join(name))?.trim() != expected {
                return Err(sys::invalid("unsupported uprobe PMU layout"));
            }
            Ok(())
        };
        let mut config = u64::from(ret);
        if ret {
            format("retprobe", "config:0")?;
        }
        if let Some(offset) = self.note.and_then(|note| note.semaphore) {
            self.check()?;
            format("ref_ctr_offset", "config:32-63")?;
            config |= u64::from(offset.get()) << 32;
        }
        let path = self.path();
        sys::perf(
            program,
            &sys::Event::User {
                pmu,
                config,
                path: &path,
                offset: self.offset,
                scope: self.scope,
            },
            cookie,
        )
    }
}

/// All the sites of one provider event in an application. Installing a
/// group gives each site a separate link to the same verified program.
pub struct Usdt<'a> {
    /// Nonempty, sorted and unique within the selected provider and name.
    sites: Vec<Probe<'a>>,
}

impl<'a> Usdt<'a> {
    /// Ordered sites with per-site argument descriptions and link cookies.
    #[must_use]
    pub fn sites(&self) -> &[Probe<'a>] {
        &self.sites
    }

    /// Permit kernel-managed reference counters for this event. By
    /// default any attachment that would write to a counter is refused.
    /// Markers without counters need no opt-in.
    ///
    /// # Safety
    ///
    /// Every nonzero counter in these notes must identify a dedicated
    /// writable 16-bit USDT semaphore in the provider. The provider must
    /// tolerate asynchronous kernel updates for every matching mapping
    /// throughout the lifetime of the links, including any retained pins.
    /// Only enable this on a trusted, immutable provider with that ABI.
    pub unsafe fn enable_semaphores(&mut self) {
        for site in &mut self.sites {
            site.counters = true;
        }
    }

    /// Observe other processes that run the same file.
    #[must_use]
    pub fn within(mut self, scope: ProbeScope) -> Self {
        for site in &mut self.sites {
            site.scope = scope;
        }
        self
    }

    /// Verify once, attach every site in this application and return
    /// the owning links. Dropping the vector detaches the whole group.
    ///
    /// # Errors
    ///
    /// A missing symbol, invalid counter, verification or attachment
    /// failure leaves no new program descriptor or partial set of links.
    pub fn install(&self, object: &mut Object, name: &str) -> Result<Vec<Link>, ProgramError> {
        let program = object
            .program_mut(name)
            .ok_or_else(|| ProgramError::Missing(name.into()))?;
        self.check_sites()?;
        Hook::Usdt(&self.sites[0]).load(program)?;
        let result = self.attach_checked(program);
        if result.is_err() {
            program.release();
        }
        result
    }

    /// Attach a previously verified USDT program to all selected sites.
    ///
    /// # Errors
    ///
    /// An attachment failure closes all links created in this call.
    /// The supplied program remains loaded.
    pub fn attach(&self, program: &Program) -> Result<Vec<Link>, ProgramError> {
        self.check_sites()?;
        self.attach_checked(program)
    }

    fn check_sites(&self) -> io::Result<()> {
        self.sites.iter().try_for_each(Probe::check)
    }

    fn attach_checked(&self, program: &Program) -> Result<Vec<Link>, ProgramError> {
        self.sites
            .iter()
            .map(|site| Hook::Usdt(site).attach(program))
            .collect()
    }
}
