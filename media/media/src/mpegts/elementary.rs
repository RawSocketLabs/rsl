//! One whole elementary stream. Validate the program assignment and every PES
//! before writing, then replay the same bounded scanner without indexing packets.

mod follow;

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use media_mpegts::Step;

use self::follow::Follow;
use super::MpegTsFault;
use crate::input::Input;
use crate::new_file::NewFile;
use crate::origin::Origin;
use crate::{Action, Codec, Error, ErrorKind, Kind, Plain, Refusal, Source, Stored};

/// A validated copy of the elementary bytes of one track in an MPEG transport stream.
///
/// Use [`Source::elementary`] to make one. The output keeps the elementary stream's
/// own framing, including start codes or ADTS headers. It has no transport or PES
/// headers, program metadata, or packet timestamps. It need not be a file that
/// [`crate::open`] can inspect.
#[derive(Clone, Debug)]
#[must_use]
pub struct ElementaryPlan<To = PathBuf> {
    /// Destination path, or `()` before naming.
    to: To,

    /// Source and stream identity, independent of the destination.
    selected: Selected,

    /// Totals from the validating pass.
    totals: Totals,
}

/// Identity as stored in the source's opening program maps.
#[derive(Clone, Debug)]
struct Selected {
    /// Reopened and checked for changes on both passes.
    from: Origin,

    /// Original transport length in bytes.
    len: u64,

    /// Dense track index in the original source.
    track: u32,

    /// Packet identifier to follow.
    pid: u16,

    /// Transport stream ID in the program association table.
    transport: u16,

    /// The stream must remain in at least one of these programs.
    programs: BTreeSet<u16>,

    /// Stream type from the program map.
    stream_type: u8,

    /// Whether video PES stream IDs are expected.
    video: bool,

    /// For display only.
    codec: Codec,
}

/// The replay must agree with the first pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Totals {
    /// Bytes in PES payloads.
    size: u64,

    /// Complete PES headers.
    packets: u64,

    /// A final unbounded PES ended only because the input did.
    at_eof: bool,
}

impl Source {
    /// Plan to extract the elementary bytes of a single MPEG-TS audio or video
    /// track, given its [index](crate::Track::index). A shared PID is copied once.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), media::Error> {
    /// let source = media::open("news.ts")?;
    /// let plan = source.elementary(0)?;
    /// println!("{plan}");
    /// plan.named("news.h264")?.run()?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Planning reads the entire transport once without decoding frames. Writing
    /// reads it again. Neither pass keeps a list of packet offsets.
    ///
    /// # Errors
    /// The track is missing or unsupported, has no payload, or cannot be followed
    /// from a complete PES start. Loss of program information, conflicting stream
    /// types, conditional access, scrambling and incomplete PES packets are errors.
    /// A video PES with no declared length can end at EOF. See
    /// [`ElementaryPlan::ends_at_input`].
    pub fn elementary(&self, track: u32) -> Result<ElementaryPlan<()>, Error> {
        let refused = |kind| Error::new(Action::Copy, self.origin().name(), kind);
        let selected = Selected::new(self, track).map_err(refused)?;
        let totals = selected.scan(io::sink(), self.origin().name())?;
        if totals.size == 0 {
            return Err(refused(ErrorKind::NoFrames));
        }
        Ok(ElementaryPlan {
            to: (),
            selected,
            totals,
        })
    }
}

impl Selected {
    fn new(source: &Source, track: u32) -> Result<Self, ErrorKind> {
        let Stored::MpegTs(stored) = source.stored() else {
            return Err(ErrorKind::ElementaryInput);
        };
        let element = stored
            .streams
            .get(track as usize)
            .ok_or(ErrorKind::NoTrack(track))?;
        let description = &source.tracks()[track as usize];
        let video = match description.kind {
            Kind::Audio => false,
            Kind::Video => true,
            _ => return Err(ErrorKind::ElementaryInput),
        };
        let pid = element.pid;
        let programs = stored
            .maps
            .values()
            .filter(|map| map.streams().any(|stream| stream.pid == pid))
            .map(media_mpegts::ProgramMap::program_number)
            .collect();
        Ok(Self {
            from: source.origin().clone(),
            len: source.size(),
            track,
            pid,
            transport: stored.associations[0].transport_stream_id(),
            programs,
            stream_type: element.stream_type.ok_or(ErrorKind::ElementaryInput)?,
            video,
            codec: description.setups[0].codec,
        })
    }

