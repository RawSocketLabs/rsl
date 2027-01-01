//! Blocks: the unit Matroska stores frames in (RFC 9559 section 10).

use alloc::vec::Vec;
use core::iter;
use core::ops::{BitAnd, Range, Shl, Shr};

use media_types::{Discard, Packet, Payload};

use crate::ebml::{Field, Unread, Vint};
use crate::{Element, Error, ErrorKind, Id};

/// One stored block. Most hold one frame; a laced block holds several.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Block {
    /// The [`Track::index`](crate::Track::index) it belongs to.
    pub track: u32,

    /// Time of its first frame in nanoseconds, before the track's delay is taken off. `None` if
    /// the track scales its own times; see [`Track::timestamp_scale`](crate::Track::timestamp_scale).
    pub pts: Option<i64>,

    /// Duration of all its frames together in nanoseconds, if stored.
    pub duration: Option<u64>,

    /// Whether decoding can start here.
    pub key: bool,

    /// Decoded output to drop, in nanoseconds: from the start of its first frame or the end of
    /// its last.
    pub discard: Discard,

    /// Its frames are to be decoded but not shown.
    pub invisible: bool,

    /// Its frames may be skipped, because nothing depends on them.
    pub discardable: bool,

    /// The `SimpleBlock` or `BlockGroup` that holds it.
    pub element: Element,

    /// The group's other elements. A [`BLOCK_ADDITIONS`](crate::Id::BLOCK_ADDITIONS) or
    /// [`CODEC_STATE`](crate::Id::CODEC_STATE) here changes what the frames decode to.
    pub other: Vec<Element>,

    /// Where its frames are.
    pub(crate) frames: Frames,

    /// Everything in it after its track number and time: flags, lacing and frames.
    pub(crate) stored: Range<u64>,

    /// Duration of one frame, from the track.
    pub(crate) frame: Option<u64>,

    /// Nanoseconds in one tick of the file it is from.
    pub(crate) scale: u32,
}

impl Block {
    /// Its frames as packets, in order.
    ///
    /// The block stores one time, so each later frame is one [`Track::frame`] after the last, or
    /// has no time if the track declares no frame duration. A duration stored for several frames
    /// is given to none of them.
    ///
    /// [`Track::frame`]: media_types::Track::frame
    pub fn packets(&self) -> impl Iterator<Item = Packet> + '_ {
        let last = self.frames.len() - 1;
        self.frames.payloads().enumerate().map(move |(i, payload)| {
            let mut packet = Packet::new(self.track, payload);
            packet.pts = if i == 0 { self.pts } else { self.pts_after(i) };
            packet.duration = self.duration.filter(|_| last == 0);
            packet.key = self.key;
            packet.discard.start = if i == 0 { self.discard.start } else { 0 };
            packet.discard.end = if i == last { self.discard.end } else { 0 };
            packet
        })
    }

    /// How long its frames last together in nanoseconds, if that is known: what is stored, or else what the
    /// track declares for each.
    #[must_use]
    pub fn length(&self) -> Option<u64> {
        let frames = self.frames.len() as u64;
        let declared = || self.frame?.checked_mul(frames);
        self.duration.or_else(declared)
    }

    /// Time of the frame `frames` after the first. `None` if it is unknown or does not fit.
    pub(crate) fn pts_after(&self, frames: usize) -> Option<i64> {
        let ahead = self.frame?.checked_mul(frames as u64)?;
        self.pts?.checked_add_unsigned(ahead)
    }
}

