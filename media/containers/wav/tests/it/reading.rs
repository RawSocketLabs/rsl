//! What the reader makes of files put down here by hand, whole, damaged and cut off.

use std::ops::Range;

use media_types::{Pcm, Values};
use media_wav::{
    Code, DataLength, Error, ErrorKind, Event, Format, FormatChunk, Layout, Reader, Signature, Step,
};
use proptest::prelude::*;

/// The end of the GUID of every old codec.
const GUID: [u8; 14] = *b"\0\0\0\0\x10\0\x80\0\0\xAA\0\x38\x9B\x71";

/// A file that is zero but for these bytes, so that it can be longer than memory.
struct File {
    len: u64,
    parts: Vec<(u64, Vec<u8>)>,
}

impl File {
    fn get(&self, range: Range<u64>) -> Vec<u8> {
        let byte = |at: u64| {
            let mut parts = self.parts.iter();
            let found = parts.find_map(|(start, bytes)| {
                let offset = usize::try_from(at.checked_sub(*start)?).ok()?;
                bytes.get(offset)
            });
            found.copied().unwrap_or(0)
        };
        range.map(byte).collect()
    }

    /// Reads all of it, given only what was asked for.
    fn read(&self) -> (Vec<Event>, Option<Error>) {
        let mut reader = Reader::new(self.len);
        let mut events = Vec::new();
        let (mut at, mut bytes) = (0, Vec::new());
        // No chunk takes more than three reads, and there are 65,536 of them at most.
        for _ in 0..5 << 16 {
            match reader.read(at, &bytes) {
                Ok(Step::Need(range)) => {
                    assert!(
                        range.start < range.end && range.end <= self.len,
                        "{range:?}"
                    );
                    assert!(range.end - range.start <= 18 + 65_535, "{range:?}");
                    at = range.start;
                    bytes = self.get(range);
                }
                Ok(Step::Event(event)) => events.push(event),
                Ok(Step::Done) => {
                    assert_eq!(reader.read(0, &[]), Ok(Step::Done));
                    return (events, None);
                }
                Err(error) => {
                    assert_eq!(reader.read(0, &[]), Err(error.clone()));
                    return (events, Some(error));
                }
            }
        }
        panic!("it never ends: {at}")
    }
}

/// Reads a file, once with only what is asked for and once with all of it.
fn read(file: &[u8]) -> (Vec<Event>, Option<Error>) {
    let len = file.len() as u64;
    let parts = vec![(0, file.to_vec())];
    let found = File { len, parts }.read();
    let mut reader = Reader::new(len);
    for event in &found.0 {
        assert_eq!(reader.read(0, file), Ok(Step::Event(event.clone())));
    }
    let end = found.1.clone().map_or(Ok(Step::Done), Err);
    assert_eq!(reader.read(0, file), end);
    found
}

/// `RIFF` with this size, then these chunks.
fn riff(size: u32, chunks: &[Vec<u8>]) -> Vec<u8> {
    let start = [b"RIFF", &size.to_le_bytes()[..], b"WAVE"].concat();
    [start, chunks.concat()].concat()
}

/// The same with its true size.
fn sound(chunks: &[Vec<u8>]) -> Vec<u8> {
    let size = 4 + chunks.concat().len();
    riff(size.try_into().unwrap(), chunks)
}

/// The start of a chunk that says it has this size.
fn head(code: &str, size: u32) -> Vec<u8> {
    [code.as_bytes(), &size.to_le_bytes()].concat()
}

fn chunk(code: &str, body: &[u8]) -> Vec<u8> {
    let pad = vec![0; body.len() % 2];
    let head = head(code, body.len().try_into().unwrap());
    [head, body.to_vec(), pad].concat()
}

/// 8000 samples of 16 bits a second.
fn mono() -> Vec<u8> {
    chunk("fmt ", b"\x01\0\x01\0\x40\x1F\0\0\x80\x3E\0\0\x02\0\x10\0")
}

/// What is found of the samples: where they are, how many bytes are stated, and how that fits.
fn data(events: &[Event]) -> Option<(Range<u64>, u64, DataLength)> {
    let mut found = events.iter().filter_map(|event| match event {
        Event::Data(data) => Some((data.body.clone(), data.stated, data.length)),
        _ => None,
    });
    let data = found.next();
    assert_eq!(found.next(), None);
    data
}

/// All else but the format and the header: other chunks by their name, and what is wrong.
fn others(events: &[Event]) -> Vec<String> {
    let mut others = Vec::new();
    for event in events {
        match event {
            Event::Chunk(chunk) => {
                let size = chunk.body.end - chunk.body.start;
                others.push(format!("{} {} {size}", chunk.at, chunk.code));
            }
            Event::Damaged(error) => others.push(error.to_string()),
            Event::Trailing(at) => others.push(format!("trailing {at}")),
            _ => {}
        }
    }
    others
}

