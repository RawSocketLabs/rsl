//! Encodes whole frames (section 9).

use alloc::vec::Vec;

use crate::header::Stereo;
use crate::subframe::Sample;
use crate::sum::FrameSum;
use crate::{FrameHeader, Number, Setup, StreamInfo};

mod channel;
mod error;
pub(crate) mod format;
mod linear;
pub(crate) mod output;
mod partitions;

use channel::Channel;
pub use error::EncodeError;
pub use format::Format;
use linear::Window;
use output::Output;

/// Encodes a stream, one frame after the other.
///
/// Cut the samples into blocks of [`block_size`](Self::block_size), and give what is left over to
/// [`finish`](Self::finish). Decoding gives the very same samples again.
///
/// ```
/// use media_flac::{EncodeError, Encoder, Format, Setup, StreamInfo};
///
/// /// Makes a `.flac` file of these samples of 16 bits.
/// fn encode(left: &[i32], right: &[i32]) -> Result<Vec<u8>, EncodeError> {
///     let mut encoder = Encoder::new(Format::new(48_000, 2, 16))?;
///     let mut file = encoder.start();
///     let left = left.chunks_exact(encoder.block_size());
///     let right = right.chunks_exact(encoder.block_size());
///     let rest = [left.remainder(), right.remainder()];
///     for (left, right) in left.zip(right) {
///         encoder.encode([left, right], &mut file)?;
///     }
///     let info = encoder.finish(rest, None, &mut file)?;
///     // Only now it is known how many samples there are.
///     let info = info.write().expect("the encoder made it");
///     file[StreamInfo::AT..][..info.len()].copy_from_slice(&info);
///     Ok(file)
/// }
///
/// let file = encode(&[5; 10_000], &[7; 10_000])?;
/// assert_eq!(Setup::read(&file).unwrap().info.samples, Some(10_000));
/// # Ok::<(), EncodeError>(())
/// ```
///
/// Each frame can also be one packet of a container: give an empty `output` for each.
#[derive(Clone, Debug)]
pub struct Encoder {
    format: Format,

    /// How many frames there are so far.
    frames: u32,

    /// How many samples each channel has so far.
    samples: u64,

    /// The size in bytes of the smallest frame and of the largest.
    sizes: Option<(u32, u32)>,

    window: Window,

    /// Memory to use again.
    space: Vec<f64>,

    /// The channels of the frame, and for two of them their mean and difference.
    channels: Vec<Channel<i32>>,

    /// The same if the samples have 32 bits, as a difference of those takes 33.
    wide: Vec<Channel<i64>>,
}

impl Encoder {
    /// How many samples of each channel all frames but the last have. Common in other encoders, and allowed in the
    /// streamable subset.
    const BLOCK: u16 = 4096;

    /// The highest number a frame can have.
    const MOST_FRAMES: u32 = u32::MAX >> 1;

    /// One for a new stream.
    ///
    /// # Errors
    ///
    /// [`EncodeError::Format`] if FLAC can not state the format.
    pub fn new(format: Format) -> Result<Self, EncodeError> {
        format.check()?;
        Ok(Self {
            format,
            frames: 0,
            samples: 0,
            sizes: None,
            window: Window::new(usize::from(Self::BLOCK)),
            space: Vec::new(),
            channels: Vec::new(),
            wide: Vec::new(),
        })
    }

    /// How many samples of each channel a block has, except for what is left at the end.
    #[must_use]
    pub const fn block_size(&self) -> usize {
        Self::BLOCK as usize
    }

    /// What is known of the stream so far. Without its MD5 checksum, which only [`finish`](Self::finish) is told.
    #[must_use]
    pub fn info(&self) -> StreamInfo {
        StreamInfo {
            min_block: Self::BLOCK,
            max_block: Self::BLOCK,
            min_frame: self.sizes.map(|(least, _)| least),
            max_frame: self.sizes.map(|(_, most)| most),
            rate: self.format.rate,
            channels: self.format.channels,
            bits: self.format.bits,
            samples: Some(self.samples).filter(|&samples| samples > 0),
            md5: None,
        }
    }

    /// What a `.flac` file starts with, up to its first frame.
    ///
    /// It has [`info`](Self::info) in it, so get it before the first frame. Once all are written, the 34 bytes at
    /// [`StreamInfo::AT`] can be replaced by those of the info that [`finish`](Self::finish) gives. Into a pipe that
    /// is not possible, and not needed: decoders can do without, only they can't tell how long the sound is.
    #[must_use]
    #[expect(clippy::missing_panics_doc, reason = "the format was checked")]
    pub fn start(&self) -> Vec<u8> {
        Setup::start(&self.info(), self.format.unusual_speakers())
            .expect("invariant: the format was checked")
    }

