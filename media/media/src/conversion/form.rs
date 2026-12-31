//! What a new file with converted sound is, and how samples get into it.

mod opus;

use std::ops::Range;

use crypto_legacy::RandomSource;
use crypto_legacy::digest::md5::Md5;
use media_flac::{ChannelMask, EncodeError, Encoder, Format as FlacFormat, StreamInfo};
use media_types::{Clock, Packing, Span};
use media_wav::{Format as Samples, Layout};
use os_random::OsRandom;

use crate::{Caveat, Codec, Container, ErrorKind, Flac, Kind, Length, Setup, Sound, Track};

/// What a new file is to be, down to how many samples it has.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Form {
    Wav(Layout),
    Opus(opus::Layout),
    Flac {
        format: FlacFormat,

        /// What is known before the first sample is encoded.
        info: StreamInfo,

        samples: u64,
    },
}

/// Puts samples into a new file, one after another.
#[expect(
    clippy::large_enum_variant,
    reason = "there is one for a whole conversion"
)]
pub(crate) enum Maker {
    Wav(Layout),
    Flac(FlacMaker),
    Opus(Box<opus::Maker>),
}

/// Encodes frames of the size that the encoder wants, however many samples come at once.
pub(crate) struct FlacMaker {
    format: FlacFormat,
    encoder: Encoder,

    /// The samples of each channel that are not in a frame yet.
    waiting: Vec<Vec<i32>>,

    /// Of all samples that are.
    digest: Md5,

    /// Memory to use again.
    bytes: Vec<u8>,
}

impl Form {
    /// How many samples a FLAC file can say that it has. More would be allowed, if it said nothing.
    const MOST_SAMPLES: u64 = (1 << 36) - 1;

    /// Whether sound can be converted into such a file.
    pub(crate) const fn is_made(container: Container) -> bool {
        matches!(
            container,
            Container::Wav | Container::Flac | Container::OggOpus { .. }
        )
    }

    /// A file with this many of these samples.
    pub(crate) fn new(
        container: Container,
        samples: Samples,
        count: u64,
    ) -> Result<Self, ErrorKind> {
        match container {
            Container::Wav => {
                let layout = Layout::new(samples, count);
                Ok(Self::Wav(
                    layout.map_err(|error| ErrorKind::refused(None, error))?,
                ))
            }
            Container::Flac => {
                let form = Self::flac(samples, count);
                form.map_err(|error| ErrorKind::refused(None, error))
            }
            Container::OggOpus { bitrate } => {
                let mut serial = [0; 4];
                OsRandom
                    .fill_bytes(&mut serial)
                    .map_err(|_| ErrorKind::OggSerial)?;
                opus::Layout::new(samples, count, bitrate, u32::from_le_bytes(serial))
                    .map(Self::Opus)
            }
            _ => Err(ErrorKind::OtherConversion),
        }
    }

    fn flac(samples: Samples, count: u64) -> Result<Self, EncodeError> {
        let channels = u8::try_from(samples.channels);
        let channels = channels.map_err(|_| EncodeError::Format("number of channels"))?;
        let mut format = FlacFormat::new(samples.rate, channels, samples.bits);
        format.speakers = samples.speakers.map(ChannelMask);
        let encoder = Encoder::new(format)?;
        if count > Self::MOST_SAMPLES {
            return Err(EncodeError::TooLong);
        }
        let mut info = encoder.info();
        info.samples = Some(count);
        Ok(Self::Flac {
            format,
            info,
            samples: count,
        })
    }

    /// How many input samples the second pass must deliver for each channel.
    pub(crate) const fn samples(&self) -> u64 {
        match self {
            Self::Wav(layout) => layout.samples(),
            Self::Opus(layout) => layout.samples,
            Self::Flac { samples, .. } => *samples,
        }
    }

    /// Size of the whole file, unless that depends on what the samples are.
    pub(crate) fn size(&self) -> Option<u64> {
        match self {
            Self::Wav(layout) => Some(layout.size()),
            Self::Opus(layout) => Some(layout.size),
            Self::Flac { .. } => None,
        }
    }