#[test]
fn a_plain_file_is_read() {
    let file = sound(&[
        chunk("JUNK", &[0; 5]),
        mono(),
        chunk("LIST", b"INFO"),
        chunk("data", &[1, 2, 3, 4]),
        chunk("id3 ", b"abc"),
    ]);
    let (events, error) = read(&file);
    assert_eq!(error, None);
    assert_eq!(events[0], Event::Header(Signature::Riff));
    let Event::Format(format) = &events[2] else {
        panic!("{events:?}")
    };
    assert_eq!((format.at, format.tag, format.channels), (26, 1, 1));
    assert_eq!((format.rate, format.byte_rate), (8000, 16_000));
    assert_eq!((format.block_align, format.bits), (2, Some(16)));
    assert_eq!((format.extension, &format.extra[..]), (None, &[][..]));
    assert_eq!(data(&events), Some((70..74, 4, DataLength::Stated)));
    assert_eq!(others(&events), ["12 JUNK 5", "50 LIST 4", "74 id3 3"]);
}

/// The header that newer files have, from `s24.wav` of ffmpeg, and one for a codec that has no old number.
#[test]
fn the_longer_header_is_read() {
    let body = |valid: u8, guid: &[u8]| {
        let start = b"\xFE\xFF\x02\0\x44\xAC\0\0\x98\x09\x04\0\x06\0\x18\0\x16\0";
        [&start[..], &[valid, 0], &[3, 0, 0, 0], guid].concat()
    };
    let read = |body: &[u8]| {
        let (events, error) = read(&sound(&[chunk("fmt ", body), chunk("data", &[0; 6])]));
        assert_eq!(error, None);
        match events.into_iter().nth(1) {
            Some(Event::Format(format)) => format,
            other => panic!("{other:?}"),
        }
    };
    let whole = [&[1, 0], &GUID[..]].concat();
    let format = read(&body(20, &whole));
    assert_eq!((format.tag, format.codec()), (0xFFFE, Some(1)));
    assert_eq!(format.pcm(), Pcm::new(Values::Signed, 24, false));
    assert_eq!(
        (format.valid_bits(), format.speakers()),
        (Some(20), Some(3))
    );
    assert_eq!(format.extension.unwrap().guid[..], whole);

    // Not said, and impossible.
    assert_eq!(read(&body(0, &whole)).valid_bits(), Some(24));
    assert_eq!(read(&body(25, &whole)).valid_bits(), None);

    // The size that the header states of itself is wrong in some files.
    let mut wrong = body(20, &whole);
    wrong[16] = 0;
    assert_eq!(read(&wrong).valid_bits(), Some(20));
    wrong.extend([7, 8]);
    assert_eq!(read(&wrong).extra, [7, 8]);

    // First-order Ambisonics starts with the same number.
    let other = [
        &[1, 0],
        &b"\0\0\x21\x07\xD3\x11\x86\x44\xC8\xC1\xCA\0\0\0"[..],
    ]
    .concat();
    let format = read(&body(24, &other));
    assert_eq!((format.codec(), format.pcm()), (None, None));

    // Too short for it.
    let format = read(&body(24, &whole)[..38]);
    assert_eq!((format.codec(), format.extension), (None, None));
    assert_eq!(format.extra.len(), 22);
}

#[test]
fn values_are_known_if_they_fill_their_bytes() {
    let format = |tag: u16, channels: u16, align: u16, bits: Option<u16>| {
        let mut body = [tag, channels].map(u16::to_le_bytes).concat();
        body.extend([0; 8]);
        body.extend(align.to_le_bytes());
        body.extend(bits.into_iter().flat_map(u16::to_le_bytes));
        let (events, _) = read(&sound(&[chunk("fmt ", &body)]));
        match &events[1] {
            Event::Format(format) => format.clone(),
            other => panic!("{other:?}"),
        }
    };
    let known = |values, bits| Pcm::new(values, bits, false);
    for (tag, channels, align, bits, pcm, valid) in [
        (1, 2, 2, 8, known(Values::Unsigned, 8), Some(8)),
        (1, 1, 1, 5, known(Values::Unsigned, 8), Some(5)),
        (1, 2, 4, 12, known(Values::Signed, 16), Some(12)),
        (1, 6, 18, 24, known(Values::Signed, 24), Some(24)),
        (1, 1, 4, 32, known(Values::Signed, 32), Some(32)),
        (3, 2, 8, 32, known(Values::Float, 32), Some(32)),
        (3, 1, 8, 64, known(Values::Float, 64), Some(64)),
        // 24 bits in four bytes: some programs have the lower ones there, some the higher ones, some neither.
        (1, 2, 8, 24, None, None),
        (1, 2, 2, 16, None, None),
        (1, 0, 0, 16, None, None),
        (1, 1, 0, 0, None, None),
        (3, 1, 2, 16, None, None),
        // A-law, and MP3.
        (6, 1, 1, 8, None, None),
        (0x55, 2, 1, 0, None, None),
    ] {
        let format = format(tag, channels, align, Some(bits));
        let what = format!("{tag} {channels} {align} {bits}");
        assert_eq!(format.pcm(), pcm, "{what}");
        assert_eq!(format.valid_bits(), valid, "{what}");
        assert_eq!(format.codec(), Some(tag), "{what}");
    }
    // The oldest files do not say how many bits there are.
    let oldest = format(1, 1, 2, None);
    assert_eq!((oldest.bits, oldest.pcm()), (None, None));
}

