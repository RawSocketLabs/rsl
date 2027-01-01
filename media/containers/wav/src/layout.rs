//! Where everything goes in a file.

use alloc::vec::Vec;
use core::ops::{BitXor, Shl, Shr};

use crate::{Format, WriteError};

/// Stands for a size that does not fit into 32 bits. In RF64, `ds64` has it then.
const IN_DS64: u32 = u32::MAX;

/// What a `ds64` chunk without a table takes.
const DS64: u32 = 28;

/// All of a WAV file but its samples.
///
/// The file is [`start`](Self::start), then the samples as [`put`](Self::put) makes them, then
/// [`end`](Self::end).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    format: Format,

    /// How many samples each channel has.
    samples: u64,

    /// How many bytes the samples take, without the one after them.
    data: u64,

    /// The bytes before the samples.
    start: u64,

    /// Whether it is RF64, as 32 bits can not state how long it is.
    is_long: bool,
}

impl Layout {
    /// A file with this many samples for each channel.
    ///
    /// # Errors
    ///
    /// [`WriteError::Format`] if WAV can not state the format, and [`WriteError::TooLong`] if the file would have 2^64
    /// bytes or more.
    pub fn new(format: Format, samples: u64) -> Result<Self, WriteError> {
        format.check()?;
        let align = format.block_align().unwrap_or_default();
        let mut layout = Self {
            format,
            samples,
            data: samples
                .checked_mul(align.into())
                .ok_or(WriteError::TooLong)?,
            // `RIFF`, its size and `WAVE`, then two chunks with a header of 8 bytes each.
            start: 12 + 8 + format.encode().len() as u64 + 8,
            is_long: false,
        };
        let size = layout.checked_size();
        if size.is_none_or(|size| size - 8 >= u64::from(IN_DS64)) {
            layout.is_long = true;
            layout.start += 8 + u64::from(DS64);
        }
        layout
            .checked_size()
            .map(|_| layout)
            .ok_or(WriteError::TooLong)
    }

    /// What the samples are.
    #[must_use]
    pub const fn format(&self) -> &Format {
        &self.format
    }

    /// How many samples each channel has.
    #[must_use]
    pub const fn samples(&self) -> u64 {
        self.samples
    }

