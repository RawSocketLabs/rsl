//! Split the ordinary sequential MP4 copy at its planned byte boundaries.

use std::io::{self, Write};

use media_types::Segments;

/// Keep at most one open file regardless of the length of the presentation.
pub(super) struct Files<'a, F, W> {
    /// Initialization section and media segments, in file order.
    layout: &'a Segments,

    /// Make a fresh writer for a single relative filename.
    create: F,

    /// Zero for initialization, then the one-based segment number.
    next: usize,

    /// The current writer, dropped before opening the next file.
    current: Option<W>,

    /// Bytes still owed to the current file.
    left: u64,
}

impl<'a, F, W: Write> Files<'a, F, W>
where
    F: FnMut(&str) -> io::Result<W>,
{
    pub(super) fn new(layout: &'a Segments, create: F) -> Self {
        Self {
            layout,
            create,
            next: 0,
            current: None,
            left: 0,
        }
    }

    /// Report a creation error against the next file, a write or flush
    /// error against the current one. No path from the input is used.
    pub(super) fn target(&self) -> String {
        let number = self.next - usize::from(self.current.is_some());
        if number == 0 {
            "init.mp4".to_owned()
        } else {
            format!("{number}.m4s")
        }
    }

    fn advance(&mut self) -> io::Result<()> {
        self.flush()?;
        self.current = None;
        let (range, file) = if self.next == 0 {
            (&self.layout.initialization, (self.create)("init.mp4")?)
        } else {
            let segment = self.layout.media.get(self.next - 1).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "more bytes than planned for DASH",
                )
            })?;
            (
                &segment.bytes,
                (self.create)(&format!("{}.m4s", self.next))?,
            )
        };
        self.left = range.end - range.start;
        self.current = Some(file);
        self.next += 1;
        Ok(())
    }

    /// The enclosing copy already flushed the last file.
    pub(super) fn finish(self) -> io::Result<()> {
        if self.left != 0 || self.next != self.layout.media.len() + 1 {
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
        if self.left == 0 {
            self.advance()?;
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
        self.current.as_mut().map_or(Ok(()), Write::flush)
    }
}
