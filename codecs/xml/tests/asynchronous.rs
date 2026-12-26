//! Async transport boundaries, cancellation and cooperative scheduling.
#![cfg(all(feature = "tokio", feature = "derive"))]
use std::{
    io::{self, ErrorKind},
    pin::{Pin, pin},
    task::{Context, Poll, Waker},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf, duplex};
use xml::{
    DecodeError, Decoder, Encoder, Error, ErrorKind as Kind, Limits, ReadError, WriteError, xml,
};

#[xml]
#[derive(Debug, PartialEq)]
struct Note(String);

#[xml]
struct Ready(bool);

fn bounded(bytes: usize) -> Decoder {
    Decoder::builder()
        .limits(Limits {
            bytes,
            ..Limits::default()
        })
        .build()
        .unwrap()
}

fn pending(f: impl Future) {
    assert!(
        pin!(f)
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn finite_document_limits_and_epilog() {
    let wire = b"<Note>A &amp; B</Note><!--ok-->";
    for limit in [wire.len(), usize::MAX] {
        let mut input = wire.as_slice();
        let note: Note = bounded(limit)
            .from_async_reader(&mut input as &mut (dyn AsyncRead + Unpin))
            .await
            .unwrap();
        assert_eq!(note, Note("A & B".into()));
        assert_eq!(input, b"");
    }
    let mut excess = b"<Note/>abc".as_slice();
    assert!(matches!(
        bounded(7).from_async_reader::<Note>(&mut excess).await,
        Err(ReadError::Decode(DecodeError::Xml(Error {
            kind: Kind::Limit,
            ..
        })))
    ));
    assert_eq!(excess, b"bc");
    for bytes in [b"<Note/><Note/>".as_slice(), b"<Note/><!--", b"", b"<Note>"] {
        let Err(ReadError::Decode(error)) = xml::from_async_reader::<Note>(&mut &*bytes).await
        else {
            panic!()
        };
        assert_eq!(Err(error), Note::decode_exact(bytes));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_frames_resume_at_every_byte_without_reading_past_buffered_root() {
    let wire = "<Note>é &amp; 水</Note>".as_bytes();
    for split in 0..wire.len() {
        let (mut tx, mut rx) = duplex(128);
        let mut frames = Decoder::default().stream();
        tx.write_all(&wire[..split]).await.unwrap();
        pending(frames.read_next_async::<Note>(&mut rx));
        assert_eq!(frames.remaining(), &wire[..split]);
        tx.write_all(&wire[split..]).await.unwrap();
        tx.write_all(b"<Note>b</Note> \n").await.unwrap();
        assert_eq!(
            frames.read_next_async(&mut rx).await.unwrap(),
            Some(Note("é & 水".into()))
        );
        assert_eq!(frames.remaining(), b"<Note>b</Note> \n");
        let mut next = pin!(frames.read_next_async::<Note>(&mut rx));
        assert!(
            matches!(next.as_mut().poll(&mut Context::from_waker(Waker::noop())),Poll::Ready(Ok(Some(Note(ref s)))) if s=="b")
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_record_keeps_owner_and_summary() {
    let doc = b"<Report id='7'><Note>one</Note><Note>two</Note></Report><!--ok-->";
    let boundary = b"<Report id='7'><Note>one</Note>".len();
    for split in boundary..boundary + b"<Note>two</Note>".len() {
        let (mut tx, mut rx) = duplex(128);
        let mut rows = Decoder::default()
            .records::<Note>()
            .under(["Report"])
            .build()
            .unwrap();
        tx.write_all(&doc[..split]).await.unwrap();
        assert_eq!(
            rows.read_next_async(&mut rx).await.unwrap(),
            Some(Note("one".into()))
        );
        pending(rows.read_next_async(&mut rx));
        tx.write_all(&doc[split..]).await.unwrap();
        drop(tx);
        assert_eq!(
            rows.read_next_async(&mut rx).await.unwrap(),
            Some(Note("two".into()))
        );
        assert_eq!(rows.read_next_async(&mut rx).await.unwrap(), None);
        let summary = rows.finish().unwrap();
        assert_eq!(summary.records, 2);
        assert_eq!(summary.bytes, doc.len());
        assert_eq!(summary.attribute::<u32>("id"), Ok(7));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn eof_is_final_for_frames_but_provisional_for_records() {
    let mut input = b"<Report><Note>one</Note>".as_slice();
    let mut rows = Decoder::default()
        .records::<Note>()
        .under(["Report"])
        .build()
        .unwrap();
    assert!(rows.read_next_async(&mut input).await.unwrap().is_some());
    assert_eq!(rows.read_next_async(&mut input).await.unwrap(), None);
    assert!(rows.finish().is_err());
    let mut frames = Decoder::default().stream();
    assert_eq!(
        frames
            .read_next_async::<Note>(&mut b" \n".as_slice())
            .await
            .unwrap(),
        None
    );
    assert!(matches!(
        frames
            .read_next_async::<Note>(&mut b"<Note>".as_slice())
            .await,
        Err(ReadError::Decode(DecodeError::Xml(Error {
            kind: Kind::Incomplete,
            ..
        })))
    ));
    let mut frames = bounded(5).stream();
    let mut input = b"<Note/>".as_slice();
    assert!(matches!(
        frames.read_next_async::<Note>(&mut input).await,
        Err(ReadError::Decode(DecodeError::Xml(Error {
            kind: Kind::Limit,
            ..
        })))
    ));
    assert_eq!(input, b"/>");
    let mut frames = Decoder::default().stream();
    let mut bad = b"<Other/><Note/>".as_slice();
    for _ in 0..2 {
        assert!(matches!(
            frames.read_next_async::<Note>(&mut bad).await,
            Err(ReadError::Decode(_))
        ));
    }
}

/// Always-ready transport that interrupts first and moves one byte per poll.
struct Slow {
    bytes: Vec<u8>,
    interrupts: usize,
    quota: usize,
}
impl AsyncWrite for Slow {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.interrupts > 0 {
            self.interrupts -= 1;
            return Poll::Ready(Err(ErrorKind::Interrupted.into()));
        }
        if self.bytes.len() == self.quota {
            return Poll::Ready(Ok(0));
        }
        self.bytes.push(buf[0]);
        Poll::Ready(Ok(1))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        panic!("unexpected flush")
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        panic!("unexpected shutdown")
    }
}
impl AsyncRead for Slow {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.interrupts > 0 {
            self.interrupts -= 1;
            return Poll::Ready(Err(ErrorKind::Interrupted.into()));
        }
        if self.quota == 0 {
            return Poll::Ready(Err(ErrorKind::ConnectionReset.into()));
        }
        self.quota -= 1;
        if let Some(byte) = self.bytes.pop() {
            buf.put_slice(&[byte]);
        }
        Poll::Ready(Ok(()))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn ready_transports_yield_retry_interruptions_and_keep_progress() {
    let value = Note("é".repeat(5000));
    let mut io = Slow {
        bytes: Vec::new(),
        interrupts: 1,
        quota: usize::MAX,
    };
    {
        let mut send = pin!(xml::to_async_writer(&mut io, &value));
        assert!(
            send.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        send.await.unwrap();
    }
    assert_eq!(io.bytes, value.to_bytes().unwrap());
    io.bytes.reverse();
    io.interrupts = 100;
    let mut read = pin!(xml::from_async_reader::<Note>(&mut io));
    assert!(
        read.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    assert_eq!(read.await.unwrap(), value);
}

#[tokio::test(flavor = "current_thread")]
async fn distinguish_codec_and_io_errors() {
    let mut io = Slow {
        bytes: Vec::new(),
        interrupts: 1,
        quota: 3,
    };
    assert!(matches!(
        xml::to_async_writer(&mut io, &Note("\0".into())).await,
        Err(WriteError::Encode(_))
    ));
    assert_eq!(io.interrupts, 1);
    assert!(
        matches!(xml::to_async_writer(&mut io,&Note("a".into())).await,Err(WriteError::Io(e)) if e.kind()==ErrorKind::WriteZero)
    );
    assert_eq!(io.bytes, b"<No");
    io.bytes.reverse();
    io.interrupts = 1;
    let mut frames = Decoder::default().stream();
    assert!(
        matches!(frames.read_next_async::<Note>(&mut io).await,Err(ReadError::Io(e)) if e.kind()==ErrorKind::ConnectionReset)
    );
    assert_eq!(frames.remaining(), b"<No");
    let mut out = Vec::new();
    Encoder::new()
        .numeric_booleans(true)
        .to_async_writer(&mut out, &Ready(true))
        .await
        .unwrap();
    assert_eq!(out, b"<Ready>1</Ready>");
}

#[tokio::test(flavor = "current_thread")]
async fn spawned_transfer_with_three_byte_backpressure() {
    let (mut tx, mut rx) = duplex(3);
    let send = tokio::spawn(async move {
        xml::to_async_writer(&mut tx, &Note("a & b".into()))
            .await
            .unwrap();
    });
    let recv = tokio::spawn(async move {
        Decoder::default()
            .stream()
            .read_next_async::<Note>(&mut rx)
            .await
            .unwrap()
    });
    assert_eq!(recv.await.unwrap(), Some(Note("a & b".into())));
    send.await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn spawned_records_resume_with_retained_namespaces_and_return_the_summary() {
    #[xml(ns = "urn:report")]
    struct Code(xml::QName);

    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<xml::RecordStream<Code>>();
    assert_send_sync::<xml::RecordSummary>();

    let (mut tx, mut rx) = duplex(96);
    let mut rows = Decoder::default()
        .records::<Code>()
        .under(["r"])
        .window_bytes(96)
        .build()
        .unwrap();
    tx.write_all(b"<r xmlns:d='urn:report' xmlns:p='urn:x&amp;y' p:kind='p:Batch'><d:Code>p:")
        .await
        .unwrap();
    pending(rows.read_next_async(&mut rx));
    let task = tokio::spawn(async move {
        let first = rows.read_next_async(&mut rx).await.unwrap().unwrap();
        let other = rows.read_next_async(&mut rx).await.unwrap().unwrap();
        assert!(rows.read_next_async(&mut rx).await.unwrap().is_none());
        (first, other, rows.finish().unwrap())
    });
    tx.write_all(b"Ready</d:Code><d:Code xmlns:p='local'>p:Done</d:Code></r>")
        .await
        .unwrap();
    drop(tx);
    let (first, other, summary) = task.await.unwrap();
    assert_eq!(first.0.name(), ("urn:x&y", "Ready").into());
    assert_eq!(other.0.name(), ("local", "Done").into());
    assert_eq!(summary.records, 2);
    let kind = summary
        .attribute::<xml::QName>(("urn:x&y", "kind"))
        .unwrap();
    assert_eq!(kind.name(), ("urn:x&y", "Batch").into());
}

#[tokio::test(flavor = "current_thread")]
async fn resume_only_unsent_suffix_after_cancellation() {
    let (mut tx, mut rx) = duplex(3);
    let bytes = Note("a & b".into()).to_bytes().unwrap();
    let mut suffix = bytes.as_slice();
    pending(tx.write_all_buf(&mut suffix));
    assert_eq!(suffix, &bytes[3..]);
    let mut received = vec![0; bytes.len()];
    let (send, read) = tokio::join!(tx.write_all_buf(&mut suffix), rx.read_exact(&mut received));
    send.unwrap();
    read.unwrap();
    assert_eq!(received, bytes);
}

#[tokio::test(flavor = "current_thread")]
async fn dropping_one_shot_write_leaves_an_accepted_prefix() {
    let (mut tx, mut rx) = duplex(3);
    pending(xml::to_async_writer(&mut tx, &Note("one".into())));
    drop(tx);
    let mut prefix = Vec::new();
    rx.read_to_end(&mut prefix).await.unwrap();
    assert_eq!(prefix, b"<No");
}

#[tokio::test(flavor = "current_thread")]
async fn full_buffer_probe_distinguishes_exact_fit_from_overflow() {
    for len in [1024, 1025, 8192, 8193] {
        let note = Note("x".repeat(len - 13));
        let mut wire = note.to_bytes().unwrap();
        assert_eq!(wire.len(), len);
        assert_eq!(
            bounded(len)
                .from_async_reader::<Note>(&mut wire.as_slice())
                .await
                .unwrap(),
            note
        );
        wire.extend_from_slice(b"!!");
        let mut input = wire.as_slice();
        assert!(matches!(
            bounded(len).from_async_reader::<Note>(&mut input).await,
            Err(ReadError::Decode(DecodeError::Xml(Error {
                kind: Kind::Limit,
                ..
            })))
        ));
        assert_eq!(input, b"!");
    }
}
