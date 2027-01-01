//! Going through all that a Matroska file holds.

use media_matroska::{Event, Reader, Step};

use crate::ErrorKind;
use crate::input::Input;

/// Goes through all that a Matroska file holds.
pub(crate) struct Scan<'a> {
    pub(crate) source: Input<'a>,

    reader: Reader,

    /// Whether the rest can't be read.
    is_over: bool,
}

impl<'a> Scan<'a> {
    /// Bytes to read at once. Only the start of each block matters, so most of a video file is never read. With
    /// less, small blocks take more reads. With much more, the operating system reads all of the file.
    pub(crate) const CHUNK: u64 = 4 << 10;

    pub(crate) fn new(source: Input<'a>) -> Self {
        let mut reader = Reader::new();
        reader.set_len(source.len);
        Self {
            source,
            reader,
            is_over: false,
        }
    }

    /// The next thing in it. What the reader can't get past is the last, as damage.
    pub(crate) fn next(&mut self) -> Result<Option<Event>, ErrorKind> {
        if self.is_over {
            return Ok(None);
        }
        loop {
            match self.reader.read(self.source.at, &self.source.bytes) {
                Ok(Step::Need(range)) => self.source.fetch(range)?,
                Ok(Step::Event(event)) => return Ok(Some(event)),
                Ok(Step::Done) => return Ok(None),
                Err(fault) => {
                    self.is_over = true;
                    return Ok(Some(Event::Damaged(fault)));
                }
            }
        }
    }
}