/// Programs that write into a pipe, or that were stopped, leave sizes behind that mean nothing.
#[test]
fn an_unknown_size_is_all_there_is() {
    for (riff_size, data_size) in [
        // Nothing was filled in, with room for the header or not.
        (0, 0),
        (36, 0),
        (4, 0),
        (u32::MAX, 0),
        // ffmpeg, sox and arecord into a pipe.
        (u32::MAX, u32::MAX),
        (0x7FFF_F024, 0x7FFF_F000),
        (0x8000_0024, 0x8000_0000),
        (0xFFFF_FFFF, 0xFFFF_FFFF - 44),
    ] {
        let start = riff(riff_size, &[mono(), head("data", data_size)]);
        let (events, error) = read(&[&start[..], &[7; 1001]].concat());
        let expected = (44..1045, data_size.into(), DataLength::Open);
        assert_eq!(data(&events), Some(expected), "{riff_size}, {data_size}");
        assert_eq!((others(&events), error), (vec![], None));

        // Without any samples.
        let (events, error) = read(&start);
        let (body, ..) = data(&events).unwrap();
        assert_eq!((body, error), (44..44, None), "{riff_size}, {data_size}");
    }
    // RF64 into a pipe.
    let sizes = [chunk("ds64", &[0; 28]), mono(), head("data", u32::MAX)];
    let mut file = riff(u32::MAX, &sizes);
    file[..4].copy_from_slice(b"RF64");
    file.extend([7; 1000]);
    let (events, error) = read(&file);
    assert_eq!(data(&events), Some((80..1080, 0, DataLength::Open)));
    assert_eq!((others(&events), error), (vec![], None));
}

/// A file can have no samples and something after them.
#[test]
fn no_samples_can_be_true() {
    let file = sound(&[mono(), chunk("data", &[]), chunk("LIST", b"INFO")]);
    let (events, error) = read(&file);
    assert_eq!(data(&events), Some((44..44, 0, DataLength::Stated)));
    assert_eq!((others(&events), error), (vec!["44 LIST 4".into()], None));

    // Here the file does not say that it goes on, so nobody came back to fill in either size.
    let start = riff(36, &[mono(), head("data", 0)]);
    let (events, _) = read(&[start, chunk("LIST", b"INFO")].concat());
    assert_eq!(data(&events), Some((44..56, 0, DataLength::Open)));

    // This one goes on as well, but not with a chunk.
    let start = riff(4036, &[mono(), head("data", 0)]);
    let (events, error) = read(&[start, vec![0; 4000]].concat());
    assert_eq!(data(&events), Some((44..4044, 0, DataLength::Open)));
    assert_eq!((others(&events), error), (vec![], None));
}

/// sox rounds its size down to whole samples of every channel.
#[test]
fn an_unknown_size_depends_on_the_format() {
    for (channels, bits, size, length) in [
        (2, 24, 0x7FFF_EFFC, DataLength::Open),
        (1, 24, 0x7FFF_EFFF, DataLength::Open),
        (6, 16, 0x7FFF_EFFC, DataLength::Open),
        (2, 16, 0x7FFF_F000, DataLength::Open),
        // Sizes that are close to those, but nothing special.
        (2, 16, 0x7FFF_EFFC, short(0x7FFF_EFFC)),
        (2, 24, 0x7FFF_EFF6, short(0x7FFF_EFF6)),
        (2, 16, 0x8000_0004, short(0x8000_0004)),
        (1, 8, 0x8000_0001, short(0x8000_0001)),
        (1, 8, 0xFFFF_EFFF, short(0xFFFF_EFFF)),
    ] {
        let align = channels * bits / 8;
        let format = [1, channels, 8000, 0, 0, 0, align, bits];
        let format = chunk("fmt ", &format.map(u16::to_le_bytes).concat());
        let start = riff(size + 36, &[format, head("data", size)]);
        let (events, error) = read(&[&start[..], &[7; 1000]].concat());
        let expected = (44..1044, size.into(), length);
        assert_eq!(data(&events), Some(expected), "{channels} {bits}");
        assert_eq!((others(&events), error), (vec![], None));
    }
}

/// The length of 1000 bytes that should be this many.
fn short(size: u32) -> DataLength {
    let missing = u64::from(size) - 1000;
    DataLength::Short { missing }
}

/// 2 GiB of samples are likelier than not to be a size that means nothing, unless the file has them.
#[test]
fn an_unlikely_size_is_true_if_the_file_agrees() {
    let start = riff(0x8000_0024 + 12, &[mono(), head("data", 0x8000_0000)]);
    let end = 44 + 0x8000_0000;
    for (len, tail, others_found, body, length) in [
        (end, vec![], vec![], 44..end, DataLength::Stated),
        (
            end + 12,
            chunk("LIST", b"INFO"),
            vec![format!("{end} LIST 4")],
            44..end,
            DataLength::Stated,
        ),
        (end + 5000, vec![], vec![], 44..end + 5000, DataLength::Open),
        (end - 1, vec![], vec![], 44..end - 1, DataLength::Open),
    ] {
        let parts = vec![(0, start.clone()), (end, tail)];
        let (events, error) = File { len, parts }.read();
        assert_eq!(data(&events), Some((body, 0x8000_0000, length)), "{len}");
        assert_eq!((others(&events), error), (others_found, None), "{len}");
    }
}

