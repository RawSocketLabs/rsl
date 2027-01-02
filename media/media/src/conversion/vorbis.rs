//! Continuous Ogg Vorbis playback with granule and selection trims.

use std::{mem, ops::Range, sync::Arc};

use media_ogg::{Event, Reader, Step};
use media_types::Payload;
use media_vorbis::{Decoder, Modes};

use super::{Decoded, ErrorKind, Input, OggStream, Piece, Reading, WavFormat};

/// One analyzed logical stream.
#[derive(Clone, Debug)]
pub(super) struct Audio {
    /// Codec setup packet for initializing each playback.
    setup: Arc<[u8]>,

    /// Audio packets and their overlap contributions.
    packets: Arc<[(Payload, u32)]>,

    /// Identification sizes in short, long order.
    sizes: [u32; 2],

    /// Output layout in Vorbis channel order (mono or left/right).
    pub(super) format: WavFormat,

    /// Visible sample range before applying any selection.
    pub(super) visible: Range<u64>,

    /// Absolute sample of the first visible frame in decoded PCM.
    pub(super) taken: Range<u64>,

    /// Silence before this track starts relative to the overall source.
    pub(super) leading: u64,
}

/// Sequential reader and PCM decoder for a planned stream.
pub(super) struct Playback<'a> {
    /// Timing and packet positions.
    audio: &'a Audio,

    /// File of compressed packets.
    input: Input<'a>,

    /// Packet synthesis state.
    decoder: Decoder,

    /// Index of the next packet.
    next: usize,

    /// Number of overlap samples before the next packet.
    passed: u64,

    /// Remaining initial silence.
    leading: u64,

    /// Number of output samples delivered.
    pub(super) written: u64,

    /// Most recently decoded samples.
    pub(super) pcm: Decoded,
}

impl Audio {
    /// Scans the stream in page order and checks its granules against packet block sizes.
    pub(super) fn scan(stream: &OggStream, mut input: Input<'_>) -> Result<Self, ErrorKind> {
        let id = stream.vorbis().ok_or(ErrorKind::VorbisTiming)?;
        let mut reader = Reader::new(input.len);
        let mut headers = 0;
        let mut setup = Vec::new();
        let mut modes = None;
        let mut packets = Vec::new();
        let mut previous = None;
        let mut total = 0_u64;
        let mut origin = None;
        let mut last = 0;
        let mut range_budget = 1 << 22;
        loop {
            let page = match reader.read(input.at, &input.bytes) {
                Ok(Step::Need(range)) => {
                    input.fetch(range)?;
                    continue;
                }
                Ok(Step::Event(Event::Page(page))) if page.stream == stream.stream.index => page,
                Ok(Step::Event(Event::Page(_) | Event::Stream(_))) => continue,
                _ => return Err(ErrorKind::VorbisTiming),
            };
            if page.is_after_gap || page.is_after_broken {
                return Err(ErrorKind::VorbisTiming);
            }
            let before = total;
            let packet_count = packets.len();
            for packet in page.packets {
                let size = packet.stored_len();
                if headers < 3 {
                    if let Some(bytes) = read_header(&mut input, &packet, headers)? {
                        modes = Modes::read(&bytes, id.channels);
                        Decoder::new(&bytes, id.channels, id.short, id.block)?;
                        setup = bytes;
                    }
                    headers += 1;
                    continue;
                }
                range_budget = usize::checked_sub(range_budget, packet.ranges().count().max(1))
                    .filter(|_| size <= Modes::MAX_BYTES)
                    .ok_or(ErrorKind::VorbisTiming)?;
                let prefix = input.start_of(&packet, 2)?;
                let block = modes
                    .as_ref()
                    .and_then(|modes| modes.block(&prefix, id.short, id.block))
                    .ok_or(media_vorbis::Error::Packet)?;
                let samples = previous
                    .replace(block)
                    .map_or(0, |previous| (previous + block) / 4);
                total += u64::from(samples);
                packets.push((packet, samples));
            }
            if !page.is_last && packets.len() == packet_count {
                continue;
            }
            let position = page
                .position
                .and_then(|value| i64::try_from(value).ok())
                .ok_or(ErrorKind::VorbisTiming)?;
            if total == 0 && position == 0 && !page.is_last {
                continue;
            }
            let offset = i64::try_from(total).map_err(|_| ErrorKind::VorbisTiming)?;
            let base = *origin.get_or_insert_with(|| {
                let first = position - offset;
                if page.is_last { first.max(0) } else { first }
            });
            let expected = base.checked_add(offset).ok_or(ErrorKind::VorbisTiming)?;
            if page.is_last {
                let earliest = expected
                    - i64::try_from(total - before).map_err(|_| ErrorKind::VorbisTiming)?;
                if page.goes_on || position < last || position < earliest || position > expected {
                    return Err(ErrorKind::VorbisTiming);
                }
                let visible = visible_samples(base, position)?;
                return Ok(Self {
                    setup: setup.into(),
                    packets: packets.into(),
                    sizes: [id.short, id.block],
                    format: WavFormat {
                        rate: id.rate,
                        channels: u16::from(id.channels),
                        bits: 16,
                        speakers: Some(if id.channels == 1 { 4 } else { 3 }),
                    },
                    taken: visible.clone(),
                    visible,
                    leading: 0,
                });
            }
            if position != expected {
                return Err(ErrorKind::VorbisTiming);
            }
            last = position;
        }
    }

