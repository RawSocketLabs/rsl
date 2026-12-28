use core::fmt;

/// Failure to decode or query a standalone BTF section.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The magic bytes, section boundaries, alignment or string table are invalid.
    InvalidHeader,

    /// The version, flags, header length or layout table is unsupported.
    UnsupportedHeader,

    /// A record uses an unknown kind, and the input has no layout for it. Its
    /// length cannot be assumed.
    UnsupportedKind {
        /// One-based ID of the record.
        id: u32,

        /// Seven-bit kind from the info word.
        kind: u8,
    },

    /// Truncated record, invalid metadata, string offset or member layout at this type ID.
    InvalidRecord(u32),

    /// A reference points outside the type table and its base, if any.
    InvalidReference {
        /// ID of the record holding the reference.
        id: u32,

        /// Referenced ID, which may be zero where void is forbidden.
        target: u32,
    },

    /// A type ID repeated on the current anonymous or modifier path.
    Cycle(u32),

    /// The input, index, search depth or traversal work exceeded a reader limit.
    LimitExceeded,

    /// The allocator could not reserve space for an index.
    Allocation,

    /// No definition, member or enumerator matched the requested name.
    Missing,

    /// More than one definition or path matched the requested name.
    Ambiguous,

    /// A bitfield has no ordinary byte offset, even if its first bit is aligned.
    Bitfield,

    /// A member starts between byte boundaries.
    Unaligned,

    /// The resolved type at this ID does not match the requested representation.
    TypeMismatch(u32),

    /// An exact size needs the target pointer width, absent from raw BTF.
    UnknownPointerSize,

    /// The supplied bytes do not contain the complete field at this byte offset.
    ShortSample(u32),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHeader => f.write_str("invalid BTF header or sections"),
            Self::UnsupportedHeader => f.write_str("unsupported BTF header or layout"),
            Self::UnsupportedKind { id, kind } => {
                write!(f, "unsupported BTF kind {kind} at ID {id}")
            }
            Self::InvalidRecord(id) => write!(f, "invalid BTF record at ID {id}"),
            Self::InvalidReference { id, target } => {
                write!(f, "BTF ID {id} refers to invalid ID {target}")
            }
            Self::Cycle(id) => write!(f, "cyclic BTF path at ID {id}"),
            Self::LimitExceeded => f.write_str("BTF reader limit exceeded"),
            Self::Allocation => f.write_str("cannot allocate BTF index"),
            Self::Missing => f.write_str("BTF name not found"),
            Self::Ambiguous => f.write_str("ambiguous BTF name"),
            Self::Bitfield => f.write_str("BTF member is a bitfield"),
            Self::Unaligned => f.write_str("BTF member is not byte aligned"),
            Self::TypeMismatch(id) => write!(f, "unexpected BTF type at ID {id}"),
            Self::UnknownPointerSize => f.write_str("target pointer size is required"),
            Self::ShortSample(at) => write!(f, "incomplete sample field at byte {at}"),
        }
    }
}

impl core::error::Error for Error {}