/// Samples can look like a chunk, but the file does not say that there is one.
#[test]
fn an_unlikely_size_is_not_true_by_chance() {
    let end = 44 + 0x8000_0000;
    for size in [0, u32::MAX, 0x8000_0024] {
        let start = riff(size, &[mono(), head("data", 0x8000_0000)]);
        let parts = vec![(0, start), (end, chunk("LIST", b"INFO"))];
        let len = end + 5000;
        let (events, _) = File { len, parts }.read();
        assert_eq!(
            data(&events),
            Some((44..len, 0x8000_0000, DataLength::Open))
        );
        assert_eq!(others(&events), [""; 0]);
    }
}

/// The same if that size is odd, with the byte that fills it up or without.
#[test]
fn an_unlikely_size_can_be_odd() {
    let start = riff(u32::MAX, &[mono(), head("data", 0x7FFF_F001)]);
    let end = 44 + 0x7FFF_F001;
    for len in [end, end + 1] {
        let parts = vec![(0, start.clone())];
        let (events, _) = File { len, parts }.read();
        let expected = (44..end, 0x7FFF_F001, DataLength::Stated);
        assert_eq!(data(&events), Some(expected));
    }
}

/// Programs that know nothing of RF64 write the lowest 32 bits of sizes, whatever they are.
#[test]
fn a_size_that_did_not_fit_is_made_whole() {
    const GIB: u64 = 1 << 30;
    let low = |size: u64| u32::try_from(size % (4 * GIB)).unwrap();
    let list = chunk("LIST", b"INFO");
    for (size, tail) in [(5 * GIB, vec![]), (9 * GIB + 1000, list)] {
        let end = 44 + size;
        let len = end + tail.len() as u64;
        let start = riff(low(len - 8), &[mono(), head("data", low(size))]);
        let mut expected = Vec::new();
        if !tail.is_empty() {
            expected.push(format!("{end} LIST 4"));
        }
        let parts = vec![(0, start), (end, tail)];
        let (events, error) = File { len, parts }.read();
        let found = (44..end, low(size).into(), DataLength::Wrapped);
        assert_eq!(data(&events), Some(found));
        assert_eq!((others(&events), error), (expected, None));
    }
    // Here the samples just fit, but not the file.
    let size = 4 * GIB - 0x800;
    let list = chunk("LIST", &[1; 4000]);
    let len = 44 + size + 4008;
    let start = riff(low(len - 8), &[mono(), head("data", low(size))]);
    let parts = vec![(0, start), (44 + size, list)];
    let (events, _) = File { len, parts }.read();
    assert_eq!(
        data(&events),
        Some((44..44 + size, size, DataLength::Stated))
    );
    assert_eq!(others(&events), [format!("{} LIST 4000", 44 + size)]);

    // This one has a true size, and something else after it.
    let start = riff(36 + 1000, &[mono(), head("data", 1000)]);
    let parts = vec![(0, start)];
    let (events, _) = File {
        len: 6 * GIB,
        parts,
    }
    .read();
    assert_eq!(data(&events), Some((44..1044, 1000, DataLength::Stated)));
    assert_eq!(others(&events), ["trailing 1044"]);
}

#[test]
fn long_sizes_are_used_where_they_are_needed() {
    const SIZE: u64 = 5 << 30;
    let tail = chunk("axml", b"<a/>");
    for (code, signature) in [(b"RF64", Signature::Rf64), (b"BW64", Signature::Bw64)] {
        let len = 80 + SIZE + tail.len() as u64;
        let long = [len - 8, SIZE, SIZE / 2].map(u64::to_le_bytes).concat();
        let long = chunk("ds64", &[&long[..], &[0; 4]].concat());
        let mut start = riff(u32::MAX, &[long.clone(), mono(), head("data", u32::MAX)]);
        start[..4].copy_from_slice(code);
        let parts = vec![(0, start.clone()), (80 + SIZE, tail.clone())];
        let (events, error) = File { len, parts }.read();
        assert_eq!(events[0], Event::Header(signature));
        assert_eq!(
            data(&events),
            Some((80..80 + SIZE, SIZE, DataLength::Stated))
        );
        let expected = vec![format!("{} axml 4", 80 + SIZE)];
        assert_eq!((others(&events), error), (expected, None));

        // Only what the 32 bits can't say is in `ds64`.
        start.splice(76..80, 6_u32.to_le_bytes());
        start.extend([1; 6]);
        let (events, _) = read(&start);
        assert_eq!(data(&events), Some((80..86, 6, DataLength::Stated)));
    }
    // It is nothing special in other files.
    let file = sound(&[chunk("ds64", &[0; 28]), mono(), chunk("data", &[1; 2])]);
    assert_eq!(others(&read(&file).0), ["12 ds64 28"]);
}

