//! Copies a Matroska or `WebM` file block by block into a new one, with a new index.
//!
//! `cargo run -p media-matroska --example copy -- film.mkv new.mkv`
//!
//! `-` as the second name writes to standard output, as to a pipe. What can't be copied is named on
//! standard error. If the source breaks off, everything before that is copied.

#![expect(clippy::print_stderr, reason = "a command-line program")]

use std::env;
use std::error::Error;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::mem;
use std::ops::Range;

use media_matroska::{
    Element, Entry, Event, Header, Id, Info, Patch, Preface, Reader, Step, Target, Track, Writer,
};

/// Bytes to read at once.
const CHUNK: u64 = 256 << 10;

/// This program, as the new file names it.
const PROGRAM: &str = concat!("copy example ", env!("CARGO_PKG_VERSION"));

/// The file being copied.
struct Source {
    file: File,

    /// Offset of `bytes`.
    at: u64,

    /// The part of it that was read last.
    bytes: Vec<u8>,
}

/// What comes before the first block. The new file can start once all of it is known.
#[derive(Default)]
struct Front {
    header: Option<Header>,
    info: Option<Info>,
    tracks: Vec<Track>,

    /// Elements to pass on.
    others: Vec<Element>,
}

/// How a copy went.
struct Copied {
    /// What to write over in the new file.
    patches: Vec<Patch>,

    /// Whether the source could be read to its end.
    whole: Result<(), media_matroska::Error>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut names = env::args_os().skip(1);
    let (Some(from), Some(to)) = (names.next(), names.next()) else {
        return Err("usage: copy FROM TO".into());
    };
    let mut source = Source::open(File::open(from)?);
    if to == "-" {
        let mut out = BufWriter::new(io::stdout().lock());
        let copied = copy(&mut source, Target::Pipe, &mut out)?;
        out.flush()?;
        return Ok(copied.whole?);
    }
    // Refusing to replace a file also keeps the source from being its own copy.
    let mut out = File::create_new(to)?;
    let copied = copy(&mut source, Target::File, &mut out)?;
    for patch in copied.patches {
        out.seek(SeekFrom::Start(patch.at))?;
        out.write_all(&patch.bytes)?;
    }
    Ok(copied.whole?)
}

/// Copies everything that can be.
fn copy(
    source: &mut Source,
    target: Target,
    out: &mut impl Write,
) -> Result<Copied, Box<dyn Error>> {
    let mut reader = Reader::new();
    reader.set_len(source.file.metadata()?.len());
    let mut front = Front::default();
    let mut writer = None;
    let whole = loop {
        let event = match reader.read(source.at, &source.bytes) {
            Ok(Step::Need(range)) => {
                source.fetch(range)?;
                continue;
            }
            Ok(Step::Event(event)) => event,
            Ok(Step::Done) => break Ok(()),
            // What has been given to the writer is still good.
            Err(error) => break Err(error),
        };
        match event {
            Event::Header(header) => front.header = Some(header),
            Event::Info(info) => front.info = Some(info),
            Event::Track(track) => front.tracks.push(*track),
            Event::Block(block) => {
                let writer = match &mut writer {
                    Some(writer) => writer,
                    None => writer.insert(front.write(source, target, out)?),
                };
                let bytes = source.fetch(block.element.range())?;
                let pts = block.pts.ok_or("a block's time is unknown")?;
                if let Err(error) = writer.copy(block.track, pts, &block, bytes) {
                    eprintln!("not copied: block at byte {}: {error}", block.element.at);
                }
                out.write_all(&writer.take())?;
            }
            Event::Element(element) => match (element.id, &mut writer) {
                // About where things are in the old file. The new one has its own.
                (
                    Id::SEEK_HEAD | Id::CUES | Id::POSITION | Id::PREV_SIZE | Id::VOID | Id::CRC_32,
                    _,
                ) => {}
                (Id::TAGS | Id::CHAPTERS | Id::ATTACHMENTS, Some(writer)) => {
                    source.pass(&element, writer, out)?;
                }
                (Id::TAGS | Id::CHAPTERS | Id::ATTACHMENTS, None) => front.others.push(element),
                (id, _) => eprintln!("not copied: {id} at byte {}", element.at),
            },
            Event::Damaged(fault) => eprintln!("damaged: {fault}"),
            Event::Trailing(at) => eprintln!("not copied: everything from byte {at}"),
            Event::Segment(_) => {}
            other => eprintln!("not copied: {other:?}"),
        }
    };
    let mut writer = match (writer, &whole) {
        (Some(writer), _) => writer,
        (None, Ok(())) => front.write(source, target, out)?,
        (None, Err(error)) => return Err(error.clone().into()),
    };
    let duration = front.info.as_ref().and_then(duration);
    if let Some(duration) = duration.filter(|_| whole.is_ok()) {
        writer.lasts(duration);
    }
    let finished = writer.finish();
    out.write_all(&finished.bytes)?;
    Ok(Copied {
        patches: finished.patches,
        whole,
    })
}