    /// All I/O for both passes. The scanner borrows at most the current packet's payload.
    fn scan(&self, mut out: impl Write, path: &Path) -> Result<Totals, Error> {
        let reading = |kind| Error::new(Action::Copy, self.from.name(), kind);
        let writing = |error: io::Error| Error::new(Action::Write, path, error);
        let refused = |at, kind| {
            reading(ErrorKind::refused(
                Some(self.track),
                Refusal::MpegTs { at, kind },
            ))
        };
        let file = self.from.open().map_err(reading)?;
        let mut input = Input::start(file, self.len).map_err(reading)?;
        let mut follow = Follow::new(self).map_err(|kind| refused(0, kind))?;
        loop {
            match follow.reader.read(input.at, &input.bytes) {
                Ok(Step::Need(range)) => {
                    input.get(range).map_err(|e| reading(e.into()))?;
                }
                Ok(Step::Packet {
                    at,
                    packet,
                    sequence,
                }) => {
                    let data = follow
                        .push(&packet, sequence)
                        .map_err(|kind| refused(at, kind))?;
                    if !data.is_empty() {
                        out.write_all(data).map_err(writing)?;
                    }
                }
                Ok(Step::Skipped { at, pid, reason }) => {
                    if pid.is_none_or(|pid| follow.needs(pid)) {
                        return Err(refused(at, MpegTsFault::Packet(reason)));
                    }
                }
                Ok(Step::Done) => break,
                Ok(_) => {
                    return Err(reading(
                        io::Error::other("unsupported transport reader event").into(),
                    ));
                }
                Err(error) => return Err(refused(error.at, MpegTsFault::Packet(error.reason))),
            }
        }
        let totals = follow.finish().map_err(|kind| refused(self.len, kind))?;
        out.flush().map_err(writing)?;
        self.from.check(input.reading()).map_err(reading)?;
        Ok(totals)
    }
}

impl<To> ElementaryPlan<To> {
    /// The index in the original transport.
    #[must_use]
    pub const fn track(&self) -> u32 {
        self.selected.track
    }

    /// The original elementary packet identifier.
    #[must_use]
    pub const fn pid(&self) -> u16 {
        self.selected.pid
    }

    /// Number of output bytes, excluding PES headers.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.totals.size
    }

    /// Number of PES packets. A packet may hold all or part of one or more frames.
    #[must_use]
    pub const fn packets(&self) -> u64 {
        self.totals.packets
    }

    /// Whether the last PES has no length and ends at the end of the input.
    /// In this case even a video frame cut short at a transport packet
    /// boundary can look complete to the transport reader.
    #[must_use]
    pub const fn ends_at_input(&self) -> bool {
        self.totals.at_eof
    }

    fn copy(&self, out: impl Write, path: &Path) -> Result<(), Error> {
        let actual = self.selected.scan(BufWriter::new(out), path)?;
        if actual != self.totals {
            return Err(Error::new(
                Action::Copy,
                self.selected.from.name(),
                ErrorKind::Changed,
            ));
        }
        Ok(())
    }

    fn describe(&self, f: &mut fmt::Formatter<'_>, path: &Path) -> fmt::Result {
        let selected = &self.selected;
        let name = Plain(&path.to_string_lossy());
        let from = Plain(&selected.from.name().to_string_lossy());
        writeln!(
            f,
            "{name}  {} elementary stream  {} bytes",
            selected.codec,
            self.size()
        )?;
        let plural = if self.packets() == 1 { "" } else { "s" };
        writeln!(
            f,
            "copies track {} (PID {}) from {from}, {} PES packet{plural} without timestamps",
            self.track(),
            self.pid(),
            self.packets()
        )?;
        if self.ends_at_input() {
            writeln!(
                f,
                "the last PES has no declared length and ends with the input"
            )?;
        }
        Ok(())
    }
}

impl ElementaryPlan<()> {
    /// Choose a destination. The extension does not change the stream's framing.
    ///
    /// # Errors
    /// Something is already at the destination or its status cannot be checked.
    pub fn named(self, path: impl Into<PathBuf>) -> Result<ElementaryPlan, Error> {
        let to = path.into();
        ElementaryPlan::check_destination(&to)?;
        Ok(ElementaryPlan {
            to,
            selected: self.selected,
            totals: self.totals,
        })
    }

    /// Write the validated elementary bytes in order, without seeking.
    ///
    /// # Errors
    /// Reading or writing failed, or the source changed. A pipe can have
    /// received bytes already. Use [`Self::named`] for atomic file output.
    pub fn write(&self, out: impl Write) -> Result<(), Error> {
        self.copy(out, Origin::Planned(None).name())
    }
}

impl ElementaryPlan {
    /// Check the output name before waiting for input from a pipe.
    /// [`Self::run`] checks again at the time of writing.
    ///
    /// # Errors
    /// The path exists or its status cannot be checked.
    pub fn check_destination(path: impl AsRef<Path>) -> Result<(), Error> {
        let path = path.as_ref();
        NewFile::check_free(path).map_err(|kind| Error::new(Action::Write, path, kind))
    }

    /// Write the file next to its destination and publish it only on success.
    ///
    /// # Errors
    /// A file is in the way, reading or writing failed, or the source changed.
    pub fn run(&self) -> Result<(), Error> {
        let new = NewFile::at(&self.to)?;
        self.copy(new.file(), &self.to)?;
        new.keep()
    }
}

impl fmt::Display for ElementaryPlan<()> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.describe(f, Origin::Planned(None).name())
    }
}

impl fmt::Display for ElementaryPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.describe(f, &self.to)
    }
}
