//! Drives the reader the ways a program might.

use media_matroska::{Block, Error, Event, Info, Reader, Step, Track};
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
        let roomy = matches!(driver, Driver::Roomy).then(|| [file, &[0xEC; 40]].concat());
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
                    if let Event::Block(Block { element, .. }) | Event::Element(element) = &event {
                        let kept = reader.retain_from();
                        assert!(kept <= element.at, "{element:?} was dropped, up to {kept}");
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
                        range.end - range.start <= (4 << 20) + 12,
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

/// Picks one kind of event out of a list.
pub(crate) trait Pick {
    fn info(&self) -> &Info;
    fn tracks(&self) -> Vec<&Track>;
    fn blocks(&self) -> Vec<&Block>;
    fn faults(&self) -> Vec<&Error>;

    fn packets(&self) -> Vec<Packet> {
        self.blocks()
            .iter()
            .flat_map(|block| block.packets())
            .collect()
    }
}

impl Pick for Vec<Event> {
    fn info(&self) -> &Info {
        let info = self.iter().find_map(|event| match event {
            Event::Info(info) => Some(info),
            _ => None,
        });
        info.expect("an Info")
    }

    fn tracks(&self) -> Vec<&Track> {
        let tracks = self.iter().filter_map(|event| match event {
            Event::Track(track) => Some(&**track),
            _ => None,
        });
        tracks.collect()
    }

    fn blocks(&self) -> Vec<&Block> {
        let blocks = self.iter().filter_map(|event| match event {
            Event::Block(block) => Some(block),
            _ => None,
        });
        blocks.collect()
    }

    fn faults(&self) -> Vec<&Error> {
        let faults = self.iter().filter_map(|event| match event {
            Event::Damaged(fault) => Some(fault),
            _ => None,
        });
        faults.collect()
    }
}
