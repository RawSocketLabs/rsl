//! Finds the pages of a file and puts their packets together.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::mem;
use core::ops::Range;

use media_types::Payload;

use crate::header::Header;
use crate::{End, Error, ErrorKind, Page, Reason, Skipped, Stream};

/// What a [`Reader`] wants next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// It needs these bytes, all of them in one call. They always are within the file, and at most
    /// [`Reader::MOST`].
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
    /// A stream starts. Its first page comes next. All streams of a file start before any of them goes on.
    Stream(Stream),

    /// A page of one of the streams.
    Page(Page),

    /// Another file starts here, whose streams count from 0 again. Players play such files one after the other.
    NextFile {
        /// Offset of its first page.
        at: u64,
    },

    /// Nothing could be made of these bytes.
    Skipped(Skipped),
}

/// Reads an Ogg file, doing no I/O itself.
///
/// Call [`read`](Self::read) with whatever bytes are at hand until it returns [`Step::Done`]. When it needs others it
/// says which. Pages have a checksum, so unlike readers of other containers it asks for all bytes of the file. To
/// learn where the streams end without that, there is [`ends`](Self::ends).
#[derive(Clone, Debug)]
pub struct Reader {
    /// The size of the file.
    len: u64,

    /// Offset of the next page, or of where to look for it.
    at: u64,

    /// Where bytes start that nothing could be made of, up to `at`, and why.
    skipped: Option<(u64, Reason)>,

    /// The streams of this file by their serial numbers.
    streams: BTreeMap<u32, Joiner>,

    /// Ranges held by unfinished packets across all logical streams.
    fragments: usize,

    /// The serial numbers of pages of this file that belong to none of them.
    strays: BTreeSet<u32>,

    /// Whether all streams of this file have started.
    has_begun: bool,

    /// Whether any stream was ever found.
    has_streams: bool,

    /// The bytes that a checksum was taken of in vain.
    wasted: u64,

    /// What was found together with the event that was returned last.
    next: Option<Found>,

    state: State,
}

/// How far a [`Reader`] is.
#[derive(Clone, Copy, Debug)]
enum State {
    Reading,
    Done,
    Failed(Error),
}

/// More than one event that the first page of a stream leads to, less those that were returned.
#[derive(Clone, Debug)]
enum Found {
    Stream(Stream, Page),
    Page(Page),
}

/// Puts together the packets of a stream.
#[derive(Clone, Debug)]
struct Joiner {
    index: u32,

    /// Offset of its first page.
    at: u64,

    /// The number that its next page should have.
    number: u32,

    /// The pieces of a packet that goes on in the next page.
    open: Option<Vec<Range<u64>>>,
}

/// The bytes that are at hand.
#[derive(Clone, Copy, Debug)]
struct Window<'a> {
    at: u64,
    bytes: &'a [u8],
}

/// Why there is no event.
#[derive(Debug)]
enum Stop {
    Need(Range<u64>),
    Failed(Error),
}

impl<'a> Window<'a> {
    /// Everything from the start of `range` on, which has to be there up to its end.
    fn from(&self, range: Range<u64>) -> Result<&'a [u8], Stop> {
        let offset = |at: u64| usize::try_from(at.checked_sub(self.at)?).ok();
        offset(range.start)
            .zip(offset(range.end))
            .filter(|&(_, end)| end <= self.bytes.len())
            .and_then(|(start, _)| self.bytes.get(start..))
            .ok_or(Stop::Need(range))
    }
}

impl Joiner {
    /// Takes the next page of the stream, which starts at `at`.
    fn add(&mut self, header: &Header<'_>, at: u64, fragments: &mut usize) -> Result<Page, Stop> {
        let is_after_gap = header.number != self.number;
        self.number = header.number.wrapping_add(1);
        let open = self.open.take();
        let was_open = open.is_some();

        // Charge this stream again at the end. A gap or the end of a
        // packet frees its old ranges, even if a new packet starts here.
        *fragments -= open.as_ref().map_or(0, Vec::len);

        // A page with nothing on it says nothing about the packet, whether it has the flag or not.
        let may_go_on = header.goes_on() || header.segments.is_empty();
        let mut open = open.filter(|_| may_go_on && !is_after_gap);
        // Without its start, or without its end.
        let mut is_after_broken = was_open && open.is_none();
        let mut packets = Vec::new();
        for (place, piece) in header.pieces().enumerate() {
            let goes_on = place == 0 && header.goes_on();
            if goes_on && open.is_none() {
                is_after_broken = true;
                continue;
            }
            let range = at + piece.range.start as u64..at + piece.range.end as u64;
            if piece.is_end {
                if let Some(pieces) = open.take() {
                    packets.extend(Payload::of_pieces(pieces.into_iter().chain([range])));
                } else {
                    packets.extend(Payload::contiguous(range.start, range.end - range.start));
                }
            } else {
                let pieces = open.get_or_insert_with(Vec::new);
                if *fragments + pieces.len() >= Reader::MOST_FRAGMENTS {
                    return Err(Stop::Failed(Error::new(at, ErrorKind::TooManyFragments)));
                }
                pieces.push(range);
            }
        }
        let goes_on = open.is_some();
        *fragments += open.as_ref().map_or(0, Vec::len);
        self.open = open;
        Ok(Page {
            stream: self.index,
            range: at..at + header.page_size() as u64,
            number: header.number,
            position: header.position,
            packets,
            is_after_gap,
            is_after_broken,
            goes_on,
            is_last: header.is_last(),
        })
    }
}