/// How long the source says it lasts, in nanoseconds.
fn duration(info: &Info) -> Option<u64> {
    let duration = info.duration? * f64::from(info.timestamp_scale);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "it is above zero, and one too large becomes the largest"
    )]
    let duration = duration.round() as u64;
    Some(duration)
}

impl Front {
    /// Starts the new file.
    fn write(
        &mut self,
        source: &mut Source,
        target: Target,
        out: &mut impl Write,
    ) -> Result<Writer, Box<dyn Error>> {
        let header = self.header.as_ref().ok_or("no EBML header")?;
        let info = self.info.as_ref().ok_or("no Info")?;
        let header = source.fetch(header.element.range())?.to_vec();
        let info = source.fetch(info.element.range())?;
        let preface = Preface::copied(&header, info, PROGRAM)?;
        let mut entries = Vec::new();
        for track in &self.tracks {
            entries.push(Entry::copied(source.fetch(track.element.range())?)?);
        }
        let mut writer = Writer::new(target, &preface, &entries)?;
        for element in mem::take(&mut self.others) {
            source.pass(&element, &mut writer, out)?;
        }
        Ok(writer)
    }
}

impl Source {
    const fn open(file: File) -> Self {
        Self {
            file,
            at: 0,
            bytes: Vec::new(),
        }
    }

    /// The bytes in `range`, from memory if they are there.
    fn fetch(&mut self, range: Range<u64>) -> Result<&[u8], Box<dyn Error>> {
        let len = usize::try_from(range.end - range.start)?;
        let have = self.at..self.at + self.bytes.len() as u64;
        if range.start < have.start || range.end > have.end {
            self.at = self.file.seek(SeekFrom::Start(range.start))?;
            self.bytes.clear();
            let wanted = CHUNK.max(range.end - range.start);
            Read::by_ref(&mut self.file)
                .take(wanted)
                .read_to_end(&mut self.bytes)?;
        }
        let start = usize::try_from(range.start - self.at)?;
        let bytes = self.bytes.get(start..start + len);
        bytes.ok_or_else(|| "the file got shorter while it was being read".into())
    }

    /// Copies an element that the writer only makes room for, however large it is, or says why it
    /// can't be.
    fn pass(
        &mut self,
        element: &Element,
        writer: &mut Writer,
        out: &mut impl Write,
    ) -> Result<(), Box<dyn Error>> {
        match writer.pass(element) {
            Ok(before) => out.write_all(&before)?,
            Err(error) => {
                eprintln!("not copied: {} at byte {}: {error}", element.id, element.at);
                return Ok(());
            }
        }
        self.file.seek(SeekFrom::Start(element.at))?;
        let len = element.range().end - element.at;
        let copied = io::copy(&mut Read::by_ref(&mut self.file).take(len), out)?;
        if copied < len {
            return Err("the file got shorter while it was being read".into());
        }
        Ok(())
    }
}
