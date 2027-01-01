#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod decoder;
mod playback;
mod text;
mod transport;
mod wire;

use core::fmt;

pub use decoder::Decoder;
pub use playback::{Playback, Position, State, TRACK};
pub use text::{Headers, Line, Message, Method, Version};
pub use transport::Channels;
pub use wire::{Frame, Item};

/// Maximum request or response head in bytes, including the terminating empty line.
pub const MAX_HEAD: usize = 16 * 1024;

/// Maximum text-message body in bytes. A binary interleaved frame has its own 16-bit limit.
pub const MAX_BODY: usize = 1024 * 1024;

/// Why an item could not be read or written.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The current prefix needs more input.
    Incomplete,

    /// The request or status line cannot be represented.
    StartLine,

    /// Invalid header syntax, a folded line or a repeated singleton.
    Header,

    /// An ambiguous length, an unsupported transfer coding or a supplied length on output.
    Length,

    /// A text head exceeded [`MAX_HEAD`].
    HeadTooLong,

    /// A declared or supplied body exceeded [`MAX_BODY`].
    BodyTooLong,

    /// The interleaved payload cannot fit a two-byte length.
    FrameTooLong,

    /// The client or server already closed playback.
    Closed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Incomplete => "incomplete RTSP item",
            Self::StartLine => "invalid RTSP start line",
            Self::Header => "invalid, folded or duplicated RTSP header",
            Self::Length => "invalid or conflicting RTSP message length",
            Self::HeadTooLong => "RTSP head exceeds 16 KiB",
            Self::BodyTooLong => "RTSP message body exceeds 1 MiB",
            Self::FrameTooLong => "interleaved frame exceeds 65535 bytes",
            Self::Closed => "RTSP playback has ended",
        })
    }
}

impl core::error::Error for Error {}