impl Reader {
    /// The most bytes that a page has, and that are asked for at once.
    pub const MOST: u64 = (Header::MOST + 255 * 255) as u64;

    /// The most streams that a file may have side by side. Hardly any has three.
    const MOST_STREAMS: usize = 1 << 10;

    /// Each unfinished piece covers at least 255 bytes, so even a 120 MiB
    /// Opus comment split at every possible page boundary fits on its own.
    const MOST_FRAGMENTS: usize = 1 << 19;

    /// A checksum may be taken in vain of so many bytes, besides [`WASTE_EACH`](Self::WASTE_EACH) for each that was
    /// passed. The size of the file must not count, as that can be large at no cost.
    const WASTE: u64 = 1 << 24;
    const WASTE_EACH: u64 = 16;

    /// A reader for a file that has `len` bytes.
    #[must_use]
    pub const fn new(len: u64) -> Self {
        Self {
            len,
            at: 0,
            skipped: None,
            streams: BTreeMap::new(),
            fragments: 0,
            strays: BTreeSet::new(),
            has_begun: false,
            has_streams: false,
            wasted: 0,
            next: None,
            state: State::Reading,
        }
    }

    /// Whether a file can be an Ogg file if it starts with these bytes, which may be fewer than it takes to know.
    #[must_use]
    pub fn may_start_with(start: &[u8]) -> bool {
        start.starts_with(&Header::MARKER) || Header::MARKER.starts_with(start)
    }

    /// Reads on, given that `bytes` are the file's from offset `at`.
    ///
    /// Bytes other than the ones it last asked for are fine: it asks again. An error is final, and every later call
    /// returns it again.
    ///
    /// # Errors
    ///
    /// If no stream starts, too many do, or damage makes searching for pages too costly.
    /// Also returns [`ErrorKind::TooManyFragments`] if unfinished packets across all
    /// streams would retain more than 524,288 byte ranges between pages.
    /// Everything before that has been returned by then.
    pub fn read(&mut self, at: u64, bytes: &[u8]) -> Result<Step, Error> {
        match self.state {
            State::Reading => {}
            State::Done => return Ok(Step::Done),
            State::Failed(error) => return Err(error),
        }
        // The file can have grown since its size was taken.
        let left = usize::try_from(self.len.saturating_sub(at)).unwrap_or(usize::MAX);
        let bytes = &bytes[..bytes.len().min(left)];
        match self.next(Window { at, bytes }) {
            Ok(Some(event)) => Ok(Step::Event(event)),
            Ok(None) => {
                self.state = State::Done;
                Ok(Step::Done)
            }
            Err(Stop::Need(range)) => Ok(Step::Need(range)),
            Err(Stop::Failed(error)) => {
                self.state = State::Failed(error);
                Err(error)
            }
        }
    }