    pub(super) fn play(&self, len: u64, file: Reading) -> Result<Playback<'_>, ErrorKind> {
        let decoder = Decoder::new(
            &self.setup,
            u8::try_from(self.format.channels).map_err(|_| ErrorKind::Changed)?,
            self.sizes[0],
            self.sizes[1],
        )?;
        Ok(Playback {
            audio: self,
            input: Input::new(file, len, 1 << 16),
            decoder,
            next: 0,
            passed: 0,
            leading: self.leading,
            written: 0,
            pcm: Decoded::default(),
        })
    }
}

impl Playback<'_> {
    pub(super) const fn reading(&self) -> &Reading {
        self.input.reading()
    }

    pub(super) fn next(&mut self) -> Result<Option<Piece>, ErrorKind> {
        let silence = mem::take(&mut self.leading);
        if silence != 0 {
            self.written += silence;
            return Ok(Some(Piece {
                silence,
                taken: 0..0,
            }));
        }
        while self.passed < self.audio.taken.end {
            let (packet, samples) = self
                .audio
                .packets
                .get(self.next)
                .ok_or(ErrorKind::Changed)?;
            let bytes = self.input.start_of(packet, packet.stored_len())?;
            let block = self.decoder.decode(&bytes)?;
            if block.first().map_or(0, Vec::len) != *samples as usize {
                return Err(ErrorKind::Changed);
            }
            let start = self.passed;
            self.next += 1;
            self.passed += u64::from(*samples);
            let first = self.audio.taken.start.max(start);
            let end = self.audio.taken.end.min(self.passed);
            if first < end {
                self.pcm
                    .set(*samples as usize, block.into_iter().flatten().map(pcm16));
                self.written += end - first;
                return Ok(Some(Piece {
                    silence: 0,
                    taken: usize::try_from(first - start).map_err(|_| ErrorKind::Changed)?
                        ..usize::try_from(end - start).map_err(|_| ErrorKind::Changed)?,
                }));
            }
        }
        Ok(None)
    }
}

/// Converts absolute granules into a half-open range in the decoder output.
fn visible_samples(base: i64, position: i64) -> Result<Range<u64>, ErrorKind> {
    let front = base.min(0).unsigned_abs();
    let end = position
        .checked_sub(base)
        .and_then(|sample| u64::try_from(sample).ok())
        .ok_or(ErrorKind::VorbisTiming)?;
    if front >= end {
        return Err(ErrorKind::NoFrames);
    }
    Ok(front..end)
}

/// The Vorbis PCM output of the converter, rounded and saturated to 16 bits.
#[expect(
    clippy::cast_possible_truncation,
    reason = "rounded and clamped to the signed 16-bit range"
)]
fn pcm16(sample: f64) -> i32 {
    (sample * 32768.0)
        .round_ties_even()
        .clamp(-32768.0, 32767.0) as i32
}

/// Identifies the header by ordinal and collects the setup packet.
fn read_header(
    input: &mut Input<'_>,
    packet: &Payload,
    index: usize,
) -> Result<Option<Vec<u8>>, ErrorKind> {
    let expected = [b"\x01vorbis", b"\x03vorbis", b"\x05vorbis"][index];
    if input.start_of(packet, 7)?.as_slice() != expected {
        return Err(ErrorKind::VorbisTiming);
    }
    if index != 2 {
        return Ok(None);
    }
    let size = packet.stored_len();
    if size > Modes::MAX_BYTES {
        return Err(media_vorbis::Error::Setup.into());
    }
    Ok(Some(input.start_of(packet, size)?))
}
