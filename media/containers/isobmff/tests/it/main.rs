//! The reader against files built byte by byte.
//!
//! Files that real programs wrote are too big to commit. `media/scripts/crosscheck.py` checks
//! the reader on those.

mod build;
mod copy;
mod entries;
mod faults;
mod fragments;
mod hostile;
mod in_fragments;
mod layout;
mod made;
mod read;
mod samples;
mod tracks;
