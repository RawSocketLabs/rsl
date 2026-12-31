//! Plan and write a single Ogg Opus stream (RFC 7845 sections 3 to 5).

mod resample;

use media_ogg::Writer;
use media_opus::{Encoder, Head, RATE};
use media_types::{Clock, Span};
use media_wav::Format;

use self::resample::{Filter, Frame};

use crate::{ErrorKind, OggStream, Refusal, Track};

/// The second packet identifies the vendor and has no comments.
const TAGS: &[u8] = b"OpusTags\x06\0\0\0rmedia\0\0\0\0";

/// A fixed packet size makes the complete file size known before encoding.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    /// The channel order, bit depth and rate before encoding.
    pub(super) format: Format,

    /// Samples of the source that the second pass must deliver per channel.
    pub(super) samples: u64,

    /// Samples on the output clock after rounding the whole selection once.
    output: u64,

    /// Total requested bits per second, or the encoder's default.
    bitrate: Option<u32>,

    /// Serial of the one logical stream, chosen once for this plan.
    serial: u32,

    /// Last granule position including the pre-skip, without final padding.
    end: u64,

    /// Number of packets on a full audio page.
    per_page: usize,

    /// Size in bytes including the two header pages.
    pub(super) size: u64,
}

/// Unfinished encoder block and page, retained across source packet boundaries.
pub(crate) struct Maker {
    /// Convert signed integer PCM to the encoder's -1 to 1 scale.
    scale: f32,

    /// Absent for input already on the 48 kHz clock.
    filter: Option<Filter>,

    /// Receives samples on the output clock.
    blocks: Blocks,
}

/// Collects exactly one transform block before passing it to the encoder.
struct Blocks {
    /// One complete stream, including its transform history.
    encoder: Encoder,

    /// Samples waiting for the next transform, one vector per channel.
    waiting: Vec<Vec<f32>>,

    /// Writer state and pending packets.
    pages: Pages,
}

/// Audio packets for at most a second, plus room to flush the last overlap.
struct Pages {
    /// The two header pages have already been written.
    writer: Writer,

    /// Bytes per packet, including its table of contents.
    packet: usize,

    /// Decoded samples per packet.
    block: u64,

    /// Total packet bytes on a full audio page.
    limit: usize,

    /// Whole packets still to write.
    data: Vec<u8>,

    /// Granule position of the last completed page.
    position: u64,

    /// Granule position expected after the final trim.
    end: u64,
}

impl Layout {
    pub(super) fn new(
        format: Format,
        samples: u64,
        bitrate: Option<u32>,
        serial: u32,
    ) -> Result<Self, ErrorKind> {
        if !(8_000..=384_000).contains(&format.rate) {
            return Err(ErrorKind::refused(None, Refusal::OpusRate(format.rate)));
        }
        match (format.channels, format.speakers) {
            (1, None | Some(4)) | (2, None | Some(3)) => {}
            _ => return Err(ErrorKind::refused(None, Refusal::OpusChannels)),
        }
        if !(1..=32).contains(&format.bits) {
            return Err(ErrorKind::refused(None, media_opus::EncodeError::Sample));
        }
        let encoder = Self::encoder(format, bitrate)?;
        let head = encoder.head();
        // Round once across the whole selection. Even a cut shorter than
        // half an output sample gets a playable first sample.
        if samples == 0 {
            return Err(ErrorKind::NothingPlays);
        }
        let duration = Span::new(samples, Clock::per_second(format.rate));
        let output = duration
            .ticks_of(Clock::per_second(RATE))
            .and_then(|count| u64::try_from(count).ok())
            .ok_or(ErrorKind::TimeRange)?
            .max(1);
        let end = output
            .checked_add(u64::from(head.skip))
            .filter(|end| i64::try_from(*end).is_ok())
            .ok_or(ErrorKind::TimeRange)?;
        let packet = encoder.packet_bytes();
        let packets = end.div_ceil(encoder.block_size() as u64);

        // At most one second per page. Lacing limits the highest bitrates first.
        let per_page = Writer::capacity(packet).min(50);
        let full = packets / per_page as u64;
        let rest = usize::try_from(packets % per_page as u64).expect("at most 49 packets");
        let page = |bytes, count| {
            Writer::page_size(bytes, count)
                .map(|length| length as u64)
                .ok_or_else(|| ErrorKind::refused(None, media_ogg::WriteError::TooLarge))
        };
        let headers = page(head.write().len(), 1)? + page(TAGS.len(), 1)?;
        let tail = if rest == 0 { 0 } else { page(packet, rest)? };
        let size = page(packet, per_page)?
            .checked_mul(full)
            .and_then(|bytes| bytes.checked_add(headers + tail))
            .ok_or(ErrorKind::TimeRange)?;
        Ok(Self {
            format,
            samples,
            output,
            bitrate,
            serial,
            end,
            per_page,
            size,
        })
    }

