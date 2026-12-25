//! Blocking adapters under fragmented input, backpressure and codec failures.
#![cfg(all(feature = "std", feature = "derive"))]

use std::io::{self, ErrorKind, Read, Write};
use xml::{
    DecodeError, Decoder, Encoder, Error, ErrorKind as XmlKind, Limits, ReadError, WriteError, xml,
};

#[xml]
#[derive(Debug, PartialEq)]
struct Note(String);

fn bounded(bytes: usize) -> Decoder {
    Decoder::builder()
        .limits(Limits {
            bytes,
            ..Limits::default()
        })
        .build()
        .unwrap()
}

#[test]
fn finite_reader_checks_the_epilog_and_consumes_at_most_one_excess_byte() {
    let doc = b"<Note>A &amp; B</Note><!--end-->";
    let mut input = doc.as_slice();
    let value: Note = bounded(doc.len())
        .from_reader(&mut input as &mut dyn Read)
        .unwrap();
    assert_eq!(value, Note("A & B".into()));
    assert_eq!(input, b"");
    assert_eq!(
        bounded(usize::MAX)
            .from_reader::<Note>(&mut doc.as_slice())
            .unwrap(),
        value
    );

    let mut excess = b"<Note/>abcd".as_slice();
    assert!(matches!(
        bounded(7).from_reader::<Note>(&mut excess),
        Err(ReadError::Decode(DecodeError::Xml(Error {
            kind: XmlKind::Limit,
            ..
        })))
    ));
    assert_eq!(excess, b"bcd");
    for mut invalid in [b"<Note/><Note/>".as_slice(), b"<Note/><!--", b""] {
        assert!(matches!(
            xml::from_reader::<Note>(&mut invalid),
            Err(ReadError::Decode(_))
        ));
    }
}

/// Complete one short read or inject a transport event.
struct Steps<'a>(std::collections::VecDeque<io::Result<&'a [u8]>>);
impl Read for Steps<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut bytes = self.0.pop_front().expect("unexpected read")?;
        let count = bytes.read(buf)?;
        if !bytes.is_empty() {
            self.0.push_front(Ok(bytes));
        }
        Ok(count)
    }
}

#[test]
fn read_ahead_needs_no_further_socket_read() {
    let mut socket = Steps([Ok(b"<Note>a</Note><Note>b</Note>".as_slice())].into());
    let mut frames = Decoder::default().stream();
    for expected in ["a", "b"] {
        let next = frames
            .read_next::<Note>(&mut socket as &mut dyn Read)
            .unwrap();
        assert_eq!(next, Some(Note(expected.into())));
    }
    assert_eq!(frames.remaining(), b"");
}

#[test]
fn interruptions_and_would_block_preserve_split_utf8() {
    let mut socket = Steps(
        [
            Ok(b"<Note>\xc3".as_slice()),
            Err(ErrorKind::Interrupted.into()),
            Err(ErrorKind::WouldBlock.into()),
            Ok(b"\xa9</Note> \n"),
            Ok(b""),
        ]
        .into(),
    );
    let mut frames = Decoder::default().stream();
    assert!(
        matches!(frames.read_next::<Note>(&mut socket), Err(ReadError::Io(e)) if e.kind()==ErrorKind::WouldBlock)
    );
    assert_eq!(frames.remaining(), b"<Note>\xc3");
    assert_eq!(
        frames.read_next(&mut socket).unwrap(),
        Some(Note("é".into()))
    );
    assert_eq!(frames.read_next::<Note>(&mut socket).unwrap(), None);
}

#[test]
fn finite_input_retries_interrupts_and_reports_probe_errors() {
    let mut input = Steps(
        [
            Err(ErrorKind::Interrupted.into()),
            Ok(b"<Note/>".as_slice()),
            Err(ErrorKind::Interrupted.into()),
            Err(ErrorKind::ConnectionReset.into()),
        ]
        .into(),
    );
    assert!(
        matches!(bounded(7).from_reader::<Note>(&mut input), Err(ReadError::Io(e)) if e.kind()==ErrorKind::ConnectionReset)
    );
}

#[test]
fn streaming_limits_truncation_and_terminal_model_errors() {
    let mut frames = bounded(7).stream();
    let mut input = b"<Note/><Note>abc".as_slice();
    assert_eq!(
        frames.read_next(&mut input).unwrap(),
        Some(Note(String::new()))
    );
    assert!(matches!(
        frames.read_next::<Note>(&mut input),
        Err(ReadError::Decode(DecodeError::Xml(Error {
            kind: XmlKind::Limit,
            ..
        })))
    ));
    assert_eq!(input, b"bc");

    let mut frames = Decoder::default().stream();
    assert!(matches!(
        frames.read_next::<Note>(&mut b"<Note>".as_slice()),
        Err(ReadError::Decode(DecodeError::Xml(Error {
            kind: XmlKind::Incomplete,
            ..
        })))
    ));
    let mut frames = Decoder::default().stream();
    let mut input = b"<Other/><Note/>".as_slice();
    for _ in 0..2 {
        assert!(matches!(
            frames.read_next::<Note>(&mut input),
            Err(ReadError::Decode(_))
        ));
    }
}

/// Interrupt once, then accept up to two bytes at a time until the quota runs out.
struct Sink {
    bytes: Vec<u8>,
    quota: usize,
    interrupted: bool,
}
impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !self.interrupted {
            self.interrupted = true;
            return Err(ErrorKind::Interrupted.into());
        }
        let n = bytes.len().min(2).min(self.quota);
        self.bytes.extend_from_slice(&bytes[..n]);
        self.quota -= n;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        panic!("caller owns flushing")
    }
}

#[test]
fn writes_retry_short_and_interrupted_operations_without_flushing() {
    #[xml]
    struct Ready(bool);

    let mut sink = Sink {
        bytes: vec![],
        quota: usize::MAX,
        interrupted: false,
    };
    let value = Note("a&b".into());
    xml::to_writer(&mut sink as &mut dyn Write, &value).unwrap();
    assert_eq!(sink.bytes, b"<Note>a&amp;b</Note>");
    assert_eq!(sink.bytes, value.to_bytes().unwrap());
    assert_eq!(
        xml::from_reader::<Note>(&mut sink.bytes.as_slice()).unwrap(),
        value
    );

    let mut out = vec![0];
    Encoder::new()
        .numeric_booleans(true)
        .to_writer(&mut out, &Ready(true))
        .unwrap();
    assert_eq!(out, b"\0<Ready>1</Ready>");
}

#[test]
fn encoding_failure_is_atomic_but_transport_failure_can_leave_a_prefix() {
    let mut sink = Sink {
        bytes: vec![],
        quota: 3,
        interrupted: false,
    };
    assert!(matches!(
        xml::to_writer(&mut sink, &Note("invalid\0".into())),
        Err(WriteError::Encode(_))
    ));
    assert!(!sink.interrupted);
    assert!(
        matches!(xml::to_writer(&mut sink, &Note("ok".into())), Err(WriteError::Io(e)) if e.kind()==ErrorKind::WriteZero)
    );
    assert_eq!(sink.bytes, b"<No");
}
