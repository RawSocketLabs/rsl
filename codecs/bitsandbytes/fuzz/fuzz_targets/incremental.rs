//! Stateful buffer/input accounting, independently modeled as length-prefixed bytes.
#![no_main]
use bnb::{BinCodec, BitBuf, BitError, ErrorKind, MessageStream, Source, bin};
use bytes::BytesMut;
use libfuzzer_sys::fuzz_target;
use std::io::Read;
use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll, Waker},
};
use tokio::io::{AsyncRead, ReadBuf};
use tokio_util::codec::{Decoder, Encoder};

/// Fragmented reader that alternates asynchronous readiness to exercise cancellation.
struct Input<'a> {
    /// Unread tail of the fuzz input.
    bytes: &'a [u8],

    /// Maximum bytes returned by one synchronous or asynchronous read.
    chunk: usize,

    /// Whether the last asynchronous poll yielded Pending.
    pending: bool,
}

impl Read for Input<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let limit = out.len().min(self.chunk);
        self.bytes.read(&mut out[..limit])
    }
}

impl AsyncRead for Input<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.pending = !self.pending;
        if self.pending {
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            let count = self.read(out.initialize_unfilled())?;
            out.advance(count);
            Poll::Ready(Ok(()))
        }
    }
}

// Exercise the actual refill paths, including cancellation after every completed
// async fragment, capacity rejection, coalesced records and lossless raw handoff.
fn message_reads(data: &[u8]) {
    let Some((&config, bytes)) = data.split_first() else {
        return;
    };
    let bytes = &bytes[..bytes.len().min(512)];
    let cap = usize::from(config % 64) + 1;
    let chunk = usize::from(config % 17) + 1;
    for asynchronous in [false, true] {
        let mut input = Input {
            bytes,
            chunk,
            pending: false,
        };
        let mut buffer = BitBuf::bounded(cap);
        let mut scratch = [0; 32];
        let scratch = &mut scratch[..usize::from(config % 32) + 1];
        let mut consumed = 0;
        loop {
            let result = if asynchronous {
                let mut polls = 0;
                loop {
                    polls += 1;
                    assert!(
                        polls <= bytes.len() * 2 + 4,
                        "reader must make bounded progress"
                    );
                    let future =
                        bnb::net::read_message_async::<Frame, _>(&mut input, &mut buffer, scratch);
                    let mut future = std::pin::pin!(future);
                    // Drop on Pending: retained bytes, not the future, own progress.
                    if let Poll::Ready(result) = future
                        .as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                    {
                        break result;
                    }
                }
            } else {
                bnb::net::read_message::<Frame, _>(&mut input, &mut buffer, scratch)
            };
            let complete = bytes
                .get(consumed)
                .map(|&length| usize::from(length) + 1)
                .filter(|&length| length <= cap && length <= bytes.len() - consumed);
            if let Some(length) = complete {
                assert_eq!(
                    result.unwrap().bytes,
                    bytes[consumed + 1..consumed + length]
                );
                consumed += length;
            } else {
                assert!(result.is_err());
                let mut handoff = MessageStream::from_parts(input, buffer);
                let mut tail = Vec::new();
                handoff.read_to_end(&mut tail).unwrap();
                assert_eq!(tail, bytes[consumed..]);
                break;
            }
        }
    }
}

/// A byte-length region whose last word may be incomplete.
#[bin(big)]
#[derive(Debug)]
struct Words {
    /// The length must allow an integral number of words.
    #[brw(size_prefix = u8)]
    words: Vec<u16>,
}

/// Check the distinction between a transport cap and a complete malformed region.
fn capped_words(data: &[u8]) {
    let [limit, len, body @ ..] = data else {
        return;
    };
    let cap = usize::from(*limit);
    let needed = 1 + usize::from(*len);
    if body.len() + 1 < cap {
        return;
    }
    for eof in [false, true] {
        let mut input = BytesMut::from(&data[1..]);
        let mut codec = BinCodec::<Words>::with_max_frame(cap);
        let result = if eof {
            codec.decode_eof(&mut input)
        } else {
            codec.decode(&mut input)
        };
        if needed > cap || len % 2 != 0 {
            let error = BitError::from(result.unwrap_err());
            if needed > cap {
                assert_eq!(error.kind, ErrorKind::BufferFull { cap });
            } else {
                assert_eq!(
                    error.kind,
                    ErrorKind::UnexpectedEof {
                        needed: 16,
                        remaining: 8
                    }
                );
            }
            assert_eq!(&input[..], &data[1..]);
        } else {
            assert_eq!(
                result.unwrap().unwrap().to_bytes().unwrap(),
                &data[1..=needed]
            );
            assert_eq!(&input[..], &data[1 + needed..]);
        }
    }
}