    /// The next event. `None` at the end.
    fn next(&mut self, window: Window<'_>) -> Result<Option<Event>, Stop> {
        match self.next.take() {
            Some(Found::Stream(stream, page)) => {
                self.next = Some(Found::Page(page));
                return Ok(Some(Event::Stream(stream)));
            }
            Some(Found::Page(page)) => return Ok(Some(Event::Page(page))),
            None => {}
        }
        loop {
            let at = self.at;
            if at >= self.len {
                let skipped = self.skipped();
                if skipped.is_none() && !self.has_streams {
                    let error = Error::new(self.len, ErrorKind::NoStream);
                    return Err(Stop::Failed(error));
                }
                return Ok(skipped);
            }
            let header = at..self.len.min(at.saturating_add(Header::MOST as u64));
            let bytes = window.from(header)?;
            let Some(header) = Header::read(bytes) else {
                let reason = if Header::is_cut(bytes) {
                    Reason::Truncated
                } else {
                    Reason::NoPage
                };
                self.search(bytes, reason);
                continue;
            };
            let size = header.page_size();
            if size as u64 > self.len - at {
                self.search(bytes, Reason::Truncated);
                continue;
            }
            let bytes = window.from(at..at + size as u64)?;
            if !header.fits(&bytes[..size]) {
                self.wasted += size as u64;
                if self.wasted > Self::most_waste(at) {
                    // It gets here again after that.
                    if let Some(skipped) = self.skipped() {
                        return Ok(Some(skipped));
                    }
                    let error = Error::new(at, ErrorKind::TooDamaged);
                    return Err(Stop::Failed(error));
                }
                self.search(bytes, Reason::Checksum);
                continue;
            }
            if !header.is_first() && !self.streams.contains_key(&header.serial) {
                if self.strays.len() < Self::MOST_STREAMS {
                    self.strays.insert(header.serial);
                }
                self.skip(size, Reason::NoStream);
                continue;
            }
            // What was passed over comes first, and this page is read again then.
            if let Some(skipped) = self.skipped() {
                return Ok(Some(skipped));
            }
            return self.page(&header, at).map(Some);
        }
    }

    /// How many bytes a checksum may be taken of in vain if there are `len`.
    const fn most_waste(len: u64) -> u64 {
        len.saturating_mul(Self::WASTE_EACH)
            .saturating_add(Self::WASTE)
    }

    /// Reports what was passed over up to here, if anything was.
    fn skipped(&mut self) -> Option<Event> {
        let (start, reason) = self.skipped.take()?;
        let range = start..self.at;
        Some(Event::Skipped(Skipped { range, reason }))
    }

    /// Passes over `size` bytes.
    fn skip(&mut self, size: usize, reason: Reason) {
        let (_, known) = self.skipped.get_or_insert((self.at, reason));
        *known = reason.max(*known);
        self.at += size as u64;
    }

    /// Passes over at least one byte, up to where the next page may start. `bytes` are what there is from here on.
    fn search(&mut self, bytes: &[u8], reason: Reason) {
        self.skip(Self::next_marker(bytes), reason);
    }

    /// How far it is from the start of `bytes` to the next place after it where a page may start.
    fn next_marker(bytes: &[u8]) -> usize {
        let later = bytes.get(1..).unwrap_or_default();
        let found = later
            .windows(Header::MARKER.len())
            .position(|four| *four == Header::MARKER);
        // The last three may be the start of one, but those of a file are not.
        let unknown = if bytes.len() < Header::SIZE {
            0
        } else {
            Header::MARKER.len() - 1
        };
        found.map_or(bytes.len() - unknown, |place| place + 1)
    }

    /// Takes a page with the right checksum.
    fn page(&mut self, header: &Header<'_>, at: u64) -> Result<Event, Stop> {
        self.has_begun |= !header.is_first();
        self.at += header.page_size() as u64;
        if let Some(joiner) = self.streams.get_mut(&header.serial)
            && !header.is_first()
        {
            return Ok(Event::Page(joiner.add(header, at, &mut self.fragments)?));
        }
        // No stream may start after others have gone on, nor two with the same number.
        let is_next_file =
            mem::take(&mut self.has_begun) || self.streams.contains_key(&header.serial);
        if is_next_file {
            self.streams.clear();
            self.fragments = 0;
            self.strays.clear();
        }
        if self.streams.len() >= Self::MOST_STREAMS {
            let error = Error::new(at, ErrorKind::TooManyStreams);
            return Err(Stop::Failed(error));
        }
        self.has_streams = true;
        let index = u32::try_from(self.streams.len()).unwrap_or(u32::MAX);
        let mut joiner = Joiner {
            index,
            at,
            number: header.number,
            open: None,
        };
        let page = joiner.add(header, at, &mut self.fragments)?;
        self.streams.insert(header.serial, joiner);
        let stream = Stream {
            index,
            at,
            serial: header.serial,
        };
        Ok(if is_next_file {
            self.next = Some(Found::Stream(stream, page));
            Event::NextFile { at }
        } else {
            self.next = Some(Found::Page(page));
            Event::Stream(stream)
        })
    }

