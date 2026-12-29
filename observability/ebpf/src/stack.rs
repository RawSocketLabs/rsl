//! Stack trace map records. IDs are map-local, zero is valid and
//! failures returned by `bpf_get_stackid` are negative. Use the map
//! that produced an ID and keep it alive until all samples are drained.
//!
//! ```
//! use rsl_ebpf::stack::{Format, Frame, Frames, Id};
//! let id = Id::from_helper(0).unwrap();
//! assert_eq!(id.get(), 0);
//! let bytes = [0x1234u64.to_ne_bytes(), 0u64.to_ne_bytes()].concat();
//! let mut frames = Frames::parse(Format::Addresses, &bytes).unwrap();
//! assert_eq!(frames.next(), Some(Frame::Ip(0x1234)));
//! assert_eq!(frames.next(), None);
//! ```

/// A stack key returned by Linux. It identifies a hash bucket in one map,
/// independent of the number of distinct stacks observed so far.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(transparent)]
pub struct Id(u32);

impl Id {
    /// Decode a helper result or the signed value carried by an event.
    ///
    /// # Errors
    ///
    /// Preserves negative helper errors. Also rejects positive values
    /// beyond the largest possible Linux stack map bucket.
    #[inline]
    pub fn from_helper(result: i64) -> Result<Self, i64> {
        match u32::try_from(result) {
            Ok(value) if i32::try_from(value).is_ok() => Ok(Self(value)),
            _ => Err(result),
        }
    }

    /// Native four-byte map key. A zero ID is a successful capture.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// Address domain to unwind. A user stack can be recorded at a kernel
/// hook too, if the current task has a recoverable user register frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Space {
    /// Current task's user-mode stack.
    User,

    /// Kernel call chain.
    Kernel,
}

impl Space {
    /// Combine the address domain and number of leaf frames to skip.
    /// Neither fast comparison nor replacement of live IDs is enabled.
    #[must_use]
    pub const fn flags(self, skip: u8) -> u64 {
        let domain = match self {
            Self::User => 1 << 8,
            Self::Kernel => 0,
        };
        domain | (skip as u64)
    }
}

/// Native value format selected at map creation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    /// Instruction addresses as native u64 words.
    Addresses,

    /// Linux `bpf_stack_build_id` records. A frame can fall back to an IP.
    BuildIds,
}

impl Format {
    /// Bytes per frame, including status and build ID when present.
    #[must_use]
    pub const fn width(self) -> usize {
        match self {
            Self::Addresses => 8,
            Self::BuildIds => 32,
        }
    }

    /// Corresponding map creation flag.
    #[must_use]
    pub const fn flags(self) -> u32 {
        match self {
            Self::Addresses => 0,
            Self::BuildIds => 1 << 5,
        }
    }
}

/// One frame in leaf-to-root order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Frame {
    /// Runtime instruction address. Symbolization requires the address
    /// space and load bias at capture time.
    Ip(u64),

    /// Executable identity and **file offset**. Build IDs shorter than
    /// twenty bytes are padded with zeroes by Linux.
    BuildId {
        /// GNU build ID bytes reported by Linux.
        id: [u8; 20],

        /// Offset in the corresponding file.
        offset: u64,
    },
}

/// Why a stack value cannot be replayed as the requested format.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// A map value requires at least one complete frame slot.
    Width,

    /// A build-ID record has an unsupported status or a hole.
    Status(i32),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Width => f.write_str("unexpected stack map value width"),
            Self::Status(value) => write!(f, "invalid stack frame status {value}"),
        }
    }
}

impl core::error::Error for Error {}

/// A checked, allocation-free view over a native stack map value.
/// Trailing empty slots are omitted.
#[derive(Clone, Debug)]
pub struct Frames<'a> {
    /// Each chunk is one complete, validated native frame.
    slots: core::slice::ChunksExact<'a, u8>,

    /// Linux used every slot.
    full: bool,
}

fn status(slot: &[u8]) -> i32 {
    i32::from_ne_bytes(slot[..4].try_into().expect("frame status"))
}

/// The last eight bytes, which hold an address or an offset in both formats.
fn word(slot: &[u8]) -> u64 {
    u64::from_ne_bytes(slot[slot.len() - 8..].try_into().expect("frame word"))
}

/// True for a slot that says whose stack follows, `PERF_CONTEXT_*`, in place
/// of an address. Linux uses the last 4095 numbers for them, where no code is.
fn is_marker(slot: &[u8]) -> bool {
    let address = slot.len() == 8 || status(slot) == 2;
    address && word(slot) >= 4095u64.wrapping_neg()
}

impl<'a> Frames<'a> {
    /// Read one whole map value using the byte order of the caller. The stack
    /// of a precise sample starts with a marker of Linux, which this omits.
    ///
    /// # Errors
    ///
    /// Rejects partial slots, unsupported build-ID statuses and occupied
    /// slots after a build-ID end marker.
    pub fn parse(format: Format, bytes: &'a [u8]) -> Result<Self, Error> {
        let width = format.width();
        if bytes.is_empty() || bytes.len() % width != 0 {
            return Err(Error::Width);
        }
        let mut slots = bytes.chunks_exact(width);
        match format {
            Format::Addresses => {
                while slots.clone().next_back() == Some(&[0u8; 8][..]) {
                    slots.next_back();
                }
            }
            Format::BuildIds => {
                while slots
                    .clone()
                    .next_back()
                    .is_some_and(|slot| status(slot) == 0)
                {
                    slots.next_back();
                }
                for slot in slots.clone() {
                    let value = status(slot);
                    if !matches!(value, 1 | 2) {
                        return Err(Error::Status(value));
                    }
                }
            }
        }
        let full = slots.len() == bytes.len() / width;
        while slots.clone().next().is_some_and(is_marker) {
            slots.next();
        }
        Ok(Self { slots, full })
    }

