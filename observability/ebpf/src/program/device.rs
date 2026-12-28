//! Attachment to a device file, which has no kernel link.

use std::fmt;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;

use super::ProgramFd;
use crate::sys::link;
use crate::uapi::AttachType;

/// A decoder attached to an infrared receiver such as `/dev/lirc0`.
/// Dropping this detaches it. It cannot be pinned.
#[must_use = "dropping this detaches the program"]
pub struct InfraredLink {
    /// Program to name when detaching.
    program: ProgramFd,

    /// The open receiver.
    device: File,

    /// Not detached yet.
    attached: bool,
}

impl fmt::Debug for InfraredLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InfraredLink")
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

impl InfraredLink {
    /// Detach and report a failure, which dropping would hide.
    ///
    /// # Errors
    ///
    /// Returns the kernel error.
    pub fn detach(mut self) -> io::Result<()> {
        self.attached = false;
        self.remove()
    }

    fn remove(&self) -> io::Result<()> {
        let kind = AttachType::LircMode2;
        link::remove(self.program.as_fd(), self.device.as_fd(), kind)
    }
}

impl Drop for InfraredLink {
    fn drop(&mut self) {
        if self.attached {
            let _ = self.remove();
        }
    }
}

impl ProgramFd {
    /// Attach a [`crate::image::ProgramSection::Infrared`] program to an
    /// receiver, open for reading and writing.
    ///
    /// # Errors
    ///
    /// The kernel refuses other kinds of program and devices.
    pub fn attach_infrared(&self, device: File) -> io::Result<InfraredLink> {
        let program = self.try_clone()?;
        link::attach(program.as_fd(), device.as_fd(), AttachType::LircMode2)?;
        Ok(InfraredLink {
            program,
            device,
            attached: true,
        })
    }
}