    /// Where each stream that was found so far ends, by its index, given that `bytes` are the file's from offset `at` to
    /// its end.
    ///
    /// A stream is `None` if none of these pages belong to it, or those don't say when they are. All of it is `None`
    /// if there is a page of some other stream, or a stream starts again, as another file has been put behind the first
    /// then. Streams that [`read`](Self::read) came by without finding their start are passed over. If that has streams with the same numbers and starts before `at`, only [`read`](Self::read) can tell.
    ///
    /// The last page of a file can be [`MOST`](Self::MOST) bytes long, and a damaged one can come after it. So twice
    /// that much is a good amount. Call it once a page was read that is not the first of its stream, as all streams
    /// are known then.
    ///
    /// If `at` is within a page, that can have a whole Ogg page in one of its packets, which is then taken for one of
    /// the file. That is rare, and most often the result is `None`.
    #[must_use]
    pub fn ends(&self, at: u64, bytes: &[u8]) -> Option<Vec<Option<End>>> {
        let mut ends = Vec::new();
        ends.resize(self.streams.len(), None);
        let mut left = bytes;
        let mut wasted = 0;
        while !left.is_empty() {
            let header = Header::read(left);
            let page = header.and_then(|header| Some((header, left.get(..header.page_size())?)));
            let Some((header, page)) = page else {
                left = &left[Self::next_marker(left)..];
                continue;
            };
            if !header.fits(page) {
                wasted += page.len() as u64;
                if wasted > Self::most_waste(bytes.len() as u64) {
                    return None;
                }
                left = &left[Self::next_marker(left)..];
                continue;
            }
            let Some(joiner) = self.streams.get(&header.serial) else {
                if header.is_first() || !self.strays.contains(&header.serial) {
                    return None;
                }
                left = &left[page.len()..];
                continue;
            };
            let page_at = at.saturating_add((bytes.len() - left.len()) as u64);
            if header.is_first() && page_at != joiner.at {
                return None;
            }
            left = &left[page.len()..];
            let end = ends.get_mut(joiner.index as usize)?;
            let is_last = header.is_last();
            *end = match header.position {
                Some(position) => Some(End {
                    position,
                    at: page_at,
                    is_last,
                }),
                None => end.map(|end: End| End { is_last, ..end }),
            };
        }
        Some(ends)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    const FIRST: u8 = 2;
    const CONTINUED: u8 = 1;

    /// One segment. A zero length closes a packet that was exactly full.
    fn page(serial: u8, number: u8, flags: u8, size: u8) -> Vec<u8> {
        let mut bytes = vec![0; Header::SIZE + 1 + usize::from(size)];
        bytes[..4].copy_from_slice(&Header::MARKER);
        bytes[5] = flags;
        bytes[14] = serial;
        bytes[18] = number;
        bytes[26] = 1;
        bytes[27] = size;
        Header::sign(&mut bytes);
        bytes
    }

    /// Stand in for other streams holding all but two slots.
    fn near_limit(file: &[u8]) -> Reader {
        let mut reader = Reader::new(file.len() as u64);
        reader.fragments = Reader::MOST_FRAGMENTS - 2;
        reader
    }

    #[test]
    fn the_limit_is_shared_and_the_failure_is_final() {
        let file = [
            page(7, 0, FIRST, 255),
            page(8, 0, FIRST, 255),
            page(7, 1, CONTINUED, 255),
        ]
        .concat();
        let mut reader = near_limit(&file);
        for _ in 0..4 {
            assert!(matches!(reader.read(0, &file), Ok(Step::Event(_))));
        }
        let error = reader.read(0, &file).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TooManyFragments);
        assert_eq!(error.at, 2 * 283);
        assert_eq!(reader.read(0, &[]), Err(error));
    }

    #[test]
    fn closing_losing_and_chaining_packets_frees_their_ranges() {
        let file = [
            page(7, 0, FIRST, 255),
            page(8, 0, FIRST, 255),
            page(7, 1, CONTINUED, 0),
            page(8, 1, CONTINUED, 255),
            // The gap drops both fragments held by stream 8.
            page(8, 3, 0, 255),
            page(8, 4, CONTINUED, 255),
            page(9, 0, FIRST, 255),
        ]
        .concat();
        let mut reader = near_limit(&file);
        let mut counts = Vec::new();
        loop {
            match reader.read(0, &file).unwrap() {
                Step::Event(Event::Page(page)) => {
                    counts.push(reader.fragments);
                    if page.stream == 0 && page.number == 1 {
                        assert_eq!(page.packets[0].stored_len(), 255);
                    }
                }
                Step::Event(_) => {}
                Step::Done => break,
                Step::Need(_) => panic!("the whole file is present"),
            }
        }
        let max = Reader::MOST_FRAGMENTS;
        assert_eq!(counts, [max - 1, max, max - 1, max, max - 1, max, 1]);
    }
}