impl Element {
    /// Borrows a single codec-defined addition from this `BlockAdditions` element
    /// in [`Block::other`]. Pass the bytes of [`body`](Self::body), without the
    /// ID and size. A VP9 track with [`alpha_mode`](crate::Video::alpha_mode) 1
    /// carries its encoded alpha plane here.
    ///
    /// Returns `None` for multiple additions, a mapped ID other than 1 or a
    /// child this reader does not understand. The original element stays available
    /// for copying, without the block reader fetching the extra payload.
    ///
    /// # Errors
    ///
    /// If this is not `BlockAdditions`, the byte count is wrong, or the single
    /// addition is malformed (RFC 9559 section 5.1.3.5.2). Offsets are in the file.
    pub fn codec_addition<'a>(&self, body: &'a [u8]) -> Result<Option<&'a [u8]>, Error> {
        if self.id != Id::BLOCK_ADDITIONS {
            return Err(self.error(ErrorKind::Misplaced(self.id)));
        }
        if self.body.end.checked_sub(self.body.start) != Some(body.len() as u64) {
            return Err(self.error(ErrorKind::BadValue(self.id)));
        }
        self.addition(body)
    }

    /// Reads the start of a single codec-defined addition from a prefix of
    /// [`body`](Self::body). For example, a cut can check a VP9 keyframe header
    /// without reading the rest of the alpha picture.
    ///
    /// Returns the bytes available so far only if the headers and sizes rule out
    /// any other addition or ID. If an unread element could still follow the
    /// payload or the prefix is malformed, returns `None`. Pass the complete body
    /// to [`Self::codec_addition`] for a definitive answer and error offsets.
    #[must_use]
    pub fn codec_addition_prefix<'a>(&self, prefix: &'a [u8]) -> Option<&'a [u8]> {
        if self.id != Id::BLOCK_ADDITIONS
            || prefix.len() as u64 > self.body.end.checked_sub(self.body.start)?
        {
            return None;
        }
        self.addition(prefix).ok().flatten()
    }

    fn addition<'a>(&self, body: &'a [u8]) -> Result<Option<&'a [u8]>, Error> {
        let additions = Field {
            element: self.clone(),
            bytes: body,
        };
        let mut more = None;
        for child in additions.prefix_children(Id::BLOCK_MORE) {
            let child = child?;
            match child.id() {
                Id::VOID | Id::CRC_32 => {}
                Id::BLOCK_MORE if more.is_none() => more = Some(child),
                _ => return Ok(None),
            }
        }
        let more = more.ok_or_else(|| self.error(ErrorKind::Missing(Id::BLOCK_MORE)))?;
        let (mut id, mut data) = (None, None);
        for child in more.prefix_children(Id::BLOCK_ADDITIONAL) {
            let child = child?;
            match child.id() {
                Id::VOID | Id::CRC_32 => {}
                Id::BLOCK_ADD_ID => {
                    let value = if child.bytes.is_empty() {
                        1
                    } else {
                        child.nonzero()?
                    };
                    child.set(&mut id, value)?;
                }
                Id::BLOCK_ADDITIONAL => child.set(&mut data, child.bytes)?,
                _ => return Ok(None),
            }
        }
        let missing = || more.element.error(ErrorKind::Missing(Id::BLOCK_ADDITIONAL));
        let data = data.ok_or_else(missing)?;
        Ok((id.unwrap_or(1) == 1).then_some(data))
    }
}

/// A block's own header, and where its frames are.
#[derive(Debug)]
pub(crate) struct Head {
    /// The track's number, which is not its index.
    pub(crate) number: u64,

    /// Time from the Cluster's, in Track Ticks.
    pub(crate) time: i16,

    /// The flag byte. The top and bottom bits mean something only in a `SimpleBlock`.
    flags: u8,

    pub(crate) frames: Frames,

    /// From the flag byte to the end.
    pub(crate) stored: Range<u64>,
}

impl Head {
    /// Reads the start of the block whose contents are at `body`. `seen` begins there and may stop
    /// early.
    pub(crate) fn read(seen: &[u8], body: &Range<u64>) -> Result<Self, Unread> {
        let track = Vint::read(seen, Vint::MAX)?;
        let fixed = track.width + 3;
        let Some(&[high, low, flags]) = seen.get(track.width..fixed) else {
            return Err(Unread::Short(fixed));
        };
        let start = body.start + fixed as u64;
        if start > body.end {
            return Err(Unread::Bad);
        }
        let frames = Frames::read(
            &seen[fixed..],
            flags.shr(1_u32).bitand(0b11),
            start..body.end,
        )
        .map_err(|unread| unread.after(fixed))?;
        Ok(Self {
            number: track.value,
            time: i16::from_be_bytes([high, low]),
            flags,
            frames,
            stored: start - 1..body.end,
        })
    }

