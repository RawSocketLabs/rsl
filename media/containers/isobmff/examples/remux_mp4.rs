//! Writes an MP4 or `QuickTime` file again, with its index first, so that it can play while it is still
//! arriving. The frames are copied as they are. If the source has fragments, the new file has none unless
//! they are asked for.
//!
//! `cargo run -p media-isobmff --example remux_mp4 -- film.mp4 new.mp4`
//!
//! With a number of seconds after the names, the new file has fragments that are at least that long. Each
//! starts with a key frame, so programs that take video in parts, such as browsers, can start at any of them.
//!
//! `-` as the second name writes to standard output, as to a pipe. What is not copied is named on
//! standard error.

#![expect(clippy::print_stderr, reason = "a command-line program")]

use std::env;
use std::error::Error;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;

use media_isobmff::{
    Code, Event, FileType, Index, Movie, Plan, Preface, Reader, Samples, Step, Track, TrackPreface,
};

/// Bytes to read at once.
const CHUNK: u64 = 16 << 10;

/// What the source describes.
#[derive(Default)]
struct Source {
    file_type: Option<FileType>,
    movie: Option<Movie>,
    tracks: Vec<Track>,
    samples: Vec<Samples>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut names = env::args_os().skip(1);
    let (Some(from), Some(to)) = (names.next(), names.next()) else {
        return Err("usage: remux_mp4 FROM TO [SECONDS]".into());
    };
    let seconds = names.next().map(|text| text.to_string_lossy().parse());
    let seconds: Option<u32> = seconds.transpose()?;
    let mut file = File::open(from)?;
    let source = Source::read(&mut file)?;
    let plan = source.plan(&mut file, seconds)?;
    for atom in &plan.left_out {
        eprintln!("not copied: {} at byte {}", atom.code, atom.at);
    }
    for gap in &plan.gaps {
        eprintln!(
            "gap: {} ticks at {} in track {}",
            gap.ticks, gap.at, gap.track
        );
    }
    if to == "-" {
        write(&plan, &mut file, io::stdout().lock())
    } else {
        // Refusing to replace a file also keeps the source from being its own copy.
        write(&plan, &mut file, File::create_new(to)?)
    }
}

/// Writes the new file from start to end.
fn write(plan: &Plan, file: &mut File, out: impl Write) -> Result<(), Box<dyn Error>> {
    let mut out = BufWriter::new(out);
    let mut new = &plan.bytes[..];
    for piece in &plan.pieces {
        let (before, after) = new.split_at(piece.new);
        out.write_all(before)?;
        new = after;
        let Range { start, end } = piece.range;
        file.seek(SeekFrom::Start(start))?;
        let copied = io::copy(&mut Read::by_ref(file).take(end - start), &mut out)?;
        if copied < end - start {
            return Err(format!("the frames at byte {start} are cut off").into());
        }
    }
    out.write_all(new)?;
    Ok(out.flush()?)
}

impl Source {
    fn read(file: &mut File) -> Result<Self, Box<dyn Error>> {
        let mut source = Self::default();
        let mut reader = Reader::new();
        reader.set_len(file.metadata()?.len());
        let (mut at, mut bytes) = (0, Vec::new());
        loop {
            match reader.read(at, &bytes)? {
                Step::Need(range) => {
                    at = range.start;
                    bytes = fetch(file, range.start..range.end.max(at + CHUNK))?;
                    if (bytes.len() as u64) < range.end - range.start {
                        return Err("the file got shorter while it was being read".into());
                    }
                }
                Step::Event(event) => source.take(event),
                Step::Done => return Ok(source),
            }
        }
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::FileType(file_type) => self.file_type = Some(file_type),
            Event::Movie(movie) => self.movie = Some(movie),
            Event::Track(track) => self.tracks.push(*track),
            Event::Samples(samples) => {
                for atom in &samples.other {
                    eprintln!("not copied: {} at byte {}", atom.code, atom.at);
                }
                self.samples.push(*samples);
            }
            Event::Damaged(fault) => eprintln!("damaged: {fault}"),
            // The frames, and what is about where things are in the old file.
            Event::Atom(atom)
                if matches!(
                    &atom.code.0,
                    b"mdat" | b"free" | b"skip" | b"wide" | b"sidx" | b"styp" | b"mfhd" | b"mfra"
                ) => {}
            Event::Atom(atom) if self.is_in_movie(atom.at) => {}
            Event::Atom(atom) => eprintln!("not copied: {} at byte {}", atom.code, atom.at),
            other => eprintln!("not copied: {other:?}"),
        }
    }

    /// Whether the byte at `at` is in `moov`, all of which is copied.
    fn is_in_movie(&self, at: u64) -> bool {
        let movie = self.movie.as_ref();
        movie.is_some_and(|movie| movie.atom.range().contains(&at))
    }

    /// Puts all packets in a new file, in the order that they are stored in. If it is to have fragments, `seconds`
    /// is how long they are at least.
    fn plan(&self, file: &mut File, seconds: Option<u32>) -> Result<Plan, Box<dyn Error>> {
        let movie = self.movie.as_ref().ok_or("no movie")?;
        let moov = fetch(file, movie.atom.range())?;
        let preface = Preface::copied(self.file_type.as_ref(), movie, &moov)?;
        let tracks = self.tracks.iter();
        let tracks = tracks.map(|track| TrackPreface::copied(track, movie, &moov));
        let tracks = tracks.collect::<Result<_, _>>()?;
        let mut index = if seconds.is_some() {
            Index::fragmented(preface, tracks)?
        } else {
            Index::new(preface, tracks)?
        };
        // Fragments follow the pictures if there are any, or else the first track.
        let mut tracks = self.tracks.iter();
        let main = tracks.position(|track| track.handler == Code::VIDE);
        let main = main.unwrap_or(0);
        let rate = self.tracks[main].timing.clock.ticks_per_second();
        let length = i64::from(seconds.unwrap_or(0)) * i64::from(rate);
        let mut started = None;

        let packets = self.tracks.iter().map(|track| {
            let samples = self.samples.iter();
            let own = samples.filter(|samples| samples.track == track.index);
            own.flat_map(Samples::packets).peekable()
        });
        let mut packets: Vec<_> = packets.collect();
        let start =
            |packet: &media_types::Packet| packet.payload.ranges().next().map(|at| at.start);
        while let Some((_, track)) = (0..)
            .zip(&mut packets)
            .filter_map(|(track, packets)| Some((start(packets.peek()?), track)))
            .min()
        {
            if let Some(packet) = packets[track as usize].next() {
                if track as usize == main && packet.key {
                    let start = *started.get_or_insert(packet.dts);
                    if start
                        .zip(packet.dts)
                        .is_some_and(|(start, dts)| dts - start >= length)
                    {
                        index.start_fragment();
                        started = Some(packet.dts);
                    }
                }
                index.add(track, &packet)?;
            }
        }
        Ok(index.finish()?)
    }
}

/// Reads `range`, or as much of it as there is.
fn fetch(file: &mut File, range: Range<u64>) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(range.start))?;
    let length = range.end - range.start;
    Read::by_ref(file).take(length).read_to_end(&mut bytes)?;
    Ok(bytes)
}
