//! Decodes whole frames (section 9).

use alloc::vec::Vec;
use core::ops::{BitAnd, BitOr, Shl, Shr};

use crate::bits::Bits;
use crate::header::Stereo;
use crate::subframe::Subframe;
use crate::sum::FrameSum;
use crate::{Block, Error, ErrorKind, FrameHeader, StreamInfo};

/// Decodes the frames of a stream, in any order.
///
/// It keeps nothing of one frame for the next, only memory to use again.
#[derive(Clone, Debug, Default)]
pub struct Decoder {
    /// What frames that leave out their rate or sample size have.
    info: Option<StreamInfo>,

    /// A difference of two channels with 32 bits, which takes 33.
    wide: Vec<i64>,
}

impl Decoder {
    /// One for the frames of this stream. Without its [`StreamInfo`], use [`Decoder::default`]:
    /// most frames can do without, and the others are [`ErrorKind::NoInfo`].
    #[must_use]
    pub const fn new(info: StreamInfo) -> Self {
        Self {
            info: Some(info),
            wide: Vec::new(),
        }
    }

    /// Decodes the frame that is all of `packet`, as containers store them.
    ///
    /// # Errors
    ///
    /// Any but [`ErrorKind::TooLong`]. `block` is then empty.
    pub fn decode_packet(&mut self, packet: &[u8], block: &mut Block) -> Result<(), Error> {
        block.clear();
        let (header, start) = FrameHeader::read(packet, self.info.as_ref())?;
        let size = self.decode(packet, start, header, block)?;
        let extra = packet.len() - size;
        if extra > 0 {
            block.clear();
            return Err(Error::of(Some(header), ErrorKind::Extra(extra)));
        }
        Ok(())
    }

    /// Decodes the frame that `bytes` start with, and gives its size.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Short`] if the frame goes on after `bytes`: try again with more, or it is
    /// damaged if there are no more. [`ErrorKind::NoInfo`] says nothing about the frame, only that it
    /// can't be decoded alone. Any other but [`ErrorKind::Extra`] means that it is damaged. `block` is
    /// then empty.
    pub fn decode_prefix(&mut self, bytes: &[u8], block: &mut Block) -> Result<usize, Error> {
        block.clear();
        let (header, start) = FrameHeader::read(bytes, self.info.as_ref())?;
        let most = header.most_bytes();
        let frame = &bytes[..bytes.len().min(most)];
        self.decode(frame, start, header, block)
            .map_err(|mut error| {
                if error.kind == ErrorKind::Short && bytes.len() >= most {
                    error.kind = ErrorKind::TooLong;
                }
                error
            })
    }

    /// Where the first frame starts in `bytes`, if they have a whole header of one.
    ///
    /// Chance bytes can look like a header, about once in 50 MB. So if decoding fails there, search
    /// on from the byte after. The start of a header can be among the last
    /// [`FrameHeader::MAX_SIZE`]` - 1` bytes. Search those again together with what follows.
    ///
    /// Without a [`StreamInfo`], it goes past frames that need one.
    #[must_use]
    pub fn find_frame(&self, bytes: &[u8]) -> Option<usize> {
        let is_start = |at: &usize| FrameHeader::read(&bytes[*at..], self.info.as_ref()).is_ok();
        (0..bytes.len()).find(is_start)
    }

    /// Decodes the frame that `bytes` start with, whose header takes the first `start` of them. Gives
    /// the size of the frame. If there is an error, `block` is empty.
    fn decode(
        &mut self,
        bytes: &[u8],
        start: usize,
        header: FrameHeader,
        block: &mut Block,
    ) -> Result<usize, Error> {
        block.start(header);
        self.body(bytes, start, &header, &mut block.samples)
            .map_err(|kind| {
                block.clear();
                Error::of(Some(header), kind)
            })
    }

