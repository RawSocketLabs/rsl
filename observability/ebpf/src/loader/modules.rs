//! Type information of kernel modules.

use std::io;
use std::num::NonZeroU32;
use std::os::fd::AsFd;

use btf::Btf;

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
    /// needs `CAP_SYS_ADMIN`.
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
            if found.kernel && found.name == module && module != "vmlinux" {
                return Ok(Self {
                    id: next,
                    bytes: types::read(fd.as_fd())?,
                });
            }
        }
        let message = format!("no type information for a module {module}");
        Err(io::Error::new(io::ErrorKind::NotFound, message))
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
