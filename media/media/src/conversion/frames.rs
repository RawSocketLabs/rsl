//! Finding and decoding the frames of a FLAC file, damaged or not.

use media_flac::{Block, BlockKind, Decoder, ErrorKind as Wrong, FrameHeader, Setup};

use crate::input::Input;
use crate::origin::Reading;
use crate::{ErrorKind, Flac, Refusal};

/// Decodes one frame after the other. What is damaged is passed over.
pub(crate) struct Frames {
    input: Input<'static>,
    decoder: Decoder,
    block: Block,

    /// Where the next frame is, or what may be one.
    at: u64,

    /// Samples of all channels that were decoded, and that would have been if their frames were not damaged.
    decoded: u64,
    wasted: u64,

    /// What there is after the last good frame and can't be decoded.
    pub(crate) rest: Option<Rest>,

    /// Whether there was anything like that before a good frame.
    pub(crate) is_damaged: bool,

    /// The same, but before the first good frame.
    pub(crate) starts_damaged: bool,

    /// Where another FLAC file starts, if it ended there and not with the file.
    pub(crate) next_file: Option<u64>,

    /// Whether there are no more frames.
    pub(crate) has_ended: bool,
}

/// Bytes that no frame could be decoded from.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rest {
    pub(crate) at: u64,

    /// Whether some of them are the header of a frame.
    pub(crate) has_frames: bool,
}

impl Frames {
    /// Bytes to read at once. Hardly any frame is that long.
    const CHUNK: u64 = 1 << 20;

    /// How many more samples may be decoded in vain than are decoded well. That is a second or two of work.
    const WASTE: u64 = 1 << 28;

    pub(crate) fn new(flac: &Flac, len: u64, reading: Reading) -> Self {
        Self {
            input: Input::new(reading, len, Self::CHUNK),
            decoder: Decoder::new(flac.info),
            block: Block::new(),
            at: flac.frames,
            decoded: 0,
            wasted: 0,
            rest: None,
            is_damaged: false,
            starts_damaged: false,
            next_file: None,
            has_ended: false,
        }
    }

    /// The samples of the frame that was found last.
    pub(crate) const fn block(&self) -> &Block {
        &self.block
    }

    /// What it reads from.
    pub(crate) const fn reading(&self) -> &Reading {
        self.input.reading()
    }

    /// Decodes the next frame that is not damaged. `None` if there is none.
    pub(crate) fn next(&mut self) -> Result<Option<FrameHeader>, ErrorKind> {
        while !self.has_ended && self.at < self.input.len {
            let before = self.wasted;
            if let Some(header) = self.decode()? {
                let is_damaged = self.rest.take().is_some();
                self.is_damaged |= is_damaged;
                self.starts_damaged |= is_damaged && self.decoded == 0;
                self.decoded += Self::samples_of(&header);
                return Ok(Some(header));
            }
            let at = self.at;
            let rest = self.rest.get_or_insert(Rest {
                at,
                has_frames: false,
            });
            rest.has_frames |= self.wasted > before;
            if self.wasted > self.decoded.saturating_add(Self::WASTE) {
                return Err(ErrorKind::refused(None, Refusal::TooDamaged));
            }
            self.search()?;
        }
        self.has_ended = true;
        Ok(None)
    }

    fn samples_of(header: &FrameHeader) -> u64 {
        u64::from(header.samples) * u64::from(header.channels)
    }

    /// Has at least this many bytes from `at` on in memory, unless the file ends before.
    fn load(&mut self, least: usize) -> Result<(), ErrorKind> {
        let end = self.at.saturating_add(least as u64);
        self.input.get(self.at..end.min(self.input.len))?;
        Ok(())
    }

    /// Decodes the frame at `at` and moves on to its end. `None` if there is none, or a damaged one.
    fn decode(&mut self) -> Result<Option<FrameHeader>, ErrorKind> {
        let mut least = FrameHeader::MAX_SIZE;
        loop {
            self.load(least)?;
            let bytes = self.input.after(self.at);
            let error = match self.decoder.decode_prefix(bytes, &mut self.block) {
                Ok(size) => {
                    self.at += size as u64;
                    return Ok(self.block.header().copied());
                }
                Err(error) => error,
            };
            self.wasted += error.frame.as_ref().map_or(0, Self::samples_of);
            let is_all = self.at + bytes.len() as u64 >= self.input.len;
            if error.kind != Wrong::Short || is_all {
                return Ok(None);
            }
            least = bytes.len() * 2;
        }
    }

    /// Moves on from `at`, where no frame could be decoded, to where the next one may be. Ends there if another file
    /// starts before that.
    fn search(&mut self) -> Result<(), ErrorKind> {
        let mut skip = 1;
        loop {
            self.load(FrameHeader::MAX_SIZE)?;
            let bytes = self.input.after(self.at);
            let is_all = self.at + bytes.len() as u64 >= self.input.len;
            let frame = self.decoder.find_frame(&bytes[skip..]);
            let frame = frame.map(|at| at + skip);
            if let Some(at) = Self::find_file(&bytes[..frame.unwrap_or(bytes.len())]) {
                self.next_file = Some(self.at + at as u64);
                self.has_ended = true;
                return Ok(());
            }
            if let Some(at) = frame {
                self.at += at as u64;
                return Ok(());
            }
            if is_all {
                self.at = self.input.len;
                return Ok(());
            }
            // The start of a header can be among the last bytes.
            self.at += (bytes.len() + 1 - FrameHeader::MAX_SIZE) as u64;
            skip = 0;
        }
    }

    /// Where a FLAC file starts in `bytes`: the marker, and the header of its stream info.
    fn find_file(bytes: &[u8]) -> Option<usize> {
        let is_start = |bytes: &[u8]| {
            let header = bytes.strip_prefix(&Setup::MARKER)?.first_chunk()?;
            let (block, _) = media_flac::MetadataBlock::read(*header, 0).ok()?;
            Some(block.kind == BlockKind::StreamInfo && block.size == 34)
        };
        (0..bytes.len()).find(|&at| is_start(&bytes[at..]) == Some(true))
    }
}
