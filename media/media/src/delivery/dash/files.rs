//! Split the ordinary sequential MP4 copy at its planned byte boundaries.

use std::io::{self, Write};

use media_types::Segments;

/// Keep at most one open file regardless of the length of the presentation.
pub(super) struct Files<'a, F, W> {
    /// Initialization section and media segments, in file order.
    layout: &'a Segments,

    /// Empty for video, `audio-` for audio.
    prefix: &'static str,

    /// Make a fresh writer for a single relative filename.
    create: F,

    /// Zero for initialization, then the one-based segment number.
    next: usize,

    /// The current writer, dropped before opening the next file.
    current: Option<W>,

    /// Bytes still owed to the current file.
    left: u64,

    /// A failed create or flush must not be retried as a payload write.
    pub(super) interrupted: Option<io::Error>,
}

impl<'a, F, W: Write> Files<'a, F, W>
where
    F: FnMut(&str) -> io::Result<W>,
{
    pub(super) fn new(layout: &'a Segments, prefix: &'static str, create: F) -> Self {
        Self {
            layout,
            prefix,
            create,
            next: 0,
            current: None,
            left: 0,
            interrupted: None,
        }
    }

    /// Report a creation error against the next file, a write or flush
    /// error against the current one. No path from the input is used.
    pub(super) fn target(&self) -> String {
        let number = self.next - usize::from(self.current.is_some());
        if number == 0 {
            format!("{}init.mp4", self.prefix)
        } else {
            format!("{}{number}.m4s", self.prefix)
        }
    }

    fn advance(&mut self) -> io::Result<()> {
        self.flush()?;
        let range = if self.next == 0 {
            &self.layout.initialization
        } else {
            let segment = self.layout.media.get(self.next - 1).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "more bytes than planned for DASH",
                )
            })?;
            &segment.bytes
        };
        let name = self.target();
        let file = (self.create)(&name)?;
        self.left = range.end - range.start;
        self.current = Some(file);
        self.next += 1;
        Ok(())
    }

    /// The enclosing copy already flushed and closed the last file.
    pub(super) fn finish(self) -> io::Result<()> {
        if self.current.is_some() || self.next != self.layout.media.len() + 1 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete DASH media",
            ));
        }
        Ok(())
    }
}

impl<F, W: Write> Write for Files<'_, F, W>
where
    F: FnMut(&str) -> io::Result<W>,
{
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.left == 0
            && let Err(error) = self.advance()
        {
            // BufWriter retries Interrupted inside write_all and flush.
            // Only a write on the open file can safely be retried here.
            if error.kind() == io::ErrorKind::Interrupted {
                self.interrupted = Some(error);
                return Err(io::Error::other("interrupted DASH file change"));
            }
            return Err(error);
        }
        let count = bytes
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let file = self.current.as_mut().expect("advance opened a file");
        let n = file.write(&bytes[..count])?;
        self.left -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(file) = &mut self.current {
            file.flush()?;
            if self.left == 0 {
                // Close before the enclosing copy checks the source.
                self.current = None;
            }
        }
        Ok(())
    }
}