    fn encoder(format: Format, bitrate: Option<u32>) -> Result<Encoder, ErrorKind> {
        let encoder = if format.channels == 1 {
            Encoder::mono()
        } else {
            Encoder::stereo()
        };
        match bitrate {
            Some(rate) => encoder
                .bitrate(rate)
                .map_err(|error| ErrorKind::refused(None, error)),
            None => Ok(encoder),
        }
    }

    /// Describe the visible samples using the reader's track conventions.
    pub(super) fn track(self) -> Track {
        let mut head = if self.format.channels == 1 {
            Head::mono()
        } else {
            Head::stereo()
        };
        head.input_rate = self.format.rate;
        OggStream::opus_track(head, self.output)
    }

    pub(super) fn make(self, output: &mut Vec<u8>) -> Result<Maker, ErrorKind> {
        let encoder = Self::encoder(self.format, self.bitrate)?;
        let mut writer = Writer::new(self.serial);
        let mut head = encoder.head();
        head.input_rate = self.format.rate;
        let header = head.write();
        let refused = |error| ErrorKind::refused(None, error);
        writer
            .write([header.as_slice()], 0, output)
            .map_err(refused)?;
        writer.write([TAGS], 0, output).map_err(refused)?;
        let packet = encoder.packet_bytes();
        let limit = packet * self.per_page;
        let block = encoder.block_size();
        let waiting = (0..self.format.channels)
            .map(|_| Vec::with_capacity(block))
            .collect();
        Ok(Maker {
            scale: 2.0_f32.powi(1 - i32::from(self.format.bits)),
            filter: (self.format.rate != RATE).then(|| Filter::new(self.format.rate, self.output)),
            blocks: Blocks {
                encoder,
                waiting,
                pages: Pages {
                    writer,
                    packet,
                    block: block as u64,
                    limit,
                    data: Vec::with_capacity(limit + packet),
                    position: 0,
                    end: self.end,
                },
            },
        })
    }
}