/// ffmpeg counts what is after the samples among them in `ds64`, so the number of samples is right where they differ.
#[test]
fn a_long_size_that_counts_too_much() {
    let levl = chunk("levl", &[5; 6]);
    // One channel of so many bytes, how many samples there are, how many it says there are, what comes after them, and
    // whether that is seen to be something else.
    let long = |bytes: u16, samples: u64, stated: u64, tail: &[u8]| {
        let size = samples * u64::from(bytes);
        let len = 80 + size + tail.len() as u64;
        let sizes = [len - 8, size + tail.len() as u64, stated].map(u64::to_le_bytes);
        let format = [1, 1, 8000, 0, 0, 0, bytes, bytes * 8].map(u16::to_le_bytes);
        let sizes = chunk("ds64", &[&sizes.concat()[..], &[0; 4]].concat());
        let chunks = [
            sizes,
            chunk("fmt ", &format.concat()),
            head("data", u32::MAX),
        ];
        let mut start = riff(u32::MAX, &chunks);
        start[..4].copy_from_slice(b"RF64");
        [&start[..], &vec![7; size.try_into().unwrap()], tail].concat()
    };
    let odd = [&[0], &levl[..]].concat();
    let unpadded = [head("levl", 5), vec![5; 5]].concat();
    for (bytes, samples, tail, rest) in [
        (3, 5, &[0][..], vec![]),
        (1, 1001, &[0], vec![]),
        (2, 1000, &levl, vec!["2080 levl 6"]),
        (1, 1001, &odd, vec!["1082 levl 6"]),
        // The byte that fills up the last chunk is not there.
        (2, 1, &unpadded, vec!["82 levl 5"]),
    ] {
        let file = long(bytes, samples, samples, tail);
        let size = samples * u64::from(bytes);
        let (events, error) = read(&file);
        let expected = (80..80 + size, size, DataLength::Stated);
        assert_eq!(data(&events), Some(expected), "{bytes} * {samples}");
        let rest = rest.into_iter().map(String::from).collect();
        assert_eq!((others(&events), error), (rest, None));
    }

    // Where nothing shows that they end there, it is the number of samples that is wrong.
    for (bytes, samples, stated, tail) in [
        (2, 1000, 0, &levl[..]),
        (2, 1000, 1005, &levl),
        (2, 1000, u64::MAX, &levl),
        (2, 1000, 990, &[]),
        (2, 1000, 999, &[]),
        (1, 1001, 1001, &[1]),
        (1, 1001, 1001, &[1, b'l', b'e', b'v', b'l', 0, 0, 0, 0]),
        (2, 1000, 1000, &levl[..12]),
        (2, 1000, 1000, &[&levl[..], &[0; 2]].concat()),
        (2, 1000, 1000, b"\x01evl\0\0\0\0"),
    ] {
        let file = long(bytes, samples, stated, tail);
        let size = file.len() as u64 - 80;
        let (events, error) = read(&file);
        let expected = (80..80 + size, size, DataLength::Stated);
        assert_eq!(data(&events), Some(expected), "{stated}, {tail:?}");
        assert_eq!((others(&events), error), (vec![], None));
    }

    // The end of the last chunk is missing. The samples are all there.
    let file = long(2, 1000, 1000, &levl);
    let (events, _) = read(&file[..file.len() - 3]);
    assert_eq!(data(&events), Some((80..2080, 2000, DataLength::Stated)));
    assert_eq!(others(&events), ["byte 2080: the file ends inside a chunk"]);
}

#[test]
fn long_sizes_can_be_wrong_or_of_no_use() {
    let read = |size: u32, chunks: &[Vec<u8>]| {
        let mut file = riff(size, chunks);
        file[..4].copy_from_slice(b"RF64");
        read(&file)
    };
    let samples = chunk("data", &[1; 4]);
    let list = chunk("LIST", b"INFO");
    let long = |body: &[u8]| chunk("ds64", body);

    // The size of the file, too, is only needed if the 32 bits do not say it.
    let mut wrong = [0; 28];
    wrong[..2].copy_from_slice(&5000_u16.to_le_bytes());
    let chunks = [long(&wrong), mono(), samples.clone(), list.clone()];
    assert_eq!(others(&read(72 + 4, &chunks).0), ["trailing 84"]);
    assert_eq!(others(&read(u32::MAX, &chunks).0), ["84 LIST 4"]);

    // All bits set can only mean that it is not known.
    let (events, _) = read(
        u32::MAX,
        &[long(&[0xFF; 28]), mono(), head("data", u32::MAX)],
    );
    assert_eq!(data(&events), Some((80..80, u64::MAX, DataLength::Open)));

    // A second one, one that comes too late, and one that is too short.
    let zeros = [0; 24];
    let (events, _) = read(0, &[long(&zeros), long(&zeros), mono(), samples.clone()]);
    assert_eq!(others(&events), ["byte 44: a second ds64 chunk"]);
    let (events, _) = read(0, &[mono(), samples.clone(), long(&zeros)]);
    assert_eq!(others(&events), ["48 ds64 24"]);
    let (_, error) = read(0, &[long(&zeros[1..]), mono(), samples]);
    let kind = error.map(|error| (error.at, error.kind));
    assert_eq!(kind, Some((12, ErrorKind::BadValue(Code::DS64))));
}

