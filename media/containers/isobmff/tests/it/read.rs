//! Drives the reader the ways a program might.

use media_isobmff::{Atom, Code, Error, ErrorKind, Event, Movie, Reader, Samples, Step, Track};
use media_types::Packet;

/// What came out: every event, and the error that ended it if one did.
#[derive(Debug, PartialEq)]
pub(crate) struct Read {
    pub(crate) events: Vec<Event>,
    pub(crate) error: Option<Error>,
}

/// How bytes are handed over.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Driver {
    /// All of them, every time.
    Mapped,

    /// The same, from a buffer that is longer than the file and has something else at its end.
    Roomy,

    /// Only what was asked for, from a file.
    Exact,

    /// In order, this many at a time, dropping what the reader says it is finished with. The
    /// length is known only at the end.
    Pipe(usize),
}

impl Read {
    pub(crate) fn with(file: &[u8], driver: Driver) -> Self {
        let mut reader = Reader::new();
        let len = file.len() as u64;
        let roomy = matches!(driver, Driver::Roomy).then(|| [file, &[0x11; 40]].concat());
        let file = roomy.as_deref().unwrap_or(file);
        if !matches!(driver, Driver::Pipe(_)) {
            reader.set_len(len);
        }
        let mut have = match driver {
            Driver::Mapped | Driver::Roomy => 0..file.len() as u64,
            Driver::Exact | Driver::Pipe(_) => 0..0,
        };
        let mut events = Vec::new();
        // Each step moves on by a byte or more, returns an event, or asks for more.
        for _ in 0..8 * file.len() + 64 {
            let window = &file[index(have.start)..index(have.end)];
            match reader.read(have.start, window) {
                Ok(Step::Event(event)) => {
                    // Which part of `mdat` to keep is for `Samples` to say.
                    if let Event::Atom(Atom { code, at, .. }) = &event {
                        let kept = reader.retain_from();
                        let held = kept <= *at || *code == Code::MDAT;
                        assert!(held, "{event:?} was dropped, up to {kept}");
                    }
                    events.push(event);
                }
                Ok(Step::Done) => {
                    assert_eq!(
                        reader.read(have.start, window),
                        Ok(Step::Done),
                        "stays done"
                    );
                    return Self {
                        events,
                        error: None,
                    };
                }
                Err(error) => {
                    let again = reader.read(have.start, window);
                    assert_eq!(again, Err(error.clone()), "the error is final");
                    return Self {
                        events,
                        error: Some(error),
                    };
                }
                Ok(Step::Need(range)) => {
                    assert!(range.start < range.end, "{range:?} is empty");
                    let had = have.start <= range.start && range.end <= have.end;
                    assert!(!had, "{range:?} was in {have:?}");
                    assert!(
                        range.end - range.start <= (256 << 20) + 16,
                        "{range:?} is too much"
                    );
                    match driver {
                        Driver::Mapped | Driver::Roomy => {
                            panic!("{range:?} is past the end, {len}")
                        }
                        Driver::Exact => {
                            assert!(range.end <= len, "{range:?} is past the end, {len}");
                            have = range;
                        }
                        Driver::Pipe(piece) => {
                            let oldest = reader.retain_from();
                            assert!(
                                oldest <= range.start,
                                "{range:?} was dropped before {oldest}"
                            );
                            assert!(have.start <= oldest, "{oldest} went back before {have:?}");
                            if have.end == len {
                                reader.set_len(len);
                            }
                            have.start = oldest.min(have.end);
                            have.end = len.min(have.end + piece as u64);
                        }
                    }
                }
            }
        }
        panic!("{driver:?} goes on for ever");
    }

    /// Reads a sound file, checking that how it is handed over makes no difference.
    pub(crate) fn all(file: &[u8]) -> Vec<Event> {
        let read = Self::with(file, Driver::Mapped);
        assert_eq!(read.error, None);
        for driver in [
            Driver::Roomy,
            Driver::Exact,
            Driver::Pipe(1),
            Driver::Pipe(7),
            Driver::Pipe(1 << 16),
        ] {
            assert_eq!(Self::with(file, driver), read, "{driver:?}");
        }
        read.events
    }

    /// The error that ends a broken file, checked the same way.
    pub(crate) fn error(file: &[u8]) -> Error {
        let read = Self::with(file, Driver::Mapped);
        for driver in [
            Driver::Roomy,
            Driver::Exact,
            Driver::Pipe(1),
            Driver::Pipe(1 << 16),
        ] {
            assert_eq!(Self::with(file, driver).error, read.error, "{driver:?}");
        }
        read.error.expect("a fault")
    }
}

fn index(at: u64) -> usize {
    usize::try_from(at).expect("tests run on 64 bits")
}

/// Offset of the first atom with this code in `file`, however deep.
pub(crate) fn find(file: &[u8], code: Code) -> u64 {
    let at = file.windows(4).position(|four| *four == code.0);
    at.expect("it is there") as u64 - 4
}

/// Presentation time, decode time, duration, offset, size and whether decoding can start there.
pub(crate) type Row = (i64, i64, u64, u64, u64, bool);

/// What tests compare of a packet.
pub(crate) fn row(packet: &Packet) -> Row {
    let range = packet.payload.ranges().next().expect("one range");
    let (pts, dts) = packet.pts.zip(packet.dts).expect("times");
    let duration = packet.duration.expect("a duration");
    let size = range.end - range.start;
    (pts, dts, duration, range.start, size, packet.key)
}

/// Picks one kind of event out of a list.
pub(crate) trait Pick {
    fn movie(&self) -> &Movie;
    fn tracks(&self) -> Vec<&Track>;
    fn samples(&self) -> Vec<&Samples>;
    fn atoms(&self) -> Vec<Code>;
    fn faults(&self) -> Vec<&Error>;

    /// The only track there is.
    fn track(&self) -> &Track {
        let tracks = self.tracks();
        assert_eq!(tracks.len(), 1);
        tracks[0]
    }

    fn rows(&self) -> Vec<Row> {
        let samples = self.samples();
        let packets = samples.iter().flat_map(|samples| samples.packets());
        packets.map(|packet| row(&packet)).collect()
    }

    fn fault_kinds(&self) -> Vec<ErrorKind> {
        let faults = self.faults();
        faults.iter().map(|fault| fault.kind.clone()).collect()
    }
}

impl Pick for Vec<Event> {
    fn movie(&self) -> &Movie {
        let movie = self.iter().find_map(|event| match event {
            Event::Movie(movie) => Some(movie),
            _ => None,
        });
        movie.expect("a movie")
    }

    fn tracks(&self) -> Vec<&Track> {
        let tracks = self.iter().filter_map(|event| match event {
            Event::Track(track) => Some(&**track),
            _ => None,
        });
        tracks.collect()
    }

    fn samples(&self) -> Vec<&Samples> {
        let samples = self.iter().filter_map(|event| match event {
            Event::Samples(samples) => Some(&**samples),
            _ => None,
        });
        samples.collect()
    }

    fn atoms(&self) -> Vec<Code> {
        let atoms = self.iter().filter_map(|event| match event {
            Event::Atom(atom) => Some(atom.code),
            _ => None,
        });
        atoms.collect()
    }

    fn faults(&self) -> Vec<&Error> {
        let faults = self.iter().filter_map(|event| match event {
            Event::Damaged(fault) => Some(fault),
            _ => None,
        });
        faults.collect()
    }
}