impl Maker {
    pub(super) fn put<'a>(
        &mut self,
        channels: impl IntoIterator<Item = &'a [i32]>,
        output: &mut Vec<u8>,
    ) -> Result<(), ErrorKind> {
        let mut channels = channels.into_iter();
        let mut planes = [&[][..]; 2];
        for plane in &mut planes[..self.blocks.waiting.len()] {
            *plane = channels.next().ok_or(ErrorKind::Changed)?;
        }
        if channels.next().is_some()
            || (self.blocks.waiting.len() == 2 && planes[0].len() != planes[1].len())
        {
            return Err(ErrorKind::Changed);
        }
        self.feed(
            planes[0].len(),
            |channel, sample| planes[channel][sample],
            output,
        )
    }

    pub(super) fn silence(&mut self, count: usize, output: &mut Vec<u8>) -> Result<(), ErrorKind> {
        self.feed(count, |_, _| 0, output)
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "the Opus encoder accepts f32 PCM"
    )]
    fn feed(
        &mut self,
        count: usize,
        sample: impl Fn(usize, usize) -> i32,
        output: &mut Vec<u8>,
    ) -> Result<(), ErrorKind> {
        let channels = self.blocks.waiting.len();
        let scale = self.scale;
        if let Some(filter) = &mut self.filter {
            for i in 0..count {
                let mut frame = [0.0; 2];
                for (channel, value) in frame.iter_mut().enumerate().take(channels) {
                    *value = sample(channel, i) as f32 * scale;
                }
                for filtered in filter.push(frame) {
                    self.blocks.push(filtered, output)?;
                }
            }
            return Ok(());
        }

        // At 48 kHz keep the direct path, extending whole planes at a time.
        let mut at = 0;
        let block = self.blocks.encoder.block_size();
        while at < count {
            let take = (block - self.blocks.waiting[0].len()).min(count - at);
            for (channel, waiting) in self.blocks.waiting.iter_mut().enumerate() {
                waiting.extend((at..at + take).map(|i| sample(channel, i) as f32 * scale));
            }
            at += take;
            if self.blocks.waiting[0].len() == block {
                self.blocks.encode(output)?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self, output: &mut Vec<u8>) -> Result<(), ErrorKind> {
        if let Some(filter) = self.filter {
            for frame in filter.finish() {
                self.blocks.push(frame, output)?;
            }
        }
        self.blocks.finish(output)
    }
}

impl Blocks {
    fn push(&mut self, frame: Frame, output: &mut Vec<u8>) -> Result<(), ErrorKind> {
        for (waiting, sample) in self.waiting.iter_mut().zip(frame) {
            waiting.push(sample);
        }
        if self.waiting[0].len() == self.encoder.block_size() {
            self.encode(output)?;
        }
        Ok(())
    }

    fn encode(&mut self, output: &mut Vec<u8>) -> Result<(), ErrorKind> {
        self.encoder
            .encode(self.waiting.iter().map(Vec::as_slice), &mut self.pages.data)
            .map_err(|error| ErrorKind::refused(None, error))?;
        for waiting in &mut self.waiting {
            waiting.clear();
        }

        // At least one packet always follows when the overlap is flushed.
        if self.pages.data.len() == self.pages.limit {
            self.pages.full(output)?;
            self.pages.data.clear();
        }
        Ok(())
    }

    fn finish(mut self, output: &mut Vec<u8>) -> Result<(), ErrorKind> {
        let padding = self
            .encoder
            .finish(self.waiting.iter().map(Vec::as_slice), &mut self.pages.data)
            .map_err(|error| ErrorKind::refused(None, error))?;
        self.pages.finish(padding, output)
    }
}

impl Pages {
    fn full(&mut self, output: &mut Vec<u8>) -> Result<(), ErrorKind> {
        let packets = self.data[..self.limit].chunks_exact(self.packet);
        self.position += packets.len() as u64 * self.block;
        self.writer
            .write(packets, self.position, output)
            .map_err(|error| ErrorKind::refused(None, error))
    }

    /// Two final packets can straddle the page boundary. If the last
    /// packet exactly fills the page, that page itself must carry EOS.
    fn finish(mut self, padding: u16, output: &mut Vec<u8>) -> Result<(), ErrorKind> {
        let start = if self.data.len() > self.limit {
            self.full(output)?;
            self.limit
        } else {
            0
        };
        let packets = self.data[start..].chunks_exact(self.packet);
        let stop = self.position + packets.len() as u64 * self.block - u64::from(padding);
        if stop != self.end {
            return Err(ErrorKind::Changed);
        }
        self.writer
            .finish(packets, stop, output)
            .map_err(|error| ErrorKind::refused(None, error))
    }
}

#[cfg(test)]
mod tests {
    use super::{Format, Layout};

    #[test]
    fn a_second_of_44100_hz_audio_has_one_clock_across_gaps_and_calls() {
        let format = Format {
            rate: 44_100,
            channels: 1,
            bits: 16,
            speakers: Some(4),
        };
        let layout = Layout::new(format, 44_100, None, 7).expect("plan");
        assert_eq!(layout.output, 48_000);
        let gap = 1_001..33_333;
        let mut input: Vec<i32> = (0..44_100).map(|i| (i % 100 - 50) * 500).collect();
        input[gap.clone()].fill(0);

        let mut together = Vec::new();
        let mut maker = layout.make(&mut together).expect("headers");
        maker
            .put([input.as_slice()], &mut together)
            .expect("all samples");
        maker.finish(&mut together).expect("last page");

        let mut apart = Vec::new();
        let mut maker = layout.make(&mut apart).expect("headers");
        for (i, sample) in input.iter().enumerate() {
            if gap.contains(&i) {
                maker.silence(1, &mut apart).expect("silence");
            } else {
                maker
                    .put([std::slice::from_ref(sample)], &mut apart)
                    .expect("one sample");
            }
        }
        maker.finish(&mut apart).expect("last page");
        assert_eq!(together.len() as u64, layout.size);
        assert!(together == apart, "packet bytes depend on input grouping");
    }
}