    /// `SimpleBlock` only: every frame can be decoded without another.
    pub(crate) fn is_key(&self) -> bool {
        self.flags.bitand(0x80) != 0
    }

    pub(crate) fn is_invisible(&self) -> bool {
        self.flags.bitand(0x08) != 0
    }

    /// `SimpleBlock` only: nothing depends on the frames.
    pub(crate) fn is_discardable(&self) -> bool {
        self.flags.bitand(0x01) != 0
    }
}

/// Where a block's frames are, one after the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Frames {
    /// Size of every frame but the last, which takes what remains. They fit in `range`.
    sizes: Vec<u64>,

    /// All of them.
    pub(crate) range: Range<u64>,
}

impl Frames {
    /// Reads the lacing at the start of `body`, of which `seen` holds the first bytes.
    ///
    /// A lace of one frame is accepted although writers must not make one, because there is only
    /// one way to read it.
    fn read(seen: &[u8], lacing: u8, body: Range<u64>) -> Result<Self, Unread> {
        if lacing == 0 {
            return Ok(Self {
                sizes: Vec::new(),
                range: body,
            });
        }
        let mut lace = Lace {
            bytes: seen,
            used: 0,
        };
        let laced = usize::from(lace.byte()?);
        let sizes = match lacing {
            0b01 => (0..laced).map(|_| lace.xiph()).collect::<Result<_, _>>()?,
            0b11 => lace.ebml(laced)?,
            _ => {
                let frames = laced as u64 + 1;
                let stored = body.end - body.start - 1;
                if !stored.is_multiple_of(frames) {
                    return Err(Unread::Bad);
                }
                iter::repeat_n(stored / frames, laced).collect()
            }
        };
        let range = body.start + lace.used as u64..body.end;
        let stored = sizes
            .iter()
            .try_fold(range.start, |at, &size: &u64| at.checked_add(size));
        if stored.is_some_and(|end| end <= range.end) {
            Ok(Self { sizes, range })
        } else {
            Err(Unread::Bad)
        }
    }

    /// How many there are, at least one.
    pub(crate) const fn len(&self) -> usize {
        self.sizes.len() + 1
    }

    fn payloads(&self) -> impl Iterator<Item = Payload> + '_ {
        let mut at = self.range.start;
        self.sizes
            .iter()
            .copied()
            .map(Some)
            .chain(iter::once(None))
            .map(move |size| {
                let size = size.unwrap_or(self.range.end - at);
                let payload = Payload::contiguous(at, size).expect("the sizes fit in the range");
                at += size;
                payload
            })
    }
}

/// The frame sizes at the start of a laced block (RFC 9559 section 10.3).
struct Lace<'a> {
    bytes: &'a [u8],
    used: usize,
}

impl Lace<'_> {
    fn byte(&mut self) -> Result<u8, Unread> {
        let byte = *self
            .bytes
            .get(self.used)
            .ok_or(Unread::Short(self.used + 1))?;
        self.used += 1;
        Ok(byte)
    }

    /// A size as a sum of bytes, ending with the first below 255.
    fn xiph(&mut self) -> Result<u64, Unread> {
        let mut size = 0;
        loop {
            let byte = self.byte()?;
            size += u64::from(byte);
            if byte != u8::MAX {
                return Ok(size);
            }
        }
    }

    /// The first size, then each one's difference from the one before.
    fn ebml(&mut self, laced: usize) -> Result<Vec<u64>, Unread> {
        let mut sizes: Vec<u64> = Vec::with_capacity(laced);
        for _ in 0..laced {
            let unread = &self.bytes[self.used..];
            let next = Vint::read(unread, Vint::MAX).map_err(|error| error.after(self.used))?;
            self.used += next.width;
            let size = match sizes.last() {
                Some(&last) => {
                    // Differences are stored with this much added, so that none is negative.
                    let bias = 1_i64.shl(7 * next.width - 1) - 1;
                    last.checked_add_signed(next.value.cast_signed() - bias)
                }
                None => Some(next.value),
            };
            sizes.push(size.ok_or(Unread::Bad)?);
        }
        Ok(sizes)
    }
}