#[test]
fn a_file_that_was_cut_off_says_how_much_is_missing() {
    let whole = sound(&[mono(), chunk("data", &[1; 100]), chunk("LIST", b"INFO")]);
    for len in 44..=144 {
        let (events, error) = read(&whole[..len]);
        let length = match 144 - len as u64 {
            0 => DataLength::Stated,
            missing => DataLength::Short { missing },
        };
        assert_eq!(data(&events), Some((44..len as u64, 100, length)));
        assert_eq!((others(&events), error), (vec![], None));
    }
    for len in 145..whole.len() {
        let (events, error) = read(&whole[..len]);
        let expected = match len {
            ..152 => "trailing 144",
            _ => "byte 144: the file ends inside a chunk",
        };
        assert_eq!(
            (&others(&events)[..], error),
            (&[expected.into()][..], None)
        );
    }
    for len in 0..44 {
        let (events, error) = read(&whole[..len]);
        let expected = match len {
            ..12 => (0, ErrorKind::NotWav),
            12 => (12, ErrorKind::Missing(Code::FMT)),
            13..36 => (12, ErrorKind::Truncated),
            36 => (36, ErrorKind::Missing(Code::DATA)),
            _ => (36, ErrorKind::Truncated),
        };
        let error = error.unwrap();
        assert_eq!((error.at, error.kind), expected, "{len}");
        let is_format = |event: &Event| matches!(event, Event::Format(_));
        assert_eq!(events.iter().any(is_format), len >= 36, "{len}");
    }
}

#[test]
fn chunks_at_odd_offsets_are_found() {
    let odd = |code: &str, body: &[u8]| [head(code, 5), body.to_vec()].concat();
    // Nothing fills up the chunk before the samples.
    let file = sound(&[mono(), odd("LIST", b"INFO1"), chunk("data", &[1; 10])]);
    let (events, error) = read(&file);
    assert_eq!(data(&events), Some((57..67, 10, DataLength::Stated)));
    let expected = ["36 LIST 5", "byte 49: a chunk starts at an odd offset"];
    assert_eq!(
        (&others(&events)[..], error),
        (&expected.map(String::from)[..], None)
    );

    // That is so whatever size the file states.
    let file = riff(4, &[mono(), odd("LIST", b"INFO1"), chunk("data", &[1; 10])]);
    assert_eq!(others(&read(&file).0), expected);

    // It is there, but not zero.
    let file = sound(&[
        mono(),
        odd("LIST", b"INFO1"),
        b"x".to_vec(),
        chunk("data", &[1; 10]),
    ]);
    let (events, _) = read(&file);
    assert_eq!(data(&events), Some((58..68, 10, DataLength::Stated)));
    assert_eq!(others(&events), ["36 LIST 5"]);

    // Then there can seem to be a chunk one byte earlier.
    let list = odd("LIST", b"INFO1");
    let samples = chunk("data", &[1; 100]);
    let next = [b"x".to_vec(), chunk("LIST", b"")].concat();
    let (events, _) = read(&sound(&[mono(), list.clone(), next, samples]));
    assert_eq!(others(&events), ["36 LIST 5", "50 LIST 0"]);

    // Or one byte later, if it is missing.
    let samples = chunk("data", &[1; 0x42]);
    let (events, _) = read(&sound(&[mono(), list.clone(), samples]));
    assert_eq!(
        data(&events),
        Some((57..57 + 0x42, 0x42, DataLength::Stated))
    );

    // Silence makes one of another name there, whatever size it has.
    for size in (0..5000).step_by(4) {
        let samples = chunk("data", &vec![0; size]);
        let size = size as u64;
        let (events, _) = read(&sound(&[mono(), list.clone(), samples]));
        assert_eq!(
            data(&events),
            Some((57..57 + size, size, DataLength::Stated))
        );
    }

    // The size of the samples may mean nothing.
    let start = riff(u32::MAX, &[mono(), list, head("data", u32::MAX)]);
    let (events, _) = read(&[&start[..], &[7; 1000]].concat());
    assert_eq!(
        data(&events),
        Some((57..1057, u32::MAX.into(), DataLength::Open))
    );

    // The last chunk needs none.
    for size in [36 + 5, 36 + 6] {
        let chunks = [mono(), odd("data", &[1; 5])];
        let mut file = riff(size, &chunks);
        for _ in 0..2 {
            let (events, error) = read(&file);
            assert_eq!(data(&events), Some((44..49, 5, DataLength::Stated)));
            assert_eq!((others(&events), error), (vec![], None));
            file.extend([0]);
        }
    }
}

