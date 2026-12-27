//! The reader against files built byte by byte.
//!
//! Files that real programs wrote are too big to commit. `media/scripts/crosscheck.py` checks
//! the reader on those.

mod build;
mod entries;
mod faults;
mod fragments;
mod hostile;
mod layout;
mod read;
mod samples;
mod tracks;
