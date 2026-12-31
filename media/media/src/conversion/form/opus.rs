//! Plan and write a single Ogg Opus stream (RFC 7845 sections 3 to 5).

use media_ogg::Writer;
use media_opus::{Encoder, Head, RATE};
use media_wav::Format;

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
    /// One complete stream, including its transform history.
    encoder: Encoder,

    /// Samples waiting for the next transform, one vector per channel.
    waiting: Vec<Vec<f32>>,

    /// Convert signed integer PCM to the encoder's -1 to 1 scale.
    scale: f32,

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
        if format.rate != RATE {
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
        let end = samples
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
        let head = if self.format.channels == 1 {
            Head::mono()
        } else {
            Head::stereo()
        };
        OggStream::opus_track(head, self.samples)
    }

    pub(super) fn make(self, output: &mut Vec<u8>) -> Result<Maker, ErrorKind> {
        let encoder = Self::encoder(self.format, self.bitrate)?;
        let mut writer = Writer::new(self.serial);
        let header = encoder.head().write();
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
            encoder,
            waiting,
            scale: 2.0_f32.powi(1 - i32::from(self.format.bits)),
            pages: Pages {
                writer,
                packet,
                block: block as u64,
                limit,
                data: Vec::with_capacity(limit + packet),
                position: 0,
                end: self.end,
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
        for plane in &mut planes[..self.waiting.len()] {
            *plane = channels.next().ok_or(ErrorKind::Changed)?;
        }
        if channels.next().is_some()
            || (self.waiting.len() == 2 && planes[0].len() != planes[1].len())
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
        let mut at = 0;
        let block = self.encoder.block_size();
        while at < count {
            let take = (block - self.waiting[0].len()).min(count - at);
            for (channel, waiting) in self.waiting.iter_mut().enumerate() {
                waiting.extend((at..at + take).map(|i| sample(channel, i) as f32 * self.scale));
            }
            at += take;
            if self.waiting[0].len() == block {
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
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self, output: &mut Vec<u8>) -> Result<(), ErrorKind> {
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