#[test]
fn what_does_not_belong_to_the_file_is_reported() {
    let chunks = [mono(), chunk("data", &[1; 4])];
    let whole = sound(&chunks);
    // After the end that it states, even if it looks like a chunk.
    let more = [&whole[..], &chunk("LIST", b"INFO")].concat();
    assert_eq!(others(&read(&more).0), ["trailing 48"]);
    // Before that end, but not a chunk. One of only zeros would be a lot of small ones.
    let zeros = riff(5000, &[&chunks[..], &[vec![0; 4000]]].concat());
    let (events, error) = read(&zeros);
    assert_eq!((others(&events), error), (vec!["trailing 48".into()], None));
    // Right after an odd number of samples, with a byte to fill that up or without.
    let odd = [head("data", 5), vec![1; 5]].concat();
    for (size, fill, at) in [
        (41, &b""[..], 49),
        (41, b"\0", 50),
        (42, b"\0", 50),
        (42, b"", 50),
    ] {
        let file = riff(size, &[mono(), odd.clone(), fill.to_vec()]);
        for tag in [&b"TAG and more of it"[..], &chunk("LIST", b"INFO")] {
            let (events, error) = read(&[&file[..], tag].concat());
            assert_eq!(data(&events), Some((44..49, 5, DataLength::Stated)));
            let expected = vec![format!("trailing {at}")];
            assert_eq!((others(&events), error), (expected, None));
        }
    }
    // No end is stated.
    let (events, _) = read(&riff(0, &[&chunks[..], &[chunk("LIST", b"INFO")]].concat()));
    assert_eq!(others(&events), ["48 LIST 4"]);
    // The end that it states is wrong if the samples come after it.
    for size in [1, 4, 30] {
        let (events, error) = read(&riff(size, &chunks));
        assert_eq!(data(&events), Some((44..48, 4, DataLength::Stated)));
        assert_eq!((others(&events), error), (vec![], None));
    }
}

#[test]
fn a_file_has_one_format_and_one_run_of_samples() {
    let samples = chunk("data", &[1; 4]);
    let (events, error) = read(&sound(&[mono(), mono(), samples.clone(), samples.clone()]));
    let expected = [
        "byte 36: a second fmt chunk",
        "byte 72: a second data chunk",
    ];
    assert_eq!(
        (&others(&events)[..], error),
        (&expected.map(String::from)[..], None)
    );
    assert_eq!(data(&events), Some((68..72, 4, DataLength::Stated)));

    let refused = |chunks: &[Vec<u8>]| read(&sound(chunks)).1.map(|error| (error.at, error.kind));
    for (chunks, at, kind) in [
        (vec![samples], 12, ErrorKind::Missing(Code::FMT)),
        (
            vec![chunk("fmt ", &[1; 13])],
            12,
            ErrorKind::BadValue(Code::FMT),
        ),
        (
            vec![chunk("fmt ", &vec![1; 65_554])],
            12,
            ErrorKind::TooLarge(Code::FMT),
        ),
        (vec![vec![0; 40]], 12, ErrorKind::BadChunk),
        (vec![mono(); 1], 36, ErrorKind::Missing(Code::DATA)),
        (vec![head("LIST", u32::MAX)], 12, ErrorKind::Truncated),
        (
            vec![chunk("LIST", b""); 65_537],
            12 + 65_536 * 8,
            ErrorKind::TooManyChunks,
        ),
    ] {
        assert_eq!(refused(&chunks), Some((at, kind)));
    }
    assert_eq!(
        refused(&[chunk("fmt ", &vec![1; 65_553]), chunk("data", b"")]),
        None
    );
}

/// The samples have been found by then.
#[test]
fn too_many_chunks_after_the_samples_end_the_file() {
    let list = chunk("LIST", b"");
    let chunks = [vec![mono(), chunk("data", b"")], vec![list; 65_535]].concat();
    let (events, error) = read(&sound(&chunks));
    let at = 44 + 65_534 * 8;
    let error_found = Error {
        at,
        kind: ErrorKind::TooManyChunks,
    };
    assert_eq!(events.last(), Some(&Event::Damaged(error_found)));
    assert_eq!((events.len(), error), (65_538, None));
}

/// No file is that long, but a caller may say so.
#[test]
fn no_length_is_too_much() {
    let long = [u64::MAX, u64::MAX - 78, 0].map(u64::to_le_bytes);
    let long = chunk("ds64", &long.concat());
    for size in [0, 5, u32::MAX] {
        let mut start = riff(u32::MAX, &[long.clone(), mono(), head("data", size)]);
        start[..4].copy_from_slice(b"RF64");
        for less in 0..64 {
            let len = u64::MAX - less;
            let parts = vec![(0, start.clone())];
            let (events, error) = File { len, parts }.read();
            let (body, ..) = data(&events).unwrap();
            assert!(body.start == 76 && body.end <= len, "{body:?}");
            assert_eq!(error, None);
        }
    }

    // Nor where `ds64` counts a few bytes more than there are samples, and no chunk fits into them.
    let size = u64::MAX - 80;
    for more in 1..24 {
        let long = [u64::MAX, size, size - more].map(u64::to_le_bytes);
        let long = chunk("ds64", &[&long.concat()[..], &[0; 4]].concat());
        let format = [1, 1, 8000, 0, 0, 0, 1, 8].map(u16::to_le_bytes);
        let format = chunk("fmt ", &format.concat());
        let mut start = riff(u32::MAX, &[long, format, head("data", u32::MAX)]);
        start[..4].copy_from_slice(b"RF64");
        let parts = vec![(0, start)];
        let (events, error) = File {
            len: u64::MAX,
            parts,
        }
        .read();
        let expected = (80..u64::MAX, u64::MAX - 80, DataLength::Stated);
        assert_eq!((data(&events), error), (Some(expected), None), "{more}");
    }
}