    /// Decodes what follows the header, which takes `start` bytes. Gives the size of the frame.
    fn body(
        &mut self,
        bytes: &[u8],
        start: usize,
        header: &FrameHeader,
        samples: &mut [i32],
    ) -> Result<usize, ErrorKind> {
        let mut bits = Bits::new(&bytes[start..]);
        let depth = u32::from(header.bits);
        for (index, channel) in samples
            .chunks_exact_mut(usize::from(header.samples))
            .enumerate()
        {
            let is_side = header.stereo.is_side(index);
            if is_side && depth == 32 {
                self.wide.clear();
                self.wide.resize(channel.len(), 0);
                Subframe::read(&mut bits, 33)?.decode(&mut bits, &mut self.wide)
            } else {
                Subframe::read(&mut bits, depth + u32::from(is_side))?.decode(&mut bits, channel)
            }
            .map_err(|kind| kind.in_channel(index))?;
        }
        let padded = bits
            .align()?
            .ok_or(ErrorKind::Value("padding of the frame"))?;
        let end = start + padded;
        let sum = bytes
            .get(end..)
            .and_then(<[u8]>::first_chunk)
            .ok_or(ErrorKind::Short)?;
        if u16::from_be_bytes(*sum) != FrameSum::of(&bytes[..end]) {
            return Err(ErrorKind::FrameSum);
        }
        self.join(header, samples)?;
        Ok(end + sum.len())
    }

    /// Makes left and right of two channels that are stored as something else.
    fn join(&self, header: &FrameHeader, samples: &mut [i32]) -> Result<(), ErrorKind> {
        if header.stereo == Stereo::Plain {
            return Ok(());
        }
        let (first, second) = samples.split_at_mut(usize::from(header.samples));
        let stereo = header.stereo;
        let depth = u32::from(header.bits);
        let mut outside = Outside::new(depth);
        if depth == 32 {
            let pairs = first.iter_mut().zip(second).zip(&self.wide);
            for ((first, second), &side) in pairs {
                let (left, right) = match stereo {
                    Stereo::SideRight => stereo.left_right(side, i64::from(*second)),
                    _ => stereo.left_right(i64::from(*first), side),
                };
                (*first, *second) = (outside.check(0, left), outside.check(1, right));
            }
        } else {
            for (first, second) in first.iter_mut().zip(second) {
                let (left, right) = stereo.left_right(i64::from(*first), i64::from(*second));
                (*first, *second) = (outside.check(0, left), outside.check(1, right));
            }
        }
        outside.result()
    }
}

impl Stereo {
    /// Left and right of what is stored in the first and the second channel (section 4.2).
    #[inline]
    fn left_right(self, first: i64, second: i64) -> (i64, i64) {
        match self {
            Self::Plain => (first, second),
            Self::LeftSide => (first, first - second),
            Self::SideRight => (first + second, second),
            Self::MidSide => {
                // The mean was rounded down. The sum is odd whenever the difference is.
                let sum = first.shl(1_u32).bitor(second.bitand(1));
                ((sum + second).shr(1_u32), (sum - second).shr(1_u32))
            }
        }
    }
}

/// Notes which of two channels has samples that do not fit.
struct Outside {
    /// Half of how many values there are.
    half: i64,
    depth: u32,

    /// Not 0 for a channel that has such a sample.
    found: [i64; 2],
}

impl Outside {
    fn new(depth: u32) -> Self {
        Self {
            half: 1_i64.shl(depth - 1),
            depth,
            found: [0; 2],
        }
    }

    #[inline]
    #[expect(clippy::cast_possible_truncation, reason = "`found` tells if it did")]
    fn check(&mut self, channel: usize, sample: i64) -> i32 {
        self.found[channel] = self.found[channel].bitor((sample + self.half).shr(self.depth));
        sample as i32
    }

    fn result(&self) -> Result<(), ErrorKind> {
        match self.found {
            [0, 0] => Ok(()),
            [0, _] => Err(ErrorKind::Range(1)),
            _ => Err(ErrorKind::Range(0)),
        }
    }
}
