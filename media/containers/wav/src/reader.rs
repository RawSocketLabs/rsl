//! Finds out what is in a file.

use core::ops::{BitAnd, Range, Shl, Shr};

use crate::chunk::{Chunk, Code, DataChunk, DataLength, Signature};
use crate::{Error, ErrorKind, FormatChunk};

/// What a [`Reader`] wants next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// It needs these bytes, all of them in one call. They always are within the file.
    Need(Range<u64>),

    /// It read something.
    Event(Event),

    /// The file is finished.
    Done,
}

/// Something in the file, in the order the file holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The file is a WAV file of this kind.
    Header(Signature),

    /// What the samples are. There is one of these, before [`Data`](Self::Data).
    Format(FormatChunk),

    /// Where the samples are. There is one of these.
    Data(DataChunk),

    /// Something else, whose contents are not read. A `ds64` chunk that was used is not reported.
    Chunk(Chunk),

    /// This is wrong with the file, but it could be read on.
    Damaged(Error),

    /// From here on there are bytes that do not belong to the file: after the end that it states, or no chunk.
    Trailing(u64),
}

/// Reads one WAV, RF64 or BW64 file, doing no I/O itself.
///
/// Call [`read`](Self::read) with whatever bytes are at hand until it returns [`Step::Done`]. When it needs others it
/// says which. It asks for headers and never for samples, so it takes only a few small reads.
#[derive(Clone, Debug)]
pub struct Reader {
    /// The size of the file.
    len: u64,

    /// Offset of the next chunk.
    at: u64,

    /// The start of the chunk at `at`, once it was at hand. What is asked for next may be far from it.
    head: Option<(Code, u32)>,

    /// If the last chunk has an odd size, where it ends, one byte before `at`.
    odd_end: Option<u64>,

    /// What the file starts with, once that is known.
    signature: Option<Signature>,

    /// Where the file ends as it says itself. `None` if it does not.
    stated_end: Option<u64>,

    /// How many bytes of samples there are if the 32 bits of the chunk can't say it.
    long_data: Option<u64>,

    /// How many samples of every channel there are, if `ds64` says so.
    long_count: Option<u64>,

    has_long_sizes: bool,

    /// How many bytes of samples belong together, once the format is known.
    block_align: Option<u16>,

    has_data: bool,

    /// How many chunks there were.
    chunks: u32,

    state: State,
}

/// How far a [`Reader`] is.
#[derive(Clone, Debug)]
enum State {
    Reading,
    Done,
    Failed(Error),
}

/// The bytes that are at hand.
#[derive(Clone, Copy, Debug)]
struct Window<'a> {
    at: u64,
    bytes: &'a [u8],
}

impl Window<'_> {
    fn get(&self, range: Range<u64>) -> Result<&[u8], Stop> {
        let offset = |at: u64| usize::try_from(at.checked_sub(self.at)?).ok();
        offset(range.start)
            .zip(offset(range.end))
            .and_then(|(start, end)| self.bytes.get(start..end))
            .ok_or(Stop::Need(range))
    }

    /// The code and the size of the chunk at `at`.
    fn head(&self, at: u64) -> Result<(Code, u32), Stop> {
        let head = self.get(at..at + Reader::HEAD)?;
        let &[a, b, c, d, ref size @ ..] = head else {
            return Err(Stop::Need(at..at + Reader::HEAD));
        };
        let size = size.first_chunk().copied().unwrap_or_default();
        Ok((Code([a, b, c, d]), u32::from_le_bytes(size)))
    }
}