#[test]
fn other_files_are_refused() {
    for file in [
        &b"RIFF\x04\0\0\0AVI LIST"[..],
        b"RIFX\x04\0\0\0WAVEfmt ",
        b"fLaC\0\0\0\x22\0\0\0\0",
        b"",
    ] {
        let error = read(file).1.map(|error| (error.at, error.kind));
        assert_eq!(error, Some((0, ErrorKind::NotWav)));
        assert_eq!(Reader::may_start_with(file), file.is_empty());
    }
    for signature in [b"RIFF", b"RF64", b"BW64"] {
        let start = [&signature[..], b"\x01\x02\x03\x04WAVEfmt "].concat();
        for len in 0..=start.len() {
            assert!(Reader::may_start_with(&start[..len]), "{len}");
        }
    }
}

/// What [`Layout`] writes is read as what went in.
#[test]
fn files_of_this_crate_are_read() {
    for bits in 1..=32 {
        for (channels, speakers) in [(1, None), (2, Some(0x3)), (6, Some(0x3F)), (3, None)] {
            for samples in [0, 1, 101, 1 << 33] {
                let format = Format {
                    rate: 44_100,
                    channels,
                    bits,
                    speakers,
                };
                let layout = Layout::new(format, samples).unwrap();
                let start = layout.start();
                let at = start.len() as u64;
                let len = layout.size();
                let (events, error) = File {
                    len,
                    parts: vec![(0, start)],
                }
                .read();
                let [
                    Event::Header(signature),
                    Event::Format(found),
                    Event::Data(data),
                ] = &events[..]
                else {
                    panic!("{events:?}")
                };
                let size = samples * u64::from(channels) * u64::from(bits.div_ceil(8));
                assert_eq!((data.body.clone(), data.stated), (at..at + size, size));
                assert_eq!((data.length, error), (DataLength::Stated, None));
                let is_long = len > 1 << 32;
                assert_eq!(*signature == Signature::Rf64, is_long);
                check(found, format);
            }
        }
    }
}

fn check(found: &FormatChunk, format: Format) {
    assert_eq!((found.rate, found.channels), (format.rate, format.channels));
    assert_eq!(found.valid_bits(), Some(format.bits));
    let values = if format.bits <= 8 {
        Values::Unsigned
    } else {
        Values::Signed
    };
    let bits = format.bits.div_ceil(8) * 8;
    assert_eq!(found.pcm(), Pcm::new(values, bits, false));
    // The plain header has no place for the usual ones.
    let speakers = format.speakers.filter(|_| found.extension.is_some());
    assert_eq!(found.speakers(), speakers);
}

proptest! {
    /// Chunks of any size and in any order, cut anywhere.
    #[test]
    fn nothing_panics_and_everything_is_within_the_file(
        signature in prop::sample::select(vec![*b"RIFF", *b"RF64", *b"BW64"]),
        size in prop_oneof![Just(0), Just(u32::MAX), 0..400_u32, any::<u32>()],
        chunks in prop::collection::vec(
            (
                prop::sample::select(vec!["fmt ", "data", "ds64", "LIST", "JUNK", "\0\0\0\0"]),
                prop::option::weighted(0.2, prop_oneof![0..40_u32, Just(u32::MAX), any::<u32>()]),
                prop::collection::vec(prop_oneof![Just(0_u8), Just(0xFF), any::<u8>()], 0..60),
                any::<bool>(),
            ),
            0..8,
        ),
        cut in 0..500_usize,
        extra in prop_oneof![Just(0), 0..100_u64, any::<u64>(), u64::MAX - 500..=u64::MAX],
    ) {
        let mut file = [&signature[..], &size.to_le_bytes(), b"WAVE"].concat();
        for (code, size, body, is_filled) in chunks {
            let true_size = u32::try_from(body.len()).unwrap();
            file.extend(head(code, size.unwrap_or(true_size)));
            file.extend(&body);
            file.extend(vec![0; usize::from(is_filled) * (body.len() % 2)]);
        }
        file.truncate(file.len().saturating_sub(cut));
        let len = (file.len() as u64).saturating_add(extra);
        let (events, _) = File { len, parts: vec![(0, file.clone())] }.read();
        // Each byte belongs to one thing at most, and they are in order.
        let mut last = 0;
        for event in &events {
            let (at, end) = match event {
                Event::Header(_) => (0, 12),
                Event::Format(format) => (format.at, format.at + 8),
                Event::Data(data) => {
                    prop_assert_eq!(data.at + 8, data.body.start);
                    let size = data.body.end - data.body.start;
                    match data.length {
                        DataLength::Stated => prop_assert_eq!(size, data.stated),
                        DataLength::Short { missing } => {
                            prop_assert_eq!(size + missing, data.stated);
                            prop_assert_eq!(data.body.end, len);
                        }
                        DataLength::Open => prop_assert_eq!(data.body.end, len),
                        _ => prop_assert!(size > data.stated),
                    }
                    (data.at, data.body.end)
                }
                Event::Chunk(chunk) => (chunk.at, chunk.body.end),
                Event::Damaged(error) => (error.at, error.at),
                Event::Trailing(at) => (*at, len),
                _ => unreachable!(),
            };
            prop_assert!(last <= at && at <= end && end <= len, "{:?}", events);
            last = end;
        }
        if extra == 0 {
            read(&file);
        }
    }
}