    /// The size of the whole file in bytes.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.start + self.data + self.pad()
    }

    fn checked_size(&self) -> Option<u64> {
        self.data.checked_add(self.start + self.pad())
    }

    /// How many bytes follow the samples, as every chunk starts at an even place.
    const fn pad(&self) -> u64 {
        self.data % 2
    }

    /// What the file starts with. The samples come next.
    #[must_use]
    pub fn start(&self) -> Vec<u8> {
        let format = self.format.encode();
        let riff = self.size() - 8;
        let mut output = Vec::with_capacity(104);
        // In RF64, `ds64` has both sizes.
        let short = |size| {
            if self.is_long {
                IN_DS64
            } else {
                u32::try_from(size).unwrap_or(IN_DS64)
            }
        };
        output.extend(if self.is_long { b"RF64" } else { b"RIFF" });
        output.extend(short(riff).to_le_bytes());
        output.extend(b"WAVE");
        if self.is_long {
            output.extend(b"ds64");
            output.extend(DS64.to_le_bytes());
            output.extend(riff.to_le_bytes());
            output.extend(self.data.to_le_bytes());
            output.extend(self.samples.to_le_bytes());
            // No other chunk is that long.
            output.extend(0_u32.to_le_bytes());
        }
        output.extend(b"fmt ");
        output.extend(if format.len() == 16 { 16_u32 } else { 40 }.to_le_bytes());
        output.extend(format);
        // Some formats need a `fact` chunk here, but plain numbers do not, whichever header they have.
        output.extend(b"data");
        output.extend(short(self.data).to_le_bytes());
        output
    }

    /// What comes after the samples: a zero if they take an odd number of bytes, else nothing.
    #[must_use]
    pub const fn end(&self) -> &'static [u8] {
        if self.data % 2 == 1 { &[0] } else { &[] }
    }

    /// Appends the bytes of these samples, given as one slice for each channel.
    ///
    /// Each sample is a whole number with as many bits as [`Format::bits`] says: with 16 it is -32,768 to
    /// 32,767, and with 8 it is -128 to 127. Nothing counts them, so it is for you to
    /// give as many in all as you said there would be.
    ///
    /// # Errors
    ///
    /// [`WriteError::Channels`], [`WriteError::Uneven`] or [`WriteError::Range`] if they are not what the format
    /// says, and [`WriteError::TooLong`] if there is no memory for so many. Then `output` is as before.
    pub fn put<'a>(
        &self,
        channels: impl IntoIterator<Item = &'a [i32]>,
        output: &mut Vec<u8>,
    ) -> Result<(), WriteError> {
        let start = output.len();
        let result = self.interleave(channels, output);
        if result.is_err() {
            output.truncate(start);
        }
        result
    }

    /// Appends the bytes of this many silent samples for each channel.
    ///
    /// All of them are in memory at once, so put a long silence down in parts.
    ///
    /// # Errors
    ///
    /// [`WriteError::TooLong`] if there is no memory for so many. Then `output` is as before.
    pub fn put_silence(&self, samples: usize, output: &mut Vec<u8>) -> Result<(), WriteError> {
        let size = samples
            .checked_mul(self.align())
            .ok_or(WriteError::TooLong)?;
        output.try_reserve(size).map_err(|_| WriteError::TooLong)?;
        // Samples that fit into a byte have no sign, so the middle is not 0.
        let silence = if self.format.sample_size() == 1 {
            0x80
        } else {
            0
        };
        output.resize(output.len() + size, silence);
        Ok(())
    }

    /// How many bytes one sample of every channel takes.
    fn align(&self) -> usize {
        self.format.block_align().unwrap_or_default().into()
    }

    fn interleave<'a>(
        &self,
        channels: impl IntoIterator<Item = &'a [i32]>,
        output: &mut Vec<u8>,
    ) -> Result<(), WriteError> {
        let start = output.len();
        let mut len = 0;
        let mut channels = channels.into_iter();
        for index in 0..self.format.channels {
            let samples = channels.next().ok_or(WriteError::Channels)?;
            if index == 0 {
                len = samples.len();
                self.put_silence(len, output)?;
            }
            if samples.len() != len {
                return Err(WriteError::Uneven(index));
            }
            let unused = 32 - u32::from(self.format.bits);
            let fits = |&sample: &i32| sample.shl(unused).shr(unused) == sample;
            if !samples.iter().all(fits) {
                return Err(WriteError::Range(index));
            }
            let size = self.format.sample_size();
            let output = &mut output[start..];
            let output = output.get_mut(usize::from(index) * usize::from(size)..);
            let output = output.unwrap_or_default().chunks_mut(self.align());
            let shift = u32::from(size) * 8 - u32::from(self.format.bits);
            let samples = samples.iter().map(|&sample| sample.shl(shift));
            match size {
                // The middle is 128.
                1 => fill::<1>(output, samples.map(|sample| sample.bitxor(0x80))),
                2 => fill::<2>(output, samples),
                3 => fill::<3>(output, samples),
                _ => fill::<4>(output, samples),
            }
        }
        match channels.next() {
            Some(_) => Err(WriteError::Channels),
            None => Ok(()),
        }
    }
}

/// Puts the lowest bytes of each sample at the start of each piece.
fn fill<'a, const SIZE: usize>(
    output: impl Iterator<Item = &'a mut [u8]>,
    samples: impl Iterator<Item = i32>,
) {
    for (output, sample) in output.zip(samples) {
        if let (Some(output), Some(bytes)) = (
            output.first_chunk_mut(),
            sample.to_le_bytes().first_chunk::<SIZE>(),
        ) {
            *output = *bytes;
        }
    }
}