// `BinCodec` as `Framed` drives it, against the same length-prefixed model: bytes arrive in
// pieces, every whole frame within the cap comes out once and in order, a frame longer
// than the cap is refused as soon as the cap is buffered or the frame is whole (so the
// answer does not depend on how the input was split), a refusal leaves the buffer as it
// was, and what was decoded encodes back to the bytes it came from.
fn codec_reads(data: &[u8]) {
    let [config, shape, bytes @ ..] = data else {
        return;
    };
    let bytes = &bytes[..bytes.len().min(512)];
    let cap = (config % 4 != 0).then(|| usize::from(*config) % 70);
    let chunk = usize::from(*shape % 23) + 1;
    let mut codec = cap.map_or_else(BinCodec::<Frame>::new, BinCodec::with_max_frame);
    let cap = cap.unwrap_or(usize::MAX);
    let (mut buffer, mut encoded) = (BytesMut::new(), BytesMut::new());
    let mut consumed = 0;
    let mut pieces = bytes.chunks(chunk);
    loop {
        let piece = pieces.next();
        let eof = piece.is_none();
        buffer.extend_from_slice(piece.unwrap_or_default());
        loop {
            let held = buffer.len();
            assert_eq!(&buffer[..], &bytes[consumed..consumed + held]);
            let result = if eof {
                codec.decode_eof(&mut buffer)
            } else {
                codec.decode(&mut buffer)
            };
            let frame = buffer_frame(&bytes[consumed..consumed + held]);
            match (result, frame) {
                (Ok(None), None) => break,
                (Ok(None), Some(length)) => {
                    assert!(!eof && held < length.min(cap), "{held} of {length} held");
                    break;
                }
                (Ok(Some(message)), Some(length)) => {
                    assert!(length <= held && length <= cap);
                    assert_eq!(message.bytes, bytes[consumed + 1..consumed + length]);
                    assert_eq!(buffer.len(), held - length);
                    codec.encode(message, &mut encoded).unwrap();
                    consumed += length;
                    assert_eq!(&encoded[..], &bytes[..consumed]);
                }
                (Err(error), Some(length)) => {
                    // Refused: longer than the cap, or cut short by the end of input.
                    assert_eq!(buffer.len(), held, "a refusal consumes nothing");
                    let kind = BitError::from(error).kind;
                    if length.min(held) > cap || held >= cap {
                        assert_eq!(kind, ErrorKind::BufferFull { cap });
                    } else {
                        assert!(eof && held < length, "{kind:?} with {held} of {length}");
                    }
                    return;
                }
                (result, frame) => panic!("{result:?} for a buffered frame of {frame:?}"),
            }
        }
        if eof {
            assert!(buffer.is_empty());
            return;
        }
    }
}

/// The length of the frame at the front of `held`, prefix included, if anything is held.
fn buffer_frame(held: &[u8]) -> Option<usize> {
    held.first().map(|&length| usize::from(length) + 1)
}

/// Record with a 16-bit byte count for exercising direct buffer refills.
#[bin(big)]
#[derive(Debug)]
struct Large {
    /// Payload whose encoded length may exceed the refill scratch space.
    #[brw(count_prefix = u16)]
    bytes: Vec<u8>,
}

// The same refill paths with records long enough to be read straight into the buffer,
// past the scratch: the input chooses up to four lengths of up to 12 KiB, how the
// transport hands them over, the scratch and the retained capacity. Bodies are a
// pattern, so a short input still describes kilobytes.
fn large_message_reads(data: &[u8]) {
    let [config, shape, rest @ ..] = data else {
        return;
    };
    let mut wire = Vec::new();
    let mut records = rest;
    for _ in 0..4 {
        let Some((record, tail)) = records.split_first_chunk::<3>() else {
            break;
        };
        records = tail;
        let length = u16::from_be_bytes([record[0], record[1]]) % 12_289;
        wire.extend(length.to_be_bytes());
        wire.extend((0..length).map(|at| at.to_le_bytes()[0].wrapping_add(record[2])));
    }
    if shape & 0x80 != 0 {
        wire.truncate(wire.len() * usize::from(shape & 0x7F) / 128);
    }
    let bytes = &wire[..];
    let chunk = [7, 1_460, 5_000, usize::MAX, 1][usize::from(config % 5)];
    let scratch_len = [1, 16, 4_096, 8_192][usize::from(config / 5 % 4)];
    let cap = [None, Some(4_096), Some(12_291), Some(70_000)][usize::from(config / 20 % 4)];
    for asynchronous in [false, true] {
        let mut input = Input {
            bytes,
            chunk,
            pending: false,
        };
        let mut buffer = cap.map_or_else(BitBuf::new, BitBuf::bounded);
        let mut scratch = vec![0; scratch_len];
        let mut consumed = 0;
        loop {
            let result = if asynchronous {
                let mut polls = 0;
                loop {
                    polls += 1;
                    assert!(
                        polls <= bytes.len() * 2 + 16,
                        "reader must make bounded progress"
                    );
                    let future = bnb::net::read_message_async::<Large, _>(
                        &mut input,
                        &mut buffer,
                        &mut scratch,
                    );
                    let mut future = std::pin::pin!(future);
                    // Drop on Pending: retained bytes, not the future, own progress.
                    if let Poll::Ready(result) = future
                        .as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                    {
                        break result;
                    }
                }
            } else {
                bnb::net::read_message::<Large, _>(&mut input, &mut buffer, &mut scratch)
            };
            let complete = bytes
                .get(consumed..consumed + 2)
                .map(|prefix| usize::from(u16::from_be_bytes([prefix[0], prefix[1]])) + 2)
                .filter(|&length| {
                    cap.is_none_or(|cap| length <= cap) && length <= bytes.len() - consumed
                });
            if let Some(length) = complete {
                assert_eq!(
                    result.unwrap().bytes,
                    bytes[consumed + 2..consumed + length]
                );
                consumed += length;
            } else {
                assert!(result.is_err());
                let mut handoff = MessageStream::from_parts(input, buffer);
                let mut tail = Vec::new();
                handoff.read_to_end(&mut tail).unwrap();
                assert_eq!(tail, bytes[consumed..]);
                break;
            }
        }
    }
}