    /// Appends one frame with a block of samples, given as one slice for each channel.
    ///
    /// Each sample is a whole number with as many bits as [`Format::bits`] says: with 16 it is -32,768 to 32,767.
    ///
    /// # Errors
    ///
    /// Any but [`EncodeError::Format`]. Then nothing changes, so go on with another block if you like.
    pub fn encode<'a>(
        &mut self,
        channels: impl IntoIterator<Item = &'a [i32]>,
        output: &mut Vec<u8>,
    ) -> Result<(), EncodeError> {
        let samples = self.load(channels)?;
        if samples != self.block_size() {
            return Err(EncodeError::Length);
        }
        self.put_frame(Self::BLOCK, output)
    }

    /// Appends one last frame with the samples that are left, unless there are none, and gives what is now known of the
    /// stream.
    ///
    /// `md5` is the checksum of what [`Format::put_md5_input`] gives for all samples. With it, others can check that
    /// they have the very same ones.
    ///
    /// # Errors
    ///
    /// Any but [`EncodeError::Format`]. Then `output` is as before, but the encoder is gone. To try again with other
    /// samples, keep a clone.
    pub fn finish<'a>(
        mut self,
        channels: impl IntoIterator<Item = &'a [i32]>,
        md5: Option<[u8; 16]>,
        output: &mut Vec<u8>,
    ) -> Result<StreamInfo, EncodeError> {
        let samples = self.load(channels)?;
        if samples >= self.block_size() {
            return Err(EncodeError::Length);
        }
        if samples > 0 {
            self.window = Window::new(samples);
            let samples = u16::try_from(samples).map_err(|_| EncodeError::Length)?;
            self.put_frame(samples, output)?;
        }
        Ok(StreamInfo { md5, ..self.info() })
    }

    /// Whether the difference of two channels takes more than 32 bits.
    const fn is_wide(&self) -> bool {
        self.format.channels == 2 && self.format.bits == 32
    }

    /// Checks the samples of the next frame, copies them, and gives how many each channel has.
    fn load<'a>(
        &mut self,
        channels: impl IntoIterator<Item = &'a [i32]>,
    ) -> Result<usize, EncodeError> {
        let is_wide = self.is_wide();
        let count = match self.format.channels {
            2 => 4,
            count => usize::from(count),
        };
        if is_wide {
            self.wide.resize_with(count, Channel::default);
        } else {
            self.channels.resize_with(count, Channel::default);
        }
        let (narrow, wide) = (&mut self.channels, &mut self.wide);
        self.format.check_samples(channels, |index, samples| {
            if is_wide {
                wide[index].load(samples.iter().map(|&sample| i64::from(sample)));
            } else {
                narrow[index].load(samples.iter().copied());
            }
        })
    }

    /// Appends the frame with what was loaded.
    fn put_frame(&mut self, samples: u16, output: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.frames > Self::MOST_FRAMES {
            return Err(EncodeError::TooLong);
        }
        let start = output.len();
        let header = FrameHeader {
            number: Number::Frame(self.frames),
            samples,
            rate: self.format.rate,
            bits: self.format.bits,
            channels: self.format.channels,
            stereo: Stereo::Plain,
        };
        if self.is_wide() {
            put_channels(
                header,
                &mut self.wide,
                &self.window,
                &mut self.space,
                output,
            );
        } else {
            put_channels(
                header,
                &mut self.channels,
                &self.window,
                &mut self.space,
                output,
            );
        }
        let sum = FrameSum::of(&output[start..]);
        output.extend(sum.to_be_bytes());

        #[expect(
            clippy::cast_possible_truncation,
            reason = "a frame has 132 kB at most"
        )]
        let size = (output.len() - start) as u32;
        let (least, most) = self.sizes.unwrap_or((size, size));
        self.sizes = Some((least.min(size), most.max(size)));
        self.frames += 1;
        self.samples += u64::from(samples);
        Ok(())
    }
}

/// Appends a frame without its checksum. If there are two channels, their mean and difference come after them, which
/// are computed here.
fn put_channels<T: Sample>(
    mut header: FrameHeader,
    channels: &mut [Channel<T>],
    window: &Window,
    space: &mut Vec<f64>,
    output: &mut Vec<u8>,
) {
    let depth = u32::from(header.bits);
    if let [left, right, mid, side] = channels
        && header.channels == 2
    {
        mid.combine(left, right, |left, right| (left + right) >> 1);
        side.combine(left, right, |left, right| left - right);
    }
    let is_pair = header.channels == 2;
    for (index, channel) in channels.iter_mut().enumerate() {
        let depth = depth + u32::from(is_pair && index == 3);
        channel.plan(depth, header.bits, window, space);
    }

    let mut used: &[usize] = &[0, 1, 2, 3, 4, 5, 6, 7][..usize::from(header.channels)];
    if let ([left, right, mid, side], true) = (&*channels, is_pair) {
        (header.stereo, used) = [
            (Stereo::Plain, &[0, 1], left.bits + right.bits),
            (Stereo::LeftSide, &[0, 3], left.bits + side.bits),
            (Stereo::SideRight, &[3, 1], side.bits + right.bits),
            (Stereo::MidSide, &[2, 3], mid.bits + side.bits),
        ]
        .into_iter()
        .min_by_key(|&(_, _, bits)| bits)
        .map_or((Stereo::Plain, used), |(stereo, used, _)| {
            (stereo, &used[..])
        });
    }
    header.put(output);
    let start = output.len();
    let mut writer = Output::new(output);
    let mut bits = 0;
    for &index in used {
        channels[index].write(&mut writer);
        bits += channels[index].bits;
    }
    writer.finish();
    debug_assert_eq!((output.len() - start) as u64, bits.div_ceil(8));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_that_can_not_be_numbered_are_refused() {
        let mut encoder = Encoder::new(Format::new(48_000, 1, 16)).unwrap();
        encoder.frames = Encoder::MOST_FRAMES;
        let mut output = Vec::new();
        encoder.encode([&[0; 4096][..]], &mut output).unwrap();
        let (header, _) = FrameHeader::read(&output, None).unwrap();
        assert_eq!(header.number, Number::Frame(0x7FFF_FFFF));

        let len = output.len();
        let error = encoder.encode([&[0; 4096][..]], &mut output);
        assert_eq!((error, output.len()), (Err(EncodeError::TooLong), len));
        let error = encoder.finish([&[0; 5][..]], None, &mut output);
        assert_eq!((error, output.len()), (Err(EncodeError::TooLong), len));
    }
}