/// Why there is no event.
#[derive(Debug)]
enum Stop {
    Need(Range<u64>),
    Failed(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

impl Reader {
    /// The code and the size of a chunk.
    const HEAD: u64 = 8;

    /// What a file starts with: `RIFF`, its size and `WAVE`.
    const START: u64 = 12;

    /// What is read of `ds64`: the size of the file, of the samples, and how many of those there are.
    const LONG_SIZES: u64 = 24;

    /// The most chunks that a file may have. Hardly any has ten.
    const MOST_CHUNKS: u32 = 1 << 16;

    /// A reader for a file that has `len` bytes. Whatever comes through a pipe has to be stored first, as some files
    /// can only be understood if their size is known.
    #[must_use]
    pub const fn new(len: u64) -> Self {
        Self {
            len,
            at: 0,
            head: None,
            odd_end: None,
            signature: None,
            stated_end: None,
            long_data: None,
            long_count: None,
            has_long_sizes: false,
            block_align: None,
            has_data: false,
            chunks: 0,
            state: State::Reading,
        }
    }

    /// Whether a file can be a WAV file if it starts with these bytes, which may be fewer than it takes to know.
    #[must_use]
    pub fn may_start_with(start: &[u8]) -> bool {
        let (riff, wave) = start.split_at(start.len().min(4));
        let wave = wave.get(4..).unwrap_or_default();
        let is_riff = [b"RIFF", b"RF64", b"BW64"]
            .iter()
            .any(|code| code.starts_with(riff));
        is_riff && b"WAVE".starts_with(&wave[..wave.len().min(4)])
    }

    /// Reads on, given that `bytes` are the file's from offset `at`.
    ///
    /// Bytes other than the ones it last asked for are fine: it asks again. An error is final, and every later call
    /// returns it again.
    ///
    /// # Errors
    ///
    /// If it is not a WAV file, if it has no samples or does not say what they are, or if it is damaged so that the next
    /// chunk can't be found. Everything before that has been returned by then.
    pub fn read(&mut self, at: u64, bytes: &[u8]) -> Result<Step, Error> {
        match &self.state {
            State::Reading => {}
            State::Done => return Ok(Step::Done),
            State::Failed(error) => return Err(error.clone()),
        }
        match self.next(Window { at, bytes }) {
            Ok(Some(event)) => Ok(Step::Event(event)),
            Ok(None) => {
                self.state = State::Done;
                Ok(Step::Done)
            }
            Err(Stop::Need(range)) => Ok(Step::Need(range)),
            Err(Stop::Failed(error)) => {
                self.state = State::Failed(error.clone());
                Err(error)
            }
        }
    }

    /// The next event. `None` at the end.
    fn next(&mut self, window: Window<'_>) -> Result<Option<Event>, Stop> {
        if self.signature.is_none() {
            return self.start(window).map(Some);
        }
        loop {
            if let Some(damage) = self.align(window)? {
                return Ok(Some(damage));
            }
            let at = self.at;
            if at >= self.len {
                return if self.has_data {
                    Ok(None)
                } else {
                    Err(Error::new(self.len, ErrorKind::Missing(self.missing())).into())
                };
            }
            let is_over = self.stated_end.is_some_and(|end| at >= end);
            let is_cut = self.len - at < Self::HEAD;
            if self.has_data && (is_over || is_cut) {
                return Ok(Some(self.trail()));
            }
            if is_cut {
                return Err(Error::new(at, ErrorKind::Truncated).into());
            }
            let (code, size) = match self.head {
                Some(head) => head,
                None => *self.head.insert(window.head(at)?),
            };
            if !code.is_printable() {
                return if self.has_data {
                    Ok(Some(self.trail()))
                } else {
                    Err(Error::new(at, ErrorKind::BadChunk).into())
                };
            }
            if self.chunks >= Self::MOST_CHUNKS {
                let error = Error::new(at, ErrorKind::TooManyChunks);
                if !self.has_data {
                    return Err(error.into());
                }
                self.at = self.len;
                return Ok(Some(Event::Damaged(error)));
            }
            let event = match code {
                Code::DATA if !self.has_data => self.data(size, window)?,
                _ => self.chunk(code, size, window)?,
            };
            self.chunks += 1;
            if event.is_some() {
                return Ok(event);
            }
        }
    }

    /// The first of the chunks that every file needs and this one lacks.
    const fn missing(&self) -> Code {
        if self.block_align.is_some() {
            Code::DATA
        } else {
            Code::FMT
        }
    }

    /// Ends here, where there is no chunk of this file.
    const fn trail(&mut self) -> Event {
        let at = self.at;
        self.at = self.len;
        Event::Trailing(at)
    }

    fn start(&mut self, window: Window<'_>) -> Result<Event, Stop> {
        let not_wav = Error::new(0, ErrorKind::NotWav);
        if self.len < Self::START {
            return Err(not_wav.into());
        }
        // All at once, as nothing is kept of it before the end.
        window.get(0..Self::START)?;
        let (code, size) = window.head(0)?;
        let signature = match &code.0 {
            b"RIFF" => Signature::Riff,
            b"RF64" => Signature::Rf64,
            b"BW64" => Signature::Bw64,
            _ => return Err(not_wav.into()),
        };
        if window.get(Self::HEAD..Self::START)? != b"WAVE" {
            return Err(not_wav.into());
        }
        self.state_end(size.into(), u32::MAX.into());
        self.signature = Some(signature);
        self.at = Self::START;
        Ok(Event::Header(signature))
    }

    /// Takes note of the size that the file states of itself. It does not say if it is 0 or `unknown`.
    fn state_end(&mut self, size: u64, unknown: u64) {
        let is_known = size != 0 && size != unknown;
        self.stated_end = is_known.then(|| size.saturating_add(Self::HEAD));
    }

    /// Every chunk starts at an even place, but some programs forget that. If only the odd one has a chunk, reads on
    /// from there and says so.
    fn align(&mut self, window: Window<'_>) -> Result<Option<Event>, Stop> {
        let Some(end) = self.odd_end.filter(|&end| end < self.len) else {
            return Ok(None);
        };
        if let Some(stated) = self.stated_end.filter(|_| self.has_data)
            && stated <= end + 1
        {
            // No chunk of this file comes after it. What is there starts right away, or after a zero.
            if stated <= end && window.get(end..end + 1)? != [0] {
                self.at = end;
            }
            self.odd_end = None;
            return Ok(None);
        }
        // Both places at once, as nothing is kept of the first.
        window.get(end..self.len.min(end.saturating_add(1 + Self::HEAD)))?;
        // One byte off, a chunk before silence can look like another, so these two names count first.
        let is_odd = self.is_chunk(end, window)?
            && (matches!(window.head(end)?.0, Code::FMT | Code::DATA)
                || !self.is_chunk(end + 1, window)?);
        self.odd_end = None;
        Ok(is_odd.then(|| {
            self.at = end;
            Event::Damaged(Error::new(end, ErrorKind::Unpadded))
        }))
    }

    /// Whether there is a chunk that ends within the file. The size of the samples is often wrong, so that is not
    /// looked at.
    fn is_chunk(&self, at: u64, window: Window<'_>) -> Result<bool, Stop> {
        let body = at.checked_add(Self::HEAD);
        let Some(body) = body.filter(|&body| body <= self.len) else {
            return Ok(false);
        };
        let (code, size) = window.head(at)?;
        let fits = u64::from(size) <= self.len - body || code == Code::DATA;
        Ok(code.is_printable() && fits)
    }

    /// Reads any chunk but that with the samples, and moves on to the next.
    fn chunk(&mut self, code: Code, size: u32, window: Window<'_>) -> Result<Option<Event>, Stop> {
        let at = self.at;
        let body = at + Self::HEAD;
        let body = body..body.saturating_add(size.into());
        let failed = |kind| Err(Stop::from(Error::new(at, kind)));
        if body.end > self.len {
            if !self.has_data {
                return failed(ErrorKind::Truncated);
            }
            self.at = self.len;
            let error = Error::new(at, ErrorKind::Truncated);
            return Ok(Some(Event::Damaged(error)));
        }
        let is_long = self.signature != Some(Signature::Riff);
        let event = match code {
            Code::FMT if self.block_align.is_none() => {
                if u64::from(size) > FormatChunk::MOST {
                    return failed(ErrorKind::TooLarge(code));
                }
                let Some(format) = FormatChunk::read(at, window.get(body.clone())?) else {
                    return failed(ErrorKind::BadValue(code));
                };
                self.block_align = Some(format.block_align);
                Some(Event::Format(format))
            }
            Code::DS64 if is_long && !self.has_long_sizes && !self.has_data => {
                if u64::from(size) < Self::LONG_SIZES {
                    return failed(ErrorKind::BadValue(code));
                }
                let sizes = window.get(body.start..body.start + Self::LONG_SIZES)?;
                let (sizes, _) = sizes.as_chunks::<8>();
                let mut sizes = sizes.iter().map(|&size| u64::from_le_bytes(size));
                self.has_long_sizes = true;
                // The 32 bits at the start count if they can say it.
                if let Some(size) = sizes.next()
                    && self.stated_end.is_none()
                {
                    self.state_end(size, u64::MAX);
                }
                self.long_data = sizes.next();
                self.long_count = sizes.next();
                None
            }
            Code::FMT | Code::DATA => {
                let error = Error::new(at, ErrorKind::Duplicate(code));
                Some(Event::Damaged(error))
            }
            Code::DS64 if self.has_long_sizes => {
                let error = Error::new(at, ErrorKind::Duplicate(code));
                Some(Event::Damaged(error))
            }
            _ => Some(Event::Chunk(Chunk {
                at,
                code,
                body: body.clone(),
            })),
        };
        self.move_to(body.end);
        Ok(event)
    }

    /// Finds out how many samples there are, and moves on to what comes after them.
    fn data(&mut self, size: u32, window: Window<'_>) -> Result<Option<Event>, Stop> {
        let at = self.at;
        let Some(align) = self.block_align else {
            return Err(Error::new(at, ErrorKind::Missing(Code::FMT)).into());
        };
        let start = at + Self::HEAD;
        let room = self.len - start;
        let long = self.long_data.filter(|_| size == u32::MAX);
        let stated = match long {
            Some(size) => self.true_size(start, size, align, window)?,
            None => size.into(),
        };
        let is_unknown = match long {
            Some(0) | None => self.is_placeholder(start..start + stated, align, window)?,
            Some(size) => size == u64::MAX,
        };
        let length = if is_unknown {
            DataLength::Open
        } else if stated > room {
            DataLength::Short {
                missing: stated - room,
            }
        } else if self.wraps() && (room - stated).shr(32_u32) > 0 {
            DataLength::Wrapped
        } else {
            DataLength::Stated
        };
        let size = match length {
            DataLength::Stated => stated,
            DataLength::Wrapped => stated + (room - stated).shr(32_u32).shl(32_u32),
            DataLength::Open | DataLength::Short { .. } => room,
        };
        if self.wraps() {
            self.stated_end = None;
        }
        self.has_data = true;
        self.move_to(start + size);
        Ok(Some(Event::Data(DataChunk {
            at,
            body: start..start + size,
            stated,
            length,
        })))
    }

    /// How many bytes of samples there are at `start` if `ds64` says that it is `size`.
    ///
    /// ffmpeg counts everything up to the end of the file there: the byte that makes an odd size even, and the chunk
    /// with the peaks. The number of samples is right then. It is only gone by if just such a thing is what is left, as
    /// it can be anything if the samples are compressed.
    fn true_size(
        &self,
        start: u64,
        size: u64,
        align: u16,
        window: Window<'_>,
    ) -> Result<u64, Stop> {
        let counted = self.long_count.unwrap_or(0).checked_mul(align.into());
        let Some(counted) = counted.filter(|&counted| counted > 0 && counted < size) else {
            return Ok(size);
        };
        let (Some(end), Some(stated_end)) = (start.checked_add(counted), start.checked_add(size))
        else {
            return Ok(size);
        };
        let is_odd = end % 2 == 1;
        let next = end.saturating_add(is_odd.into());
        // Both at once, as nothing is kept of the first.
        let needed = end..stated_end.min(next.saturating_add(Self::HEAD));
        if needed.end > self.len {
            return Ok(size);
        }
        let is_padded = window.get(needed)?.first() == Some(&0) || !is_odd;
        let is_rest = if stated_end <= next {
            // Only the byte that fills it up.
            true
        } else if let Some(left) = (stated_end - next).checked_sub(Self::HEAD) {
            let (code, rest) = window.head(next)?;
            let rest = u64::from(rest);
            code.is_printable() && (rest == left || rest + rest % 2 == left)
        } else {
            false
        };
        Ok(if is_padded && is_rest { counted } else { size })
    }

    /// Whether the size of the file did not fit into 32 bits, and has only the lowest 32 of itself.
    fn wraps(&self) -> bool {
        let size = self.len.saturating_sub(Self::HEAD);
        let stated = self.stated_end.unwrap_or(Self::HEAD) - Self::HEAD;
        let is_long = size.shr(32_u32) > 0;
        is_long && stated == size.bitand(0xFFFF_FFFF)
    }

    /// Whether samples only have this size because the program could not know it.
    ///
    /// Some leave it at 0. ffmpeg states all bits set, arecord 2 GiB, and sox 4 KiB less than that, or the last whole
    /// sample of every channel before it.
    fn is_placeholder(
        &self,
        body: Range<u64>,
        align: u16,
        window: Window<'_>,
    ) -> Result<bool, Stop> {
        /// The size that sox starts from.
        const SOX: u64 = 0x7FFF_F000;
        let size = body.end - body.start;
        if size == 0 && body.start < self.len {
            // There are none if the file says that it goes on, and does so with a chunk.
            let is_true = self.goes_on_after(body.end) && self.is_chunk(body.end, window)?;
            return Ok(!is_true);
        }
        let is_sox = size == SOX - SOX.checked_rem(align.into()).unwrap_or(0);
        if !is_sox && !matches!(size, SOX..=0x8000_0000 | 0xFFFF_F000..) {
            return Ok(false);
        }
        // It is the true size nevertheless if they end with the file, or if the same goes for them.
        let next = body.end.saturating_add(body.end % 2);
        let is_true = body.end == self.len
            || next == self.len
            || (self.goes_on_after(next) || self.wraps()) && self.is_chunk(next, window)?;
        Ok(!is_true)
    }

    /// Whether the file says that it does not end here yet.
    fn goes_on_after(&self, at: u64) -> bool {
        self.stated_end.is_some_and(|end| end > at)
    }

    /// Goes on after a chunk that ends here.
    fn move_to(&mut self, end: u64) {
        let is_odd = end % 2 == 1;
        self.head = None;
        self.odd_end = is_odd.then_some(end);
        self.at = end.saturating_add(is_odd.into());
    }
}