/// Byte-counted record compared with an independent incremental parser.
#[bin(big)]
#[derive(Debug)]
struct Frame {
    /// Payload following the one-byte length prefix.
    #[brw(count_prefix = u8)]
    bytes: Vec<u8>,
}

/// Overlapping byte prefixes used to exercise dispatch as input arrives.
#[bin(big)]
#[derive(Debug)]
enum Magic {
    /// Consumes the complete AB prefix.
    #[bin(magic = b"AB")]
    Long,

    /// Matches the shorter A prefix.
    #[bin(magic = b"A")]
    Short,

    /// One-byte fallback for unmatched input.
    Raw(u8),
}

fuzz_target!(|data: &[u8]| {
    message_reads(data);
    large_message_reads(data);
    codec_reads(data);
    capped_words(data);
    let mut buffer = BitBuf::bounded(64);
    let mut model = Vec::new();
    // Fixed-size operations keep the harness's own resource use bounded as well.
    for operation in data.chunks(9) {
        let (&code, bytes) = operation.split_first().unwrap();
        match code % 7 {
            0 => {
                let position = buffer.bit_pos();
                let fits = model.len() + bytes.len() <= buffer.capacity().unwrap();
                assert_eq!(buffer.push(bytes).is_ok(), fits);
                if fits {
                    model.extend_from_slice(bytes);
                } else {
                    assert_eq!(buffer.bit_pos(), position);
                }
            }
            1 | 2 => {
                let eof = code % 7 == 2;
                let complete = model
                    .first()
                    .copied()
                    .filter(|&n| model.len() > usize::from(n));
                let position = buffer.bit_pos();
                let decoded = if eof {
                    buffer.pull_eof::<Frame>()
                } else {
                    buffer.try_pull::<Frame>().map(Some)
                };
                match complete {
                    Some(n) => {
                        let n = usize::from(n);
                        assert_eq!(decoded.unwrap().unwrap().bytes, model[1..=n]);
                        model.drain(..=n);
                    }
                    None if eof && model.is_empty() => assert!(decoded.unwrap().is_none()),
                    None => {
                        let error = decoded.unwrap_err();
                        assert_eq!(error.is_incomplete(), !eof);
                        assert_eq!(buffer.bit_pos(), position);
                    }
                }
            }
            3 => buffer.compact(),
            4 if buffer.capacity().unwrap() < 128 => buffer.grow(8),
            5 => {
                let stream = MessageStream::from_parts(&[][..], buffer);
                let (inner, retained) = match stream.try_into_inner() {
                    Ok(inner) => {
                        assert!(model.is_empty());
                        (inner, BitBuf::bounded(64))
                    }
                    Err(stream) => stream.into_parts(),
                };
                let mut stream = MessageStream::from_parts(inner, retained);
                let mut raw = Vec::new();
                stream.read_to_end(&mut raw).unwrap();
                assert_eq!(raw, model);
                let (_, retained) = stream.into_parts();
                buffer = retained;
                model.clear();
            }
            6 => {
                buffer.clear();
                model.clear();
            }
            _ => {}
        }
        assert_eq!(buffer.bit_len(), model.len() * 8);
        // Also exercise prefix discrimination on arbitrarily fragmented, bounded input.
        let mut magic = BitBuf::bounded(8);
        for &byte in bytes {
            magic.push(&[byte]).unwrap();
            loop {
                let before = magic.bit_len();
                match magic.try_pull::<Magic>() {
                    Ok(_) => assert!(magic.bit_len() < before),
                    Err(error) => {
                        assert!(error.is_incomplete());
                        break;
                    }
                }
            }
        }
        while magic.pull_eof::<Magic>().unwrap().is_some() {}
        assert!(magic.is_empty());
    }
});
