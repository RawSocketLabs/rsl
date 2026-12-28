//! The reader against files built byte by byte from RFC 8794 and RFC 9559.
//!
//! Files that real programs wrote are too big to commit. `media/scripts/crosscheck.py` checks
//! the reader on those.

mod build;
mod copy;
mod faults;
mod hostile;
mod index;
mod layout;
mod made;
mod read;
mod tracks;
mod video;