    /// Whether Linux used every slot. The real stack may then be longer.
    #[must_use]
    pub const fn is_full(&self) -> bool {
        self.full
    }
}

impl Iterator for Frames<'_> {
    type Item = Frame;

    fn next(&mut self) -> Option<Frame> {
        let slot = self.slots.next()?;
        let value = word(slot);
        Some(if slot.len() == 8 || status(slot) == 2 {
            Frame::Ip(value)
        } else {
            Frame::BuildId {
                id: slot[4..24].try_into().expect("build ID"),
                offset: value,
            }
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.slots.size_hint()
    }
}

impl ExactSizeIterator for Frames<'_> {}
impl core::iter::FusedIterator for Frames<'_> {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_id_is_valid_and_negative_errors_keep_their_sign() {
        assert_eq!(Id::from_helper(0).unwrap().get(), 0);
        assert_eq!(
            Id::from_helper(i64::from(i32::MAX)).unwrap().get(),
            0x7fff_ffff
        );
        for error in [-17, -12, -14, -1, i64::MIN, 1 << 31, 1 << 32] {
            assert_eq!(Id::from_helper(error), Err(error));
        }
        assert_eq!(Space::User.flags(255), 0x1ff);
        assert_eq!(Space::Kernel.flags(1), 1);
    }

    #[test]
    fn address_padding_and_unaligned_buffers() {
        let mut data = [0; 25];
        data[1..9].copy_from_slice(&43u64.to_ne_bytes());
        data[9..17].copy_from_slice(&77u64.to_ne_bytes());
        let mut frames = Frames::parse(Format::Addresses, &data[1..]).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames.next(), Some(Frame::Ip(43)));
        assert_eq!(frames.next(), Some(Frame::Ip(77)));
        assert_eq!(frames.next(), None);
        assert_eq!(Frames::parse(Format::Addresses, &[0; 8]).unwrap().len(), 0);
        for bytes in [&data[..0], &data[..7], &data[..9], &data[..23]] {
            assert_eq!(
                Frames::parse(Format::Addresses, bytes).unwrap_err(),
                Error::Width
            );
        }
    }

    #[test]
    fn the_marker_before_a_precise_stack_is_not_a_frame() {
        let user = 512u64.wrapping_neg(); // PERF_CONTEXT_USER
        let mut data = [0; 24];
        data[..8].copy_from_slice(&user.to_ne_bytes());
        data[8..16].copy_from_slice(&43u64.to_ne_bytes());
        let mut frames = Frames::parse(Format::Addresses, &data).unwrap();
        assert!(!frames.is_full());
        assert_eq!(frames.len(), 1);
        assert_eq!(frames.next(), Some(Frame::Ip(43)));
        let full = Frames::parse(Format::Addresses, &data[..16]).unwrap();
        assert_eq!((full.len(), full.is_full()), (1, true));

        let mut data = [0; 64];
        data[..4].copy_from_slice(&2i32.to_ne_bytes());
        data[24..32].copy_from_slice(&user.to_ne_bytes());
        data[32..36].copy_from_slice(&1i32.to_ne_bytes());
        data[56..64].copy_from_slice(&user.to_ne_bytes());
        let mut frames = Frames::parse(Format::BuildIds, &data).unwrap();
        let id = [0; 20];
        let offset = user;
        assert_eq!(frames.next(), Some(Frame::BuildId { id, offset }));
        assert_eq!(frames.next(), None);

        // The highest address that is no marker, and only markers.
        let data = 4096u64.wrapping_neg().to_ne_bytes();
        assert_eq!(Frames::parse(Format::Addresses, &data).unwrap().len(), 1);
        let data = user.to_ne_bytes();
        assert_eq!(Frames::parse(Format::Addresses, &data).unwrap().len(), 0);
    }

    #[test]
    fn build_ids_and_ip_fallback_share_a_trace() {
        let mut data = [0; 96];
        data[..4].copy_from_slice(&1i32.to_ne_bytes());
        data[4..24].fill(0x55);
        data[24..32].copy_from_slice(&123u64.to_ne_bytes());
        data[32..36].copy_from_slice(&2i32.to_ne_bytes());
        data[56..64].copy_from_slice(&456u64.to_ne_bytes());
        let mut frames = Frames::parse(Format::BuildIds, &data).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames.next(),
            Some(Frame::BuildId {
                id: [0x55; 20],
                offset: 123
            })
        );
        assert_eq!(frames.next(), Some(Frame::Ip(456)));
        for invalid in [0i32, -1, 3] {
            data[..4].copy_from_slice(&invalid.to_ne_bytes());
            assert_eq!(
                Frames::parse(Format::BuildIds, &data).unwrap_err(),
                Error::Status(invalid)
            );
        }
        assert_eq!(
            Frames::parse(Format::BuildIds, &data[..80]).unwrap_err(),
            Error::Width
        );
    }
}
