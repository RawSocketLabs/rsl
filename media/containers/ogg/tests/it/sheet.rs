//! Puts pages down byte by byte, and says in short what the reader makes of them.

use std::iter;
use std::ops::Range;

use media_ogg::{Error, Event, Page, Reader, Step};
use media_types::Payload;

/// The first packet of the page started on the one before.
pub(crate) const GOES_ON: u8 = 1;
pub(crate) const FIRST: u8 = 2;
pub(crate) const LAST: u8 = 4;

/// What a page says if no packet ends on it.
pub(crate) const NEVER: u64 = u64::MAX;

/// A page that is yet to be put down.
#[derive(Clone, Debug)]
pub(crate) struct Sheet {
    pub flags: u8,
    pub position: u64,
    pub serial: u32,
    pub number: u32,
    pub segments: Vec<u8>,
    pub body: Vec<u8>,
}

impl Sheet {
    /// One of stream 7 with these packets, all of them whole.
    pub(crate) fn new(flags: u8, number: u32, position: u64, packets: &[&[u8]]) -> Self {
        let sizes = packets.iter().flat_map(|packet| segments(packet.len()));
        Self {
            flags,
            position,
            serial: 7,
            number,
            segments: sizes.collect(),
            body: packets.concat(),
        }
    }

    /// The same with a last packet that goes on in the next page. This much of it takes a multiple of 255 bytes.
    pub(crate) fn open(mut self, part: &[u8]) -> Self {
        assert_eq!(part.len() % 255, 0, "a part is whole segments");
        self.segments.extend(vec![255; part.len() / 255]);
        self.body.extend(part);
        self
    }

    pub(crate) fn of(mut self, serial: u32) -> Self {
        self.serial = serial;
        self
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        let count = u8::try_from(self.segments.len()).expect("at most 255 segments");
        let sizes: usize = self.segments.iter().copied().map(usize::from).sum();
        assert_eq!(sizes, self.body.len(), "the segments are the body");
        let start = [b"OggS\0", &[self.flags][..], &self.position.to_le_bytes()].concat();
        let words = [self.serial.to_le_bytes(), self.number.to_le_bytes(), [0; 4]].concat();
        let mut page = [
            start,
            words,
            vec![count],
            self.segments.clone(),
            self.body.clone(),
        ]
        .concat();
        let sum = checksum(&page).to_le_bytes();
        page[22..26].copy_from_slice(&sum);
        page
    }
}

/// How long the segments of a packet are.
pub(crate) fn segments(size: usize) -> impl Iterator<Item = u8> {
    let rest = u8::try_from(size % 255).unwrap();
    iter::repeat_n(255, size / 255).chain([rest])
}

/// The division from RFC 3533 bit by bit, unlike the tables of the crate.
fn checksum(bytes: &[u8]) -> u32 {
    let mut sum = 0_u32;
    for &byte in bytes {
        sum ^= u32::from(byte) << 24;
        for _ in 0..8 {
            let top = sum >> 31;
            sum = (sum << 1) ^ (top * 0x04C1_1DB7);
        }
    }
    sum
}

pub(crate) fn file(pages: &[Sheet]) -> Vec<u8> {
    pages.iter().flat_map(Sheet::bytes).collect()
}

/// Reads all of a file that is as long as `len` says, given only what was asked for.
pub(crate) fn drive(
    len: u64,
    mut get: impl FnMut(Range<u64>) -> Vec<u8>,
) -> (Vec<Event>, Option<Error>) {
    let mut reader = Reader::new(len);
    let mut events = Vec::new();
    let (mut at, mut bytes) = (0, Vec::new());
    // A header and a page for each of them, at worst.
    let most = 4 * len + 10;
    for _ in 0..most {
        match reader.read(at, &bytes) {
            Ok(Step::Need(range)) => {
                assert!(range.start < range.end && range.end <= len, "{range:?}");
                assert!(range.end - range.start <= Reader::MOST, "{range:?}");
                at = range.start;
                bytes = get(range);
            }
            Ok(Step::Event(event)) => events.push(event),
            Ok(Step::Done) => {
                assert_eq!(reader.read(0, &[]), Ok(Step::Done));
                return (events, None);
            }
            Err(error) => {
                assert_eq!(reader.read(0, &[]), Err(error));
                return (events, Some(error));
            }
        }
    }
    panic!("it never ends: {at}")
}

pub(crate) fn place(range: &Range<u64>) -> Range<usize> {
    usize::try_from(range.start).unwrap()..usize::try_from(range.end).unwrap()
}

/// Reads a file, once with only what is asked for and once with all of it.
pub(crate) fn read(file: &[u8]) -> (Vec<Event>, Option<Error>) {
    let len = file.len() as u64;
    let found = drive(len, |range| file[place(&range)].to_vec());
    let mut reader = Reader::new(len);
    for event in &found.0 {
        assert_eq!(reader.read(0, file), Ok(Step::Event(event.clone())));
    }
    let end = found.1.map_or(Ok(Step::Done), Err);
    assert_eq!(reader.read(0, file), end);
    found
}

/// The bytes of a packet.
pub(crate) fn bytes(file: &[u8], packet: &Payload) -> Vec<u8> {
    let pieces: Vec<_> = packet.ranges().map(|piece| &file[place(&piece)]).collect();
    pieces.concat()
}

/// One line for each event of a file that can be read, with short packets as text and the size of others.
pub(crate) fn lines(file: &[u8]) -> Vec<String> {
    let (events, error) = read(file);
    assert_eq!(error, None);
    events.iter().map(|event| line(file, event)).collect()
}

fn line(file: &[u8], event: &Event) -> String {
    match event {
        Event::Stream(stream) => {
            format!(
                "stream {} at {}, serial {}",
                stream.index, stream.at, stream.serial
            )
        }
        Event::Page(page) => page_line(file, page),
        Event::NextFile { at } => format!("next file at {at}"),
        Event::Skipped(skipped) => format!("skipped {:?} {:?}", skipped.range, skipped.reason),
        _ => panic!("{event:?}"),
    }
}

fn page_line(file: &[u8], page: &Page) -> String {
    let packets = page.packets.iter().map(|packet| {
        let bytes = bytes(file, packet);
        if bytes.len() > 20 {
            format!("{}", bytes.len())
        } else {
            format!("'{}'", String::from_utf8_lossy(&bytes))
        }
    });
    let packets = packets.collect::<Vec<_>>().join(" ");
    let position = page.position.map(|position| format!(" to {position}"));
    let notes = [
        (page.is_after_gap, " gap"),
        (page.is_after_broken, " broken"),
        (page.goes_on, " goes on"),
        (page.is_last, " last"),
    ];
    let notes: String = notes
        .iter()
        .filter(|note| note.0)
        .map(|note| note.1)
        .collect();
    let position = position.unwrap_or_default();
    format!(
        "{}.{}{position} [{packets}]{notes}",
        page.stream, page.number
    )
}
