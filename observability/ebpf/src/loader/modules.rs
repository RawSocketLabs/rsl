//! Type information of kernel modules.

use std::io;
use std::num::NonZeroU32;
use std::os::fd::AsFd;

use btf::Btf;

use super::Token;
use crate::sys::types;

/// Encoded types of one loaded kernel module. A program can attach to the
/// functions and tracepoints in them.
///
/// ```no_run
/// use rsl_ebpf::{btf::Btf, loader::{ModuleTypes, Object}, program::{Hook, Link}};
/// # fn attach(object: &mut Object) -> Result<Link, Box<dyn std::error::Error>> {
/// let bytes = std::fs::read("/sys/kernel/btf/vmlinux")?;
/// let kernel = Btf::parse(&bytes)?;
/// let module = ModuleTypes::open("nf_tables")?;
/// let types = module.parse(&kernel)?;
/// let link = Hook::Function("nf_tables_newtable", &types).install(object, "observe")?;
/// # Ok(link) }
/// ```
pub struct ModuleTypes {
    /// Identity while the module stays loaded.
    id: NonZeroU32,

    /// Types that extend those of the kernel image.
    bytes: Vec<u8>,
}

impl ModuleTypes {
    /// Find a loaded module by name.
    ///
    /// # Errors
    ///
    /// Returns `NotFound` without such a module or its types. Listing them
    /// needs `CAP_SYS_ADMIN` on the host. A process in a container takes the
    /// number of the module from the host and uses [`Self::open_by_id`].
    pub fn open(module: &str) -> io::Result<Self> {
        let mut id = 0;
        while let Some(next) = types::next(id)? {
            id = next.get();
            let fd = match types::by_id(next, None) {
                // Unloaded since the last call.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            let found = types::describe(fd.as_fd())?;
            if of_module(&found) && found.name == module {
                return Ok(Self {
                    id: next,
                    bytes: types::read(fd.as_fd())?,
                });
            }
        }
        let message = format!("no type information for a module {module}");
        Err(io::Error::new(io::ErrorKind::NotFound, message))
    }

    /// Open the types with a number that [`Self::id`] returned, perhaps in
    /// another process, and with the permission of a token.
    ///
    /// ```no_run
    /// use std::num::NonZeroU32;
    /// use rsl_ebpf::loader::{ModuleTypes, Token};
    /// # fn open(from_host: NonZeroU32) -> std::io::Result<ModuleTypes> {
    /// // On the host: ModuleTypes::open("nf_conntrack")?.id()
    /// let token = Token::create("/sys/fs/bpf")?;
    /// ModuleTypes::open_by_id(from_host, &token)
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `NotFound` if no types have this number, `InvalidInput` if
    /// they are not those of a module or Linux is older than 6.15, and `PermissionDenied` if the token
    /// does not permit `btf_get_fd_by_id` or the process has no
    /// `CAP_SYS_ADMIN` in its own user namespace.
    pub fn open_by_id(id: NonZeroU32, token: &Token) -> io::Result<Self> {
        let fd = types::by_id(id, Some(token.as_fd()))?;
        if !of_module(&types::describe(fd.as_fd())?) {
            let message = format!("the types with the number {id} are not those of a module");
            return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
        }
        Ok(Self {
            id,
            bytes: types::read(fd.as_fd())?,
        })
    }

    /// The number of these types, which stays the same while the module is
    /// loaded.
    #[must_use]
    pub const fn id(&self) -> NonZeroU32 {
        self.id
    }

    /// Index the types. They refer to those of the running kernel.
    ///
    /// # Errors
    ///
    /// Rejects malformed types. Types of another kernel usually go
    /// unnoticed.
    pub fn parse<'a>(&'a self, kernel: &'a Btf<'a>) -> Result<Btf<'a>, btf::Error> {
        Ok(Btf::parse_split(&self.bytes, kernel)?.with_object_id(self.id))
    }
}

/// Not the types of the kernel image or of a BPF program.
fn of_module(found: &types::Description) -> bool {
    found.kernel && found.name != "vmlinux"
}