    /// What kind of file it is, for people.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Wav(layout) if layout.start().starts_with(b"RF64") => "WAV, RF64",
            Self::Wav(_) => "WAV",
            Self::Opus(_) => "Ogg Opus",
            Self::Flac { .. } => "FLAC",
        }
    }

    /// Report rate conversion once for the selected track, including any gaps.
    pub(crate) fn resampled(&self, track: u32) -> Option<Caveat> {
        let Self::Opus(layout) = self else {
            return None;
        };
        let from = layout.format.rate;
        let to = media_opus::RATE;
        (from != to).then_some(Caveat::Resampled { track, from, to })
    }

    /// Whether players will take the channels to be for the usual speakers, though the source does not say so.
    pub(crate) const fn assumes_speakers(&self) -> bool {
        match self {
            Self::Wav(_) => false,
            Self::Opus(layout) => layout.format.speakers.is_none(),
            Self::Flac { format, .. } => format.speakers.is_none(),
        }
    }

    /// The only track, as it is found when the file is opened.
    pub(crate) fn track(&self) -> Track {
        let layout = match self {
            Self::Wav(layout) => layout,
            Self::Flac { info, .. } => return Flac::track(info),
            Self::Opus(layout) => return layout.track(),
        };
        let format = layout.format();
        let length = Span::new(layout.samples(), Clock::per_second(format.rate));
        Track {
            index: 0,
            kind: Kind::Audio,
            setups: vec![Setup {
                codec: Codec::Pcm,
                // How the header numbers it.
                stored_name: "0x0001".into(),
                codec_string: None,
                packing: Packing::Whole,
                external: false,
                picture: None,
                sound: Some(Sound {
                    rate: Some(format.rate.into()),
                    channels: format.channels.into(),
                    bits: Some(format.bits.into()),
                }),
            }],
            language: None,
            name: None,
            start: None,
            length: Some(Length::Counted(length)),
            frame_rate: None,
        }
    }

    /// Starts to make it: appends what comes before the first sample to `output`.
    pub(crate) fn make(&self, output: &mut Vec<u8>) -> Result<Maker, ErrorKind> {
        Ok(match self {
            Self::Wav(layout) => {
                output.extend(layout.start());
                Maker::Wav(*layout)
            }
            Self::Opus(layout) => Maker::Opus(Box::new(layout.make(output)?)),
            Self::Flac { format, info, .. } => {
                let refused = |error| ErrorKind::refused(None, error);
                let encoder = Encoder::new(*format).map_err(refused)?;
                let info = FlacMaker::block(info)?;
                let start = output.len() + StreamInfo::AT;
                output.extend(encoder.start());
                output[start..][..info.len()].copy_from_slice(&info);
                Maker::Flac(FlacMaker {
                    format: *format,
                    encoder,
                    waiting: vec![Vec::new(); format.channels.into()],
                    digest: Md5::new(),
                    bytes: Vec::new(),
                })
            }
        })
    }
}

impl Maker {
    /// Appends what these samples of each channel in turn add to the file. Some of it may only come with the next.
    ///
    /// # Errors
    /// If they are not what was to come, which means that the source was changed.
    pub(crate) fn put<'a>(
        &mut self,
        channels: impl IntoIterator<Item = &'a [i32]>,
        output: &mut Vec<u8>,
    ) -> Result<(), ErrorKind> {
        match self {
            Self::Wav(layout) => {
                let put = layout.put(channels, output);
                put.map_err(|_| ErrorKind::Changed)
            }
            Self::Opus(maker) => maker.put(channels, output),
            Self::Flac(maker) => {
                let mut channels = channels.into_iter();
                for waiting in &mut maker.waiting {
                    waiting.extend(channels.next().ok_or(ErrorKind::Changed)?);
                }
                if channels.next().is_some() {
                    return Err(ErrorKind::Changed);
                }
                maker.put_frames(output)
            }
        }
    }

    /// The same for this many silent samples of every channel.
    pub(crate) fn put_silence(
        &mut self,
        samples: usize,
        output: &mut Vec<u8>,
    ) -> Result<(), ErrorKind> {
        match self {
            Self::Wav(layout) => {
                let put = layout.put_silence(samples, output);
                put.map_err(|_| ErrorKind::Changed)
            }
            Self::Opus(maker) => maker.silence(samples, output),
            Self::Flac(maker) => {
                for waiting in &mut maker.waiting {
                    waiting.resize(waiting.len() + samples, 0);
                }
                maker.put_frames(output)
            }
        }
    }

    /// Appends what comes after the last sample. For a FLAC file it also gives what to put at [`StreamInfo::AT`], if
    /// that can still be done.
    pub(crate) fn finish(self, output: &mut Vec<u8>) -> Result<Option<[u8; 34]>, ErrorKind> {
        match self {
            Self::Wav(layout) => {
                output.extend(layout.end());
                Ok(None)
            }
            Self::Opus(maker) => maker.finish(output).map(|()| None),
            Self::Flac(maker) => maker.finish(output).map(Some),
        }
    }
}

impl FlacMaker {
    /// Encodes all whole blocks that there are.
    fn put_frames(&mut self, output: &mut Vec<u8>) -> Result<(), ErrorKind> {
        let block = self.encoder.block_size();
        let waiting = self.waiting.first().map_or(0, Vec::len);
        let ready = waiting - waiting % block;
        for at in (0..ready).step_by(block) {
            let samples = self.waiting.iter().map(|channel| &channel[at..at + block]);
            let encoded = self.encoder.encode(samples, output);
            encoded.map_err(|_| ErrorKind::Changed)?;
        }
        self.digest(0..ready)?;
        for channel in &mut self.waiting {
            channel.drain(..ready);
        }
        Ok(())
    }

    /// Adds these of the waiting samples to the checksum.
    fn digest(&mut self, samples: Range<usize>) -> Result<(), ErrorKind> {
        self.bytes.clear();
        let samples = self.waiting.iter().map(|channel| &channel[samples.clone()]);
        let put = self.format.put_md5_input(samples, &mut self.bytes);
        put.map_err(|_| ErrorKind::Changed)?;
        // It takes 2^61 bytes, which no file holds.
        let update = self.digest.update(&self.bytes);
        update.map_err(|_| ErrorKind::TimeRange)
    }

    fn finish(mut self, output: &mut Vec<u8>) -> Result<[u8; 34], ErrorKind> {
        let rest = self.waiting.first().map_or(0, Vec::len);
        self.digest(0..rest)?;
        let sum = self.digest.finalize().into_bytes();
        let samples = self.waiting.iter().map(Vec::as_slice);
        let info = self.encoder.finish(samples, Some(sum), output);
        Self::block(&info.map_err(|_| ErrorKind::Changed)?)
    }

    /// `info` as it is in the file.
    fn block(info: &StreamInfo) -> Result<[u8; 34], ErrorKind> {
        info.write().map_err(|_| ErrorKind::Changed)
    }
}
